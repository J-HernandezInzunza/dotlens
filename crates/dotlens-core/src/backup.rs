//! Backups taken before a restore overwrites anything, and undoing a restore. Each backup is a
//! folder `<state dir>/backups/<id>/` holding copies of the files it replaced and a
//! `backup.json` written last, so a backup with that file is complete.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::compare::FileState;
use crate::content::{Content, Write, read_live, write_contents};
use crate::context::Context;
use crate::diff::{FileDiff, diff_contents};
use crate::history::last_touches;
use crate::paths::{HomePath, Mode};
use crate::state::Record;
use crate::{Env, Error, Result, fs_util, git};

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
    pub kind: BackupKind,
    pub at: Timestamp,
    pub entries: Vec<BackupEntry>,
}

/// What made a backup. Backups written before kinds existed read as restores.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupKind {
    #[default]
    Restore,
    Merge,
    /// Copies put in the place of links into another repo, when tracking them.
    Track,
}

/// What undoing a backup puts back, for the frontend to show before applying.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoPlan {
    pub id: String,
    pub kind: BackupKind,
    pub at: Timestamp,
    /// The paths that go back; paths the restore never reached, or already undone, aren't here.
    pub items: Vec<UndoItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoItem {
    pub entry: BackupEntry,
    /// The data repo's version moved since the backup (a merge's own capture, or a change pulled
    /// since): putting the file back makes this machine differ from it.
    pub since: Option<Since>,
}

