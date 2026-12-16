//! Backups taken before a restore overwrites anything, and undoing a restore. Each backup is a
//! folder `<state dir>/backups/<id>/` holding copies of the files it replaced and a
//! `backup.json` written last, so a backup with that file is complete.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::compare::FileState;
use crate::content::{Content, read_live, write_content};
use crate::context::Context;
use crate::paths::{HomePath, Mode};
use crate::state::{Record, StateLock};
use crate::{Env, Error, Result, fs_util};

/// How many backups to keep; older ones are removed after a restore.
pub const KEEP_BACKUPS: usize = 20;

/// What one restore changed at one path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupEntry {
    pub path: HomePath,
    pub repo_path: String,
    /// What was live before; `None` when the restore created the path.
    pub before: Option<FileState>,
    /// What the restore wrote; `None` when it deleted the path.
    pub after: Option<FileState>,
    /// The sync-state record before the restore, put back on undo.
    pub record: Option<Record>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupInfo {
    pub id: String,
    pub at: Timestamp,
    pub entries: Vec<BackupEntry>,
}

impl Context {
    /// Complete backups, newest first.
    pub fn backups(&self) -> Result<Vec<BackupInfo>> {
        let mut backups = read_all(&self.env)?;
        backups.reverse();
        Ok(backups
            .into_iter()
            .map(|(id, file)| BackupInfo {
                id,
                at: file.at,
                entries: file.entries,
            })
            .collect())
    }

    /// Puts back what restore `id` replaced, and the sync-state records from before it. Paths
    /// the restore never reached are left alone; paths changed since the restore are refused.
    pub fn undo_restore(&mut self, id: &str) -> Result<Vec<String>> {
        let lock = StateLock::acquire(&self.env, &self.state.repo.root_commit)?;
        let folder = backups_dir(&self.env).join(id);
        let backup = read_one(&folder)?.ok_or_else(|| Error::BackupNotFound(id.to_string()))?;

        let mut undo = Vec::new();
        let mut changed = Vec::new();
        for entry in &backup.entries {
            let current = read_live(&entry.path.under(&self.env.home))?.state();
            if current == entry.before {
                // Never written (the restore stopped early) or already undone.
                continue;
            }
            if current == entry.after {
                undo.push(entry);
            } else {
                changed.push(entry.path.to_string());
            }
        }
        if !changed.is_empty() {
            return Err(Error::ChangedSinceRestore(changed));
        }

        // Check every copy before writing any of them.
        let mut copies = Vec::new();
        for entry in &undo {
            let copy = folder.join(FILES).join(entry.path.relative());
            let content = match &entry.before {
                Some(before) => {
                    let content = read_live(&copy)?;
                    if !same_bytes(content.state().as_ref(), before) {
                        return Err(Error::BackupCorrupt(copy));
                    }
                    content
                }
                None => Content::Absent,
            };
            copies.push(content);
        }
        for (entry, content) in undo.iter().zip(&copies) {
            let mode = match &entry.before {
                Some(FileState::File { mode, .. }) => Some(*mode),
                _ => None,
            };
            write_content(&entry.path.under(&self.env.home), content, mode)?;
        }

        let mut state = self.reload_state()?;
        if backup.root_commit == state.repo.root_commit {
            for entry in &undo {
                match &entry.record {
                    Some(record) => state
                        .entries
                        .insert(entry.repo_path.clone(), record.clone()),
                    None => state.entries.remove(&entry.repo_path),
                };
            }
        }
        state.save(&self.env, &lock)?;
        self.state = state;
        Ok(undo.into_iter().map(|e| e.repo_path.clone()).collect())
    }
}

