//! The sync state: what this machine last synced for each path, kept on the
//! machine in `<state dir>/<repo-id>.json`, never in the data repo.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process;
use std::thread;
use std::time::{Duration, SystemTime};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use ulid::Ulid;

use crate::compare::{Base, FileState};
use crate::paths::Mode;
use crate::{Env, Error, Result, fs_util};

pub const STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq)]
pub struct SyncState {
    pub machine: MachineId,
    pub repo: RepoId,
    /// Keyed by repo path (`pi/.pi/agent/settings.json`).
    pub entries: BTreeMap<String, Record>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineId {
    /// Random, made once when this machine first syncs the repo; the identity, so a reinstalled
    /// machine with the same name doesn't inherit stale bases.
    pub id: String,
    /// Cosmetic, from the machine config.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoId {
    /// The data repo's root commit, full hash. The state file is named after its first 16 chars.
    pub root_commit: String,
    pub path: PathBuf,
}

/// What one path held at its last sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "StoredRecord", into = "StoredRecord")]
pub struct Record {
    /// `None` when the sync agreed the path doesn't exist.
    pub state: Option<FileState>,
    /// The data repo commit whose snapshot holds exactly this, for the merge base. For a file that
    /// a switch of profiles left ready to apply, no commit has it in this profile, and this is the
    /// root commit: a merge of that file has no base.
    pub commit: String,
    pub op: Op,
    pub at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Capture,
    Restore,
    /// First sync found live and snapshot equal, or a later sync healed the base.
    Adopt,
}

impl SyncState {
    /// `<state dir>/<first 16 chars of the root commit>.json`.
    pub fn path(env: &Env, root_commit: &str) -> Result<PathBuf> {
        Ok(env
            .state_dir
            .join(format!("{}.json", repo_id(root_commit)?)))
    }

    /// Reads this machine's state for the repo. With no file yet, starts empty with a new machine
    /// id. If the file belongs to another repo (root commits differ), keeps the machine id but
    /// drops every record, so the compare treats each path as having no base.
    pub fn load(env: &Env, repo: RepoId, machine_name: &str) -> Result<SyncState> {
        let path = SyncState::path(env, &repo.root_commit)?;
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Ok(SyncState {
                    machine: MachineId {
                        id: Ulid::from_datetime(env.clock.now()).to_string(),
                        name: machine_name.to_string(),
                    },
                    repo,
                    entries: BTreeMap::new(),
                });
            }
            Err(source) => return Err(Error::Read { path, source }),
        };
        let parse_error = |source| Error::ParseState {
            path: path.clone(),
            source,
        };

        let VersionOnly { version } = serde_json::from_str(&text).map_err(parse_error)?;
        if version != STATE_VERSION {
            return Err(Error::UnsupportedVersion {
                path,
                found: version,
                supported: STATE_VERSION,
            });
        }
        let file: StateFile = serde_json::from_str(&text).map_err(parse_error)?;

        let same_repo = file.repo.root_commit == repo.root_commit;
        Ok(SyncState {
            machine: MachineId {
                id: file.machine.id,
                name: machine_name.to_string(),
            },
            repo,
            entries: if same_repo {
                file.entries
            } else {
                BTreeMap::new()
            },
        })
    }

    /// Writes the state atomically. Taking the lock proves this process holds it.
    pub fn save(&self, env: &Env, lock: &StateLock) -> Result<()> {
        debug_assert_eq!(lock.path, lock_path(env, &self.repo.root_commit)?);
        let file = StateFile {
            version: STATE_VERSION,
            machine: self.machine.clone(),
            repo: self.repo.clone(),
            entries: self.entries.clone(),
        };
        // Strings, numbers and maps with string keys always serialize.
        let text = serde_json::to_string_pretty(&file).expect("sync state serializes");
        fs_util::write_atomic(&SyncState::path(env, &self.repo.root_commit)?, &text)
    }

    pub fn base(&self, repo_path: &str) -> Base<'_> {
        match self.entries.get(repo_path) {
            None => Base::Unknown,
            Some(Record { state: None, .. }) => Base::Missing,
            Some(Record {
                state: Some(state), ..
            }) => Base::Present(state),
        }
    }

    pub fn record(
        &mut self,
        repo_path: &str,
        state: Option<FileState>,
        commit: &str,
        op: Op,
        at: SystemTime,
    ) {
        let record = Record {
            state,
            commit: commit.to_string(),
            op,
            // Only a clock set past the year 9999 fails here.
            at: Timestamp::try_from(at).unwrap_or(Timestamp::UNIX_EPOCH),
        };
        self.entries.insert(repo_path.to_string(), record);
    }
}