/// The newest commit touching a path since a backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Since {
    pub commit: String,
    /// The machine that made it; `None` for a commit dotlens didn't make.
    pub machine: Option<String>,
    /// This machine made it.
    pub mine: bool,
    /// It's on the branch's upstream, as of the last fetch.
    pub pushed: bool,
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
                kind: file.kind,
                at: file.at,
                entries: file.entries,
            })
            .collect())
    }

    /// What undoing backup `id` puts back, and for each path whether the data repo moved since.
    /// Reads only. Refuses, as the undo would, when a path changed since the backup.
    pub fn plan_undo(&self, id: &str) -> Result<UndoPlan> {
        let folder = backups_dir(&self.env).join(id);
        let backup = read_one(&folder)?.ok_or_else(|| Error::BackupNotFound(id.to_string()))?;
        let entries = self.to_undo(&backup)?;
        let paths: Vec<&str> = entries.iter().map(|e| e.repo_path.as_str()).collect();
        let since = match &backup.head {
            Some(head) => self.since(head, &paths)?,
            None => vec![None; entries.len()],
        };
        let items = entries
            .into_iter()
            .cloned()
            .zip(since)
            .map(|(entry, since)| UndoItem { entry, since })
            .collect();
        Ok(UndoPlan {
            id: id.to_string(),
            kind: backup.kind,
            at: backup.at,
            items,
        })
    }

    /// From what's here to the backup's copy: what undoing puts back at `item`'s path.
    pub fn diff_undo(&self, plan: &UndoPlan, item: &UndoItem) -> Result<FileDiff> {
        let entry = &item.entry;
        let live = read_live(&entry.path.under(&self.env.home))?;
        let copy = match &entry.before {
            Some(before) => {
                let copy = backups_dir(&self.env)
                    .join(&plan.id)
                    .join(FILES)
                    .join(entry.path.relative());
                match (read_live(&copy)?, before) {
                    (Content::File(bytes, _), FileState::File { mode, .. }) => {
                        Content::File(bytes, *mode)
                    }
                    (content, _) => content,
                }
            }
            None => Content::Absent,
        };
        Ok(diff_contents(&entry.repo_path, &live, &copy))
    }

    /// The paths an undo writes: each still as the backup left it. Paths never written (the
    /// restore stopped early) or already undone are skipped; a path changed since is refused.
    fn to_undo<'b>(&self, backup: &'b BackupFile) -> Result<Vec<&'b BackupEntry>> {
        let mut undo = Vec::new();
        let mut changed = Vec::new();
        // Links that are back already: a path below one leads out of home, to files that were
        // never this backup's.
        let back: Vec<&HomePath> = backup
            .entries
            .iter()
            .filter(|entry| matches!(entry.before, Some(FileState::Symlink { .. })))
            .filter(|entry| entry.path.under(&self.env.home).is_symlink())
            .map(|entry| &entry.path)
            .collect();
        for entry in &backup.entries {
            if back.iter().any(|link| link.contains(&entry.path)) {
                continue;
            }
            let current = read_live(&entry.path.under(&self.env.home))?.state();
            if current == entry.before {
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
        Ok(undo)
    }

    /// The newest commit touching each of `paths` after `head`. `None` when there's none, or when
    /// git no longer has `head` (history rewritten since).
    fn since(&self, head: &str, paths: &[&str]) -> Result<Vec<Option<Since>>> {
        let exists = format!("{head}^{{commit}}");
        match git::run(&self.env, &self.repo, &["cat-file", "-e", &exists]) {
            Ok(_) => {}
            Err(Error::Git { .. }) => return Ok(vec![None; paths.len()]),
            Err(err) => return Err(err),
        }
        let touches = last_touches(&self.env, &self.repo, paths, Some(head))?;
        // Fails with no upstream: nothing is pushed then.
        let to_push = match git::run(&self.env, &self.repo, &["rev-list", "@{u}..HEAD"]) {
            Ok(commits) => Some(commits),
            Err(Error::Git { .. }) => None,
            Err(err) => return Err(err),
        };
        let to_push: Option<HashSet<&str>> = to_push.as_ref().map(|c| c.lines().collect());
        let commits: Vec<&str> = touches.iter().flatten().map(String::as_str).collect();
        let mut makers = self.makers(&commits)?.into_iter();
        let since = |touch: &Option<String>| {
            let commit = touch.clone()?;
            let maker = makers.next()?;
            Some(Since {
                pushed: to_push
                    .as_ref()
                    .is_some_and(|commits| !commits.contains(commit.as_str())),
                commit,
                machine: maker.name,
                mine: maker.mine,
            })
        };
        Ok(touches.iter().map(since).collect())
    }

    /// Puts back what restore `id` replaced, and the sync-state records from before it. Paths
    /// the restore never reached are left alone; paths changed since the restore are refused.
    pub fn undo_restore(&mut self, id: &str) -> Result<Vec<String>> {
        let mut txn = self.begin(None)?;
        let folder = backups_dir(&self.env).join(id);
        let backup = read_one(&folder)?.ok_or_else(|| Error::BackupNotFound(id.to_string()))?;
        let undo = self.to_undo(&backup)?;
        self.check_place(
            undo.iter()
                .map(|entry| (&entry.path, entry.before.is_none())),
        )?;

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
        if backup.root_commit == txn.state.repo.root_commit {
            for entry in &undo {
                // This machine may have switched profiles since the backup. The file then goes back
                // to what the old profile had, and the profile in use now has a record that says
                // something else. Compared with that record, the file would read as a change made
                // here, and a plain capture would put the old profile's contents in the new one.
                // So the record goes. When the backup is from the profile in use, the lines below
                // put back the record from before the apply.
                for profile in &self.config.profiles {
                    let now = format!("{profile}/{}", entry.path.relative());
                    txn.state.entries.remove(&now);
                }
                match &entry.record {
                    Some(record) => txn
                        .state
                        .entries
                        .insert(entry.repo_path.clone(), record.clone()),
                    None => txn.state.entries.remove(&entry.repo_path),
                };
            }
        }
        // Saved before any file is written: if a write fails, running undo again skips the files
        // it already put back, so their records have to be there.
        self.save(&txn)?;

        let writes: Vec<Write> = undo
            .iter()
            .zip(&copies)
            .map(|(entry, content)| Write {
                target: entry.path.under(&self.env.home),
                content,
                mode: match &entry.before {
                    Some(FileState::File { mode, .. }) => Some(*mode),
                    _ => None,
                },
            })
            .collect();
        let written = write_contents(&writes, &mut || Ok(()));
        drop(txn);
        self.refresh()?;
        written?;
        Ok(undo.into_iter().map(|e| e.repo_path.clone()).collect())
    }
}