/// Copies what's live into a new backup folder and writes `backup.json` last. Returns the id.
/// Backups hold plaintext config, so the folder is 0700 and copies are 0600.
pub(crate) fn create(
    env: &Env,
    root_commit: &str,
    entries: &[(BackupEntry, &Content)],
) -> Result<String> {
    let at = Timestamp::try_from(env.clock.now()).unwrap_or(Timestamp::UNIX_EPOCH);
    let root = backups_dir(env);
    let write_error = |path: &Path| {
        let path = path.to_path_buf();
        move |source| Error::Write { path, source }
    };
    fs::create_dir_all(&root).map_err(write_error(&root))?;
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).map_err(write_error(&root))?;

    // Unique even for two restores in one second: create_dir fails if the name is taken.
    let stamp = at.strftime("%Y%m%dT%H%M%SZ").to_string();
    let (id, folder) = (1..)
        .map(|n| match n {
            1 => stamp.clone(),
            n => format!("{stamp}-{n}"),
        })
        .find_map(|id| {
            let folder = root.join(&id);
            match fs::create_dir(&folder) {
                Ok(()) => Some(Ok((id, folder))),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => None,
                Err(err) => Some(Err(write_error(&folder)(err))),
            }
        })
        .expect("an unused name exists")?;
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700))
        .map_err(write_error(&folder))?;

    for (entry, content) in entries {
        let copy = folder.join(FILES).join(entry.path.relative());
        let private = match content {
            Content::File(..) => Some(Mode::from_bits(0o600)),
            _ => None,
        };
        write_content(&copy, content, private)?;
    }
    let file = BackupFile {
        version: BACKUP_VERSION,
        root_commit: root_commit.to_string(),
        at,
        entries: entries.iter().map(|(entry, _)| entry.clone()).collect(),
    };
    let json = serde_json::to_string_pretty(&file).expect("backup serializes");
    fs_util::write_atomic(&folder.join(BACKUP_FILE), &json)?;
    Ok(id)
}

/// Removes complete backups beyond the newest [`KEEP_BACKUPS`].
pub(crate) fn prune(env: &Env) -> Result<()> {
    let backups = read_all(env)?;
    let excess = backups.len().saturating_sub(KEEP_BACKUPS);
    for (id, _) in &backups[..excess] {
        let folder = backups_dir(env).join(id);
        fs::remove_dir_all(&folder).map_err(|source| Error::Write {
            path: folder,
            source,
        })?;
    }
    Ok(())
}

const BACKUP_VERSION: u32 = 1;
const BACKUP_FILE: &str = "backup.json";
const FILES: &str = "files";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupFile {
    version: u32,
    root_commit: String,
    at: Timestamp,
    entries: Vec<BackupEntry>,
}

/// Complete backups, oldest first. Folders without `backup.json` are incomplete and skipped.
fn read_all(env: &Env) -> Result<Vec<(String, BackupFile)>> {
    let root = backups_dir(env);
    let dir = match fs::read_dir(&root) {
        Ok(dir) => dir,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(Error::Read { path: root, source }),
    };
    let mut backups = Vec::new();
    for entry in dir {
        let entry = entry.map_err(|source| Error::Read {
            path: root.clone(),
            source,
        })?;
        let Some(id) = entry.file_name().to_str().map(String::from) else {
            continue;
        };
        if let Some(file) = read_one(&entry.path())? {
            backups.push((id, file));
        }
    }
    backups.sort_by(|(a_id, a), (b_id, b)| (a.at, a_id).cmp(&(b.at, b_id)));
    Ok(backups)
}

fn read_one(folder: &Path) -> Result<Option<BackupFile>> {
    let path = folder.join(BACKUP_FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => return Err(Error::Read { path, source }),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|source| Error::ParseState { path, source })
}

/// Copies are stored 0600, so only kind and bytes are compared; the mode comes from `before`.
fn same_bytes(copy: Option<&FileState>, before: &FileState) -> bool {
    match (copy, before) {
        (Some(FileState::File { sha256: a, .. }), FileState::File { sha256: b, .. }) => a == b,
        (Some(copy), before) => copy == before,
        (None, _) => false,
    }
}

pub(crate) fn backups_dir(env: &Env) -> PathBuf {
    env.state_dir.join("backups")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, SystemTime};

    use super::*;
    use crate::context::tests::Fixture;

    #[test]
    fn prune_keeps_the_newest_twenty_complete_backups() {
        let f = Fixture::new("version = 1\n", &[]);
        let dir = backups_dir(&f.env);
        for second in 0..23u64 {
            let at =
                Timestamp::try_from(SystemTime::UNIX_EPOCH + Duration::from_secs(second)).unwrap();
            let id = format!("backup-{second:02}");
            fs::create_dir_all(dir.join(&id)).unwrap();
            let json =
                serde_json::json!({ "version": 1, "rootCommit": "x", "at": at, "entries": [] });
            fs::write(dir.join(&id).join("backup.json"), json.to_string()).unwrap();
        }
        // Incomplete: no backup.json. Never counted, never removed by prune.
        fs::create_dir_all(dir.join("partial")).unwrap();

        prune(&f.env).unwrap();

        let mut left: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left.len(), KEEP_BACKUPS + 1);
        assert_eq!(left[0], "backup-03");
        assert!(left.contains(&"partial".to_string()));
    }
}