/// An advisory lock on one repo's state, held until dropped. Only one dotlens works on a
/// repo at a time; a second fails at once and names the first.
#[derive(Debug)]
pub struct StateLock {
    path: PathBuf,
    _file: File,
}

impl StateLock {
    /// Takes the lock without waiting, or fails with [`Error::Locked`] naming the holder's PID.
    /// The lock file stays behind after release; only the OS lock on it counts.
    pub fn acquire(env: &Env, root_commit: &str) -> Result<StateLock> {
        let path = lock_path(env, root_commit)?;
        let write_error = |source| Error::Write {
            path: path.clone(),
            source,
        };
        fs::create_dir_all(&env.state_dir).map_err(write_error)?;
        // Not truncated on open: the holder's PID must survive a failed attempt.
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(write_error)?;

        match try_lock_briefly(&file) {
            Ok(()) => {
                file.set_len(0).map_err(write_error)?;
                write!(file, "{}", process::id()).map_err(write_error)?;
                Ok(StateLock { path, _file: file })
            }
            Err(TryLockError::WouldBlock) => {
                let mut holder = String::new();
                let pid = file
                    .read_to_string(&mut holder)
                    .ok()
                    .and_then(|_| holder.trim().parse().ok());
                Err(Error::Locked { path, pid })
            }
            Err(TryLockError::Error(source)) => Err(write_error(source)),
        }
    }

    pub(crate) fn is_for(&self, env: &Env, root_commit: &str) -> bool {
        lock_path(env, root_commit).is_ok_and(|path| path == self.path)
    }
}

/// Tries the lock a few times over about a quarter second before giving up. A process spawned by
/// another thread briefly holds an inherited handle on the lock file, so a lock just released
/// can look taken for a moment. Counted tries, not a clock (`Env` owns time).
fn try_lock_briefly(file: &File) -> std::result::Result<(), TryLockError> {
    const TRIES: u32 = 25;
    for _ in 1..TRIES {
        match file.try_lock() {
            Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
            other => return other,
        }
    }
    file.try_lock()
}

fn repo_id(root_commit: &str) -> Result<&str> {
    let is_hash = root_commit.len() >= 16 && root_commit.bytes().all(|b| b.is_ascii_hexdigit());
    if is_hash {
        Ok(&root_commit[..16])
    } else {
        Err(Error::BadRootCommit(root_commit.to_string()))
    }
}

fn lock_path(env: &Env, root_commit: &str) -> Result<PathBuf> {
    Ok(env
        .state_dir
        .join(format!("{}.lock", repo_id(root_commit)?)))
}

/// Read first, so a newer file is refused before its unknown shape is.
#[derive(Deserialize)]
struct VersionOnly {
    version: u32,
}

#[derive(Serialize, Deserialize)]
struct StateFile {
    version: u32,
    machine: MachineId,
    repo: RepoId,
    #[serde(default)]
    entries: BTreeMap<String, Record>,
}

/// A record as stored: `kind` plus the fields that kind needs.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredRecord {
    kind: StoredKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<Mode>,
    commit: String,
    op: Op,
    at: Timestamp,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum StoredKind {
    File,
    Symlink,
    Absent,
}

impl TryFrom<StoredRecord> for Record {
    type Error = String;