/// Copies what's live into a new backup folder and writes `backup.json` last. Returns the id.
/// Backups hold plaintext config, so the folder is 0700 and copies are 0600.
pub(crate) fn create(
    env: &Env,
    root_commit: &str,
    head: &str,
    kind: BackupKind,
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

    // Only what was there: below a link, a path in the backup would lead out of it.
    let copies: Vec<Write> = entries
        .iter()
        .filter(|(_, content)| !matches!(content, Content::Absent))
        .map(|(entry, content)| Write {
            target: folder.join(FILES).join(entry.path.relative()),
            content,
            mode: Some(Mode::from_bits(0o600)),
        })
        .collect();
    write_contents(&copies, &mut || Ok(()))?;
    let file = BackupFile {
        version: BACKUP_VERSION,
        root_commit: root_commit.to_string(),
        kind,
        head: Some(head.to_string()),
        at,
        entries: entries.iter().map(|(entry, _)| entry.clone()).collect(),
    };
    let json = serde_json::to_string_pretty(&file).expect("backup serializes");
    fs_util::write_atomic(&folder.join(BACKUP_FILE), &json)?;
    Ok(id)
}

/// Removes backup `id`, for a write that failed before changing anything.
pub(crate) fn discard(env: &Env, id: &str) -> Result<()> {
    let folder = backups_dir(env).join(id);
    fs::remove_dir_all(&folder).map_err(|source| Error::Write {
        path: folder,
        source,
    })
}

/// Removes complete backups beyond the newest [`KEEP_BACKUPS`].
pub(crate) fn prune(env: &Env) -> Result<()> {
    // A damaged one is left alone: what it was for is done, and nothing here can judge its age.
    let mut backups: Vec<_> = read_each(env)?
        .into_iter()
        .filter_map(|(id, file)| Some((id, file.ok()?)))
        .collect();
    sort_oldest_first(&mut backups);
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
    #[serde(default)]
    kind: BackupKind,
    /// The data repo's HEAD when the backup was taken; `None` in backups from before it was
    /// kept.
    #[serde(default)]
    head: Option<String>,
    at: Timestamp,
    entries: Vec<BackupEntry>,
}

/// Complete backups, oldest first.
fn read_all(env: &Env) -> Result<Vec<(String, BackupFile)>> {
    let mut backups = read_each(env)?
        .into_iter()
        .map(|(id, file)| Ok((id, file?)))
        .collect::<Result<Vec<_>>>()?;
    sort_oldest_first(&mut backups);
    Ok(backups)
}

fn sort_oldest_first(backups: &mut [(String, BackupFile)]) {
    backups.sort_by(|(a_id, a), (b_id, b)| (a.at, a_id).cmp(&(b.at, b_id)));
}

/// Every backup, in no order, with why one can't be read. Folders without `backup.json` are
/// incomplete and skipped.
fn read_each(env: &Env) -> Result<Vec<(String, Result<BackupFile>)>> {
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
        if let Some(file) = read_one(&entry.path()).transpose() {
            backups.push((id, file));
        }
    }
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
    use std::os::unix::fs::symlink;
    use std::time::{Duration, SystemTime};

    use super::*;
    use crate::capture::Pick;
    use crate::compare::Action;
    use crate::context::tests::{Fixture, chmod, file};
    use crate::git::tests::git;
    use crate::merge::tests::{A, both_changed, merged};

    const MANIFEST: &str = r#"version = 1
[profiles.base]
[[entry]]
profile = "base"
target = "~/.config/app"
"#;

    fn ctx(f: &Fixture) -> Context {
        Context::load(f.env.clone()).unwrap()
    }

    /// `a` changed on laptop and `new` created there, both restored here.
    fn restored() -> (Fixture, String) {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.snapshot(A, "theirs\n")
            .base(A, Some("mine\n"))
            .live(".config/app/a", "mine\n");
        f.snapshot("base/.config/app/new", "created\n");
        let mut ctx = ctx(&f);
        let picks = [A, "base/.config/app/new"].map(|repo_path| Pick {
            repo_path: repo_path.into(),
            action: Action::Restore,
        });
        let plan = ctx.plan_restore(&picks).unwrap();
        let id = ctx.apply_restore(plan).unwrap().backup.unwrap();
        (f, id)
    }

    fn merge_done() -> (Fixture, String) {
        let f = both_changed(
            "one\ntwo\nthree\n",
            "ONE\ntwo\nthree\n",
            "one\ntwo\nTHREE\n",
        );
        let result = merged(&f, "exit 1");
        let mut ctx = ctx(&f);
        let plan = ctx.plan_merge(&[result]).unwrap();
        let id = ctx.apply_merge(plan).unwrap().backup;
        (f, id)
    }

    #[test]
    fn an_undo_plan_lists_what_goes_back_and_the_kind_of_backup() {
        let (f, id) = restored();

        let plan = ctx(&f).plan_undo(&id).unwrap();

        assert_eq!(plan.id, id);
        assert_eq!(plan.kind, BackupKind::Restore);
        let items: Vec<(&str, Option<FileState>, bool)> = plan
            .items
            .iter()
            .map(|item| {
                (
                    item.entry.repo_path.as_str(),
                    item.entry.before.clone(),
                    item.since.is_some(),
                )
            })
            .collect();
        assert_eq!(
            items,
            [
                (A, Some(file("mine\n", 0o644)), false),
                ("base/.config/app/new", None, false),
            ]
        );
    }

    #[test]
    fn an_undo_plan_of_a_merge_says_it_was_captured_and_whether_it_was_pushed() {
        let (f, id) = merge_done();

        let plan = ctx(&f).plan_undo(&id).unwrap();

        assert_eq!(plan.kind, BackupKind::Merge);
        let since = plan.items[0].since.clone().unwrap();
        assert_eq!(since.commit, git(&f.repo, &["rev-parse", "HEAD"]).trim());
        assert_eq!(since.machine.as_deref(), Some("test-mac"));
        assert!(since.mine && !since.pushed);
        f.rename("new-name");
        let renamed = ctx(&f).plan_undo(&id).unwrap().items[0].since.clone();
        let renamed = renamed.unwrap();
        assert_eq!(renamed.machine.as_deref(), Some("new-name"));
        assert!(renamed.mine);

        let hub = f.dir.path().join("hub.git");
        let hub = hub.to_str().unwrap();
        git(f.dir.path(), &["init", "-q", "--bare", "-b", "main", hub]);
        git(&f.repo, &["remote", "add", "origin", hub]);
        git(&f.repo, &["push", "-q", "-u", "origin", "main"]);
        assert!(
            ctx(&f).plan_undo(&id).unwrap().items[0]
                .since
                .as_ref()
                .unwrap()
                .pushed
        );
    }

    #[test]
    fn an_undo_plan_names_a_change_from_another_machine_since_the_restore() {
        let (f, id) = restored();
        f.snapshot_uncommitted(A, "theirs again\n");
        git(
            &f.repo,
            &[
                "commit",
                "-q",
                "-am",
                "Capture 1 file from laptop\n\nMachine: laptop",
            ],
        );

        let plan = ctx(&f).plan_undo(&id).unwrap();

        let since = plan.items[0].since.clone().unwrap();
        assert_eq!(since.machine.as_deref(), Some("laptop"));
        assert!(!since.mine);
        assert_eq!(plan.items[1].since, None, "new wasn't touched since");
    }

    // The newest name may be in a commit that touched none of the files.
    #[test]
    fn an_undo_plan_tells_a_machine_with_this_ones_name_apart() {
        let (f, id) = restored();
        f.captured_on("mini", Some("ID1"), (A, "theirs again\n"));
        f.captured_on("test-mac", Some("ID1"), ("base/other", "x"));

        let plan = ctx(&f).plan_undo(&id).unwrap();

        let since = plan.items[0].since.clone().unwrap();
        assert_eq!(since.machine.as_deref(), Some("test-mac"));
        assert!(!since.mine);
    }

    #[test]
    fn a_backup_whose_head_git_no_longer_has_reports_nothing_since() {
        let (f, id) = restored();
        git(&f.repo, &["commit", "-q", "--amend", "-m", "rewritten"]);
        git(&f.repo, &["reflog", "expire", "--expire=now", "--all"]);
        git(&f.repo, &["gc", "-q", "--prune=now"]);

        let plan = ctx(&f).plan_undo(&id).unwrap();

        assert!(plan.items.iter().all(|item| item.since.is_none()));
    }

    #[test]
    fn an_undo_plan_refuses_a_file_changed_since() {
        let (f, id) = restored();
        f.live(".config/app/a", "edited\n");

        let err = ctx(&f).plan_undo(&id).unwrap_err();

        assert!(matches!(err, Error::ChangedSinceRestore(_)), "{err:?}");
    }

    #[test]
    fn a_backup_from_before_kinds_reads_as_a_restore_with_nothing_known_since() {
        let (f, id) = restored();
        let path = backups_dir(&f.env).join(&id).join("backup.json");
        let mut json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let object = json.as_object_mut().unwrap();
        object.remove("kind");
        object.remove("head");
        fs::write(&path, json.to_string()).unwrap();

        let plan = ctx(&f).plan_undo(&id).unwrap();

        assert_eq!(plan.kind, BackupKind::Restore);
        assert!(plan.items.iter().all(|item| item.since.is_none()));
        assert_eq!(ctx(&f).backups().unwrap()[0].kind, BackupKind::Restore);
    }

    /// `a` and `b` changed there; both restored here.
    fn two_restored() -> (Fixture, String) {
        let f = Fixture::new(MANIFEST, &["base"]);
        let mut picks = Vec::new();
        for name in ["a", "b"] {
            let repo_path = format!("base/.config/app/{name}");
            f.snapshot(&repo_path, "theirs")
                .base(&repo_path, Some("mine"))
                .live(&format!(".config/app/{name}"), "mine");
            picks.push(Pick {
                repo_path,
                action: Action::Restore,
            });
        }
        let mut ctx = ctx(&f);
        let plan = ctx.plan_restore(&picks).unwrap();
        let id = ctx.apply_restore(plan).unwrap().backup.unwrap();
        (f, id)
    }

    #[test]
    fn an_undo_with_a_damaged_or_missing_copy_writes_nothing() {
        for damage in ["damaged", "missing"] {
            let (f, id) = two_restored();
            let copy = backups_dir(&f.env).join(&id).join("files/.config/app/b");
            match damage {
                "damaged" => fs::write(&copy, "half a co").unwrap(),
                _ => fs::remove_file(&copy).unwrap(),
            }

            let err = ctx(&f).undo_restore(&id).unwrap_err();

            assert!(
                matches!(&err, Error::BackupCorrupt(path) if *path == copy),
                "{damage}: {err:?}"
            );
            for name in [".config/app/a", ".config/app/b"] {
                let live = f.read_live(name);
                assert_eq!(live.as_deref(), Some("theirs"), "{damage}: {name}");
            }
        }
    }

    // The copies hold config as it was, which may be private; the mode that goes back is the
    // one recorded, not the copy's.
    #[test]
    fn copies_are_private_and_undo_puts_the_old_mode_back() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.snapshot(A, "theirs").live(".config/app/a", "mine");
        let live = f.env.home.join(".config/app/a");
        chmod(&live, 0o755);
        let mut ctx = ctx(&f);
        let pick = Pick {
            repo_path: A.into(),
            action: Action::TakeSnapshot,
        };
        let plan = ctx.plan_restore(&[pick]).unwrap();
        let id = ctx.apply_restore(plan).unwrap().backup.unwrap();
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&live), 0o644);

        let root = backups_dir(&f.env);
        assert_eq!(mode(&root), 0o700);
        assert_eq!(mode(&root.join(&id)), 0o700);
        let copy = root.join(&id).join("files/.config/app/a");
        assert_eq!(mode(&copy), 0o600);

        ctx.undo_restore(&id).unwrap();

        assert_eq!(f.read_live(".config/app/a").as_deref(), Some("mine"));
        assert_eq!(mode(&live), 0o755);
    }

    #[test]
    fn undo_puts_a_replaced_link_back_as_a_link() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.snapshot(A, "theirs").live("shared/a", "shared");
        let live = f.env.home.join(".config/app/a");
        fs::create_dir_all(live.parent().unwrap()).unwrap();
        symlink("../../shared/a", &live).unwrap();
        let mut ctx = ctx(&f);
        let pick = Pick {
            repo_path: A.into(),
            action: Action::TakeSnapshot,
        };
        let plan = ctx.plan_restore(&[pick]).unwrap();
        let id = ctx.apply_restore(plan).unwrap().backup.unwrap();
        assert!(!live.is_symlink());
        assert_eq!(f.read_live("shared/a").as_deref(), Some("shared"));

        ctx.undo_restore(&id).unwrap();

        assert_eq!(fs::read_link(&live).unwrap(), Path::new("../../shared/a"));
    }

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

    // Without its record, a file the undo already took away reads as deleted here, and the next
    // capture would delete it on every machine.
    #[test]
    fn an_undo_that_fails_partway_can_run_again_and_puts_every_record_back() {
        use crate::State;
        let f = Fixture::new(MANIFEST, &["base"]);
        const B: &str = "base/.config/app/sub/b";
        // `a` is new there; `sub/b` changed there.
        f.snapshot(A, "theirs")
            .snapshot(B, "theirs")
            .base(B, Some("mine"))
            .live(".config/app/sub/b", "mine");
        let before = f.status();
        assert_eq!(before[".config/app/a"], State::MissingHere);
        let picks = [A, B].map(|repo_path| Pick {
            repo_path: repo_path.into(),
            action: Action::Restore,
        });
        let mut ctx = ctx(&f);
        let plan = ctx.plan_restore(&picks).unwrap();
        let id = ctx.apply_restore(plan).unwrap().backup.unwrap();
        let folder = f.env.home.join(".config/app/sub");

        // Deletions go first, so `a` is gone when `sub/b` fails.
        chmod(&folder, 0o555);
        let failed = ctx.undo_restore(&id);
        chmod(&folder, 0o755);

        assert!(matches!(failed, Err(Error::Write { .. })), "{failed:?}");
        assert_eq!(f.read_live(".config/app/a"), None);
        assert_eq!(f.read_live(".config/app/sub/b").as_deref(), Some("theirs"));
        let seen: Vec<State> = ctx
            .status()
            .unwrap()
            .files
            .iter()
            .map(|f| f.state)
            .collect();
        assert_eq!(
            seen,
            [State::MissingHere, State::Clean { record_base: true }]
        );

        ctx.undo_restore(&id).unwrap();

        assert_eq!(f.status(), before);
    }

    // The usual Stow move: the folder goes elsewhere and a link takes its place, so the files
    // still read the same through it.
    #[test]
    fn a_folder_linked_since_is_never_written_through() {
        for write in ["apply", "undo", "merge"] {
            let f = match write {
                "merge" => both_changed("1\n2\n3\n", "mine\n2\n3\n", "1\n2\ntheirs\n"),
                _ => Fixture::new(MANIFEST, &["base"]),
            };
            if write != "merge" {
                f.snapshot(A, "theirs")
                    .base(A, Some("mine"))
                    .live(".config/app/a", "mine");
            }
            let mut ctx = ctx(&f);
            let pick = Pick {
                repo_path: A.into(),
                action: Action::Restore,
            };
            let move_and_link = || {
                let (app, moved) = (f.env.home.join(".config/app"), f.env.home.join("moved"));
                fs::rename(&app, &moved).unwrap();
                symlink(&moved, &app).unwrap();
                fs::read_to_string(moved.join("a")).unwrap()
            };

            let (before, refused) = match write {
                "apply" => {
                    let plan = ctx.plan_restore(&[pick]).unwrap();
                    (move_and_link(), ctx.apply_restore(plan).map(|_| ()))
                }
                "undo" => {
                    let plan = ctx.plan_restore(&[pick]).unwrap();
                    let id = ctx.apply_restore(plan).unwrap().backup.unwrap();
                    (move_and_link(), ctx.undo_restore(&id).map(|_| ()))
                }
                _ => {
                    let plan = ctx.plan_merge(&[merged(&f, "exit 1")]).unwrap();
                    (move_and_link(), ctx.apply_merge(plan).map(|_| ()))
                }
            };

            assert!(
                matches!(&refused, Err(Error::LinkedFolder(path)) if path.relative() == ".config/app"),
                "{write}: {refused:?}"
            );
            assert_eq!(f.read_live("moved/a"), Some(before), "{write}");
        }
    }

    // The apply is done by then: an error would say it failed.
    #[test]
    fn a_damaged_old_backup_doesnt_fail_an_apply_that_worked() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.snapshot(A, "theirs");
        let damaged = backups_dir(&f.env).join("20200101T000000Z");
        fs::create_dir_all(&damaged).unwrap();
        fs::write(damaged.join("backup.json"), "{").unwrap();
        let mut ctx = ctx(&f);
        let pick = Pick {
            repo_path: A.into(),
            action: Action::Restore,
        };
        let plan = ctx.plan_restore(&[pick]).unwrap();

        let outcome = ctx.apply_restore(plan).unwrap();

        assert_eq!(f.read_live(".config/app/a").as_deref(), Some("theirs"));
        assert!(damaged.exists(), "kept, to look at");
        // Skipped here, the last apply could look like an older one.
        assert!(matches!(ctx.backups(), Err(Error::ParseState { .. })));
        ctx.undo_restore(&outcome.backup.unwrap()).unwrap();
        assert_eq!(f.read_live(".config/app/a"), None);
    }
}