    fn try_from(stored: StoredRecord) -> std::result::Result<Record, String> {
        let state = match (stored.kind, stored.sha256, stored.mode) {
            (StoredKind::File, Some(sha256), Some(mode)) => Some(FileState::File { sha256, mode }),
            (StoredKind::Symlink, Some(sha256), None) => Some(FileState::Symlink { sha256 }),
            (StoredKind::Absent, None, None) => None,
            _ => {
                return Err(
                    "a file needs sha256 and mode, a symlink only sha256, absent neither".into(),
                );
            }
        };
        Ok(Record {
            state,
            commit: stored.commit,
            op: stored.op,
            at: stored.at,
        })
    }
}

impl From<Record> for StoredRecord {
    fn from(record: Record) -> StoredRecord {
        let (kind, sha256, mode) = match record.state {
            Some(FileState::File { sha256, mode }) => (StoredKind::File, Some(sha256), Some(mode)),
            Some(FileState::Symlink { sha256 }) => (StoredKind::Symlink, Some(sha256), None),
            None => (StoredKind::Absent, None, None),
        };
        StoredRecord {
            kind,
            sha256,
            mode,
            commit: record.commit,
            op: record.op,
            at: record.at,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;
    use crate::FixedClock;

    const ROOT: &str = "9f2c4e1a7b3d5f60718293a4b5c6d7e8f9012345";
    const OTHER_ROOT: &str = "9f2c4e1a7b3d5f60aaaaaaaaaaaaaaaaaaaaaaaa";
    // 2026-12-15T18:04:11Z
    const NOW: u64 = 1_797_357_851;

    struct Fixture {
        _dir: TempDir,
        env: Env,
    }

    fn fixture() -> Fixture {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        let env = Env::from_vars(|name| (name == "HOME").then(|| OsString::from(&home))).unwrap();
        let env = Env {
            clock: Arc::new(FixedClock(at())),
            ..env
        };
        Fixture { _dir: dir, env }
    }

    fn at() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(NOW)
    }

    fn repo(root: &str) -> RepoId {
        RepoId {
            root_commit: root.into(),
            path: PathBuf::from("/h/dotfiles"),
        }
    }

    fn file(sha: &str, mode: u32) -> FileState {
        FileState::File {
            sha256: sha.into(),
            mode: Mode::from_bits(mode),
        }
    }

    fn saved(f: &Fixture, state: &SyncState) {
        let lock = StateLock::acquire(&f.env, &state.repo.root_commit).unwrap();
        state.save(&f.env, &lock).unwrap();
    }

    #[test]
    fn the_file_is_named_after_the_root_commit() {
        let f = fixture();

        assert_eq!(
            SyncState::path(&f.env, ROOT).unwrap(),
            f.env.state_dir.join("9f2c4e1a7b3d5f60.json")
        );
    }

    #[test]
    fn a_root_commit_that_isnt_a_hash_is_refused() {
        let f = fixture();

        for bad in ["", "9f2c", "../../../etc/passwd", "zzzzzzzzzzzzzzzzzzzz"] {
            assert!(
                matches!(SyncState::path(&f.env, bad), Err(Error::BadRootCommit(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_first_load_starts_empty_with_a_new_machine_id() {
        let f = fixture();

        let state = SyncState::load(&f.env, repo(ROOT), "work-mac").unwrap();

        assert!(state.entries.is_empty());
        assert_eq!(state.machine.name, "work-mac");
        let id = ulid::Ulid::from_string(&state.machine.id).unwrap();
        assert_eq!(id.datetime(), at(), "the id's time comes from Env's clock");
        assert!(
            !SyncState::path(&f.env, ROOT).unwrap().exists(),
            "load doesn't write"
        );
    }

    #[test]
    fn the_machine_id_is_made_once_and_the_name_follows_the_config() {
        let f = fixture();
        let first = SyncState::load(&f.env, repo(ROOT), "work-mac").unwrap();
        saved(&f, &first);

        let again = SyncState::load(&f.env, repo(ROOT), "renamed-mac").unwrap();

        assert_eq!(again.machine.id, first.machine.id);
        assert_eq!(again.machine.name, "renamed-mac");
    }

    #[test]
    fn records_round_trip_in_the_design_format() {
        let f = fixture();
        let mut state = SyncState::load(&f.env, repo(ROOT), "work-mac").unwrap();
        state.record(
            "base/.zshrc",
            Some(file("e3b0", 0o644)),
            "a1b2",
            Op::Capture,
            at(),
        );
        state.record(
            "base/.vimrc",
            Some(FileState::Symlink {
                sha256: "77aa".into(),
            }),
            "a1b2",
            Op::Restore,
            at(),
        );
        state.record("base/.old", None, "c3d4", Op::Adopt, at());
        saved(&f, &state);

        let text = fs::read_to_string(SyncState::path(&f.env, ROOT).unwrap()).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["version"], 1);
        assert_eq!(json["repo"]["rootCommit"], ROOT);
        assert_eq!(
            json["entries"]["base/.zshrc"],
            serde_json::json!({
                "kind": "file",
                "sha256": "e3b0",
                "mode": "0644",
                "commit": "a1b2",
                "op": "capture",
                "at": "2026-12-15T18:04:11Z"
            })
        );
        assert_eq!(json["entries"]["base/.vimrc"]["kind"], "symlink");
        assert_eq!(json["entries"]["base/.old"]["kind"], "absent");
        assert_eq!(
            SyncState::load(&f.env, repo(ROOT), "work-mac").unwrap(),
            state
        );
    }

    #[test]
    fn base_reflects_the_records() {
        let f = fixture();
        let mut state = SyncState::load(&f.env, repo(ROOT), "m").unwrap();
        let a = file("A", 0o644);
        state.record("base/a", Some(a.clone()), "c", Op::Capture, at());
        state.record("base/gone", None, "c", Op::Capture, at());

        assert_eq!(state.base("base/a"), Base::Present(&a));
        assert_eq!(state.base("base/gone"), Base::Missing);
        assert_eq!(state.base("base/never"), Base::Unknown);
    }

    #[test]
    fn a_root_commit_mismatch_means_no_base() {
        let f = fixture();
        let mut theirs = SyncState::load(&f.env, repo(OTHER_ROOT), "m").unwrap();
        theirs.record("base/a", Some(file("A", 0o644)), "c", Op::Capture, at());
        // Same 16-char prefix, so the same file name, but a different repo.
        saved(&f, &theirs);

        let ours = SyncState::load(&f.env, repo(ROOT), "m").unwrap();

        assert_eq!(ours.base("base/a"), Base::Unknown);
        assert_eq!(ours.repo.root_commit, ROOT);
        assert_eq!(ours.machine.id, theirs.machine.id);
    }

    #[test]
    fn save_replaces_the_file_and_leaves_no_temp_files() {
        let f = fixture();
        let mut state = SyncState::load(&f.env, repo(ROOT), "m").unwrap();
        saved(&f, &state);
        state.record("base/a", Some(file("A", 0o644)), "c", Op::Capture, at());
        saved(&f, &state);

        let names: Vec<_> = fs::read_dir(&f.env.state_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        let mut names = names;
        names.sort();
        assert_eq!(names, ["9f2c4e1a7b3d5f60.json", "9f2c4e1a7b3d5f60.lock"]);
        assert_eq!(SyncState::load(&f.env, repo(ROOT), "m").unwrap(), state);
    }

    #[test]
    fn a_failed_save_leaves_the_old_file_intact() {
        let f = fixture();
        let state = SyncState::load(&f.env, repo(ROOT), "m").unwrap();
        saved(&f, &state);
        let path = SyncState::path(&f.env, ROOT).unwrap();
        let before = fs::read_to_string(&path).unwrap();
        let lock = StateLock::acquire(&f.env, ROOT).unwrap();
        let mut changed = state.clone();
        changed.record("base/a", Some(file("A", 0o644)), "c", Op::Capture, at());
        fs::set_permissions(&f.env.state_dir, fs::Permissions::from_mode(0o555)).unwrap();

        let result = changed.save(&f.env, &lock);
        fs::set_permissions(&f.env.state_dir, fs::Permissions::from_mode(0o755)).unwrap();

        assert!(matches!(result, Err(Error::Write { .. })), "{result:?}");
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn a_newer_state_file_is_refused() {
        let f = fixture();
        let path = SyncState::path(&f.env, ROOT).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, r#"{"version": 2}"#).unwrap();

        let err = SyncState::load(&f.env, repo(ROOT), "m").unwrap_err();

        assert!(
            matches!(err, Error::UnsupportedVersion { found: 2, .. }),
            "{err:?}"
        );
    }

    #[test]
    fn a_corrupt_state_file_is_an_error_not_a_reset() {
        let f = fixture();
        let path = SyncState::path(&f.env, ROOT).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{ not json").unwrap();

        let err = SyncState::load(&f.env, repo(ROOT), "m").unwrap_err();

        assert!(matches!(err, Error::ParseState { .. }), "{err:?}");
    }

    // Starting empty would turn every change into a first-sync conflict, and the next save
    // would drop every base.
    #[test]
    fn a_state_file_that_cant_be_read_is_an_error_not_a_first_load() {
        let f = fixture();
        let path = SyncState::path(&f.env, ROOT).unwrap();
        fs::create_dir_all(&path).unwrap();

        let err = SyncState::load(&f.env, repo(ROOT), "m").unwrap_err();

        assert!(matches!(err, Error::Read { .. }), "{err:?}");
    }

    #[test]
    fn a_file_record_without_a_mode_is_corrupt() {
        let f = fixture();
        let path = SyncState::path(&f.env, ROOT).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            serde_json::json!({
                "version": 1,
                "machine": { "id": "01JF8Q", "name": "m" },
                "repo": { "rootCommit": ROOT, "path": "/h/dotfiles" },
                "entries": {
                    "base/a": { "kind": "file", "sha256": "A", "commit": "c", "op": "capture",
                                "at": "2026-12-15T18:04:11Z" }
                }
            })
            .to_string(),
        )
        .unwrap();

        let err = SyncState::load(&f.env, repo(ROOT), "m").unwrap_err();

        assert!(matches!(err, Error::ParseState { .. }), "{err:?}");
    }

    #[test]
    fn a_second_lock_fails_at_once_naming_the_holder() {
        let f = fixture();
        let _held = StateLock::acquire(&f.env, ROOT).unwrap();

        let err = StateLock::acquire(&f.env, ROOT).unwrap_err();

        assert!(
            matches!(err, Error::Locked { pid: Some(pid), .. } if pid == std::process::id()),
            "{err:?}"
        );
        assert!(err.to_string().contains(&std::process::id().to_string()));
    }

    #[test]
    fn the_lock_is_released_on_drop() {
        let f = fixture();
        drop(StateLock::acquire(&f.env, ROOT).unwrap());

        assert!(StateLock::acquire(&f.env, ROOT).is_ok());
    }

    // A child process spawned by another thread briefly holds an inherited handle on the lock
    // file, so a lock just released can look taken. A TUI or desktop app runs git on threads.
    #[test]
    fn a_released_lock_can_be_taken_while_other_threads_spawn_processes() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let f = fixture();
        let stop = Arc::new(AtomicBool::new(false));
        let spawners: Vec<_> = (0..4)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let _ = std::process::Command::new("true").status();
                    }
                })
            })
            .collect();

        let failures = (0..200)
            .filter(|_| StateLock::acquire(&f.env, ROOT).is_err())
            .count();
        stop.store(true, Ordering::Relaxed);
        for spawner in spawners {
            spawner.join().unwrap();
        }

        assert_eq!(failures, 0);
    }

    #[test]
    fn a_holder_that_wrote_no_pid_is_still_reported() {
        let f = fixture();
        fs::create_dir_all(&f.env.state_dir).unwrap();
        let raw = File::create(f.env.state_dir.join("9f2c4e1a7b3d5f60.lock")).unwrap();
        raw.try_lock().unwrap();

        let err = StateLock::acquire(&f.env, ROOT).unwrap_err();

        assert!(matches!(err, Error::Locked { pid: None, .. }), "{err:?}");
    }
}
