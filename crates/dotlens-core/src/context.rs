//! Everything one dotlens run works from: this machine's config, the data repo's manifest, and
//! the sync state, loaded and checked together. `status` is the main screen's data.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::capture::{Adopt, adopts};
use crate::compare::{Base, FileState, State, classify};
use crate::content::{Content, check_room, read_live};
use crate::git::RepoState;
use crate::history::last_touches;
use crate::machine::MachineConfig;
use crate::manifest::{Entry, Manifest};
use crate::paths::{HomePath, Mode, ProfileName};
use crate::scan::{Issue, Item, ItemKind, scan, sha256_hex};
use crate::state::{Op, RepoId, StateLock, SyncState};
use crate::{Env, Error, Result, git};

/// Loaded once per run (or kept open by a TUI or desktop app, with [`Context::refresh`]).
/// Frontends read it; only the engine's operations change it, under the state lock.
#[derive(Debug)]
pub struct Context {
    pub(crate) env: Env,
    pub(crate) config: MachineConfig,
    pub(crate) manifest: Manifest,
    /// The data repo folder, resolved from the machine config.
    pub(crate) repo: PathBuf,
    pub(crate) state: SyncState,
}

/// One apply in progress: holds the state lock, the repo's HEAD, and the sync state as saved,
/// reloaded under the lock so records land on what other runs saved.
pub(crate) struct Txn {
    lock: StateLock,
    pub(crate) head: String,
    pub(crate) state: SyncState,
}

/// One tracked path, compared three ways.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileStatus {
    pub profile: ProfileName,
    pub path: HomePath,
    /// `<profile>/<path without ~/>`: the snapshot's place in the data repo and the state key.
    pub repo_path: String,
    pub live: Option<FileState>,
    /// With the mode the snapshot implies (`[modes]`, or git's 0644/0755), not the mode of the
    /// file in the repo folder.
    pub snapshot: Option<FileState>,
    pub state: State,
    /// For changes, deletions and new files there, and changes on both sides: the `Machine:`
    /// trailer of the last commit that touched the snapshot, unless it's this machine's own (a merge since
    /// undone, say), when there's no other machine to name.
    pub changed_by: Option<String>,
}

#[derive(Debug, Default)]
pub struct Status {
    /// Every path under this machine's entries, sorted by path.
    pub files: Vec<FileStatus>,
    /// Paths either side couldn't read; they're missing from `files`.
    pub issues: Vec<Issue>,
}

/// Why a command leaves a file alone over its permission in the manifest. Recorded as synced, it
/// would be wrong as soon as the edit is committed, or discarded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum UncommittedMode {
    /// Its own line in `[modes]` was added, changed or removed by hand.
    #[error("its permission in dotlens.toml isn't committed; commit it or discard it first")]
    Edited,
    /// The last commit's manifest can't be read, so no permission is known to be committed.
    #[error(
        "the last commit in the data repo has no dotlens.toml that can be read, so its permission can't be checked; commit one that works first"
    )]
    Unreadable,
}

/// The files a command leaves alone; see [`Context::uncommitted_modes`].
#[derive(Debug, Clone)]
pub enum UncommittedModes {
    /// By repo path.
    Edited(BTreeSet<String>),
    /// Every file: [`UncommittedMode::Unreadable`].
    Unreadable,
}

impl UncommittedModes {
    /// Why the file at `repo_path` is left alone; `None` when it isn't.
    pub fn why(&self, repo_path: &str) -> Option<UncommittedMode> {
        match self {
            UncommittedModes::Edited(files) => {
                files.contains(repo_path).then_some(UncommittedMode::Edited)
            }
            UncommittedModes::Unreadable => Some(UncommittedMode::Unreadable),
        }
    }
}

impl Context {
    /// Loads the machine config, the manifest from the repo it names, checks the chosen
    /// profiles against it (no two may hold the same target), and loads the sync state for the
    /// repo's root commit.
    pub fn load(env: Env) -> Result<Context> {
        let config = MachineConfig::load(&env)?;
        let repo = config.repo.resolve(&env.home);
        let manifest = Manifest::load(&repo)?;
        config.check_profiles(&manifest, &env)?;
        let root_commit = git::root_commit(&env, &repo)?;
        git::keep_bytes_exact(&env, &repo)?;
        let state = SyncState::load(
            &env,
            RepoId {
                root_commit,
                path: repo.clone(),
            },
            &config.machine,
        )?;
        Ok(Context {
            env,
            config,
            manifest,
            repo,
            state,
        })
    }

    /// Loads everything again: config, manifest and sync state may have changed on disk.
    pub fn refresh(&mut self) -> Result<()> {
        *self = Context::load(self.env.clone())?;
        Ok(())
    }

    pub fn env(&self) -> &Env {
        &self.env
    }

    pub fn config(&self) -> &MachineConfig {
        &self.config
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The data repo folder.
    pub fn repo(&self) -> &Path {
        &self.repo
    }

    pub fn state(&self) -> &SyncState {
        &self.state
    }

    /// Starts an apply: takes the lock, checks HEAD is still `planned_head` (when given), and
    /// reloads the sync state under the lock.
    pub(crate) fn begin(&self, planned_head: Option<&str>) -> Result<Txn> {
        let lock = StateLock::acquire(&self.env, &self.state.repo.root_commit)?;
        let head = self.head()?;
        if let Some(planned) = planned_head
            && planned != head
        {
            return Err(Error::RepoMovedSincePlan {
                planned: planned.to_string(),
                now: head,
            });
        }
        let mut state = SyncState::load(&self.env, self.state.repo.clone(), &self.config.machine)?;
        self.heal_bases(&mut state)?;
        self.record_gone(&mut state)?;
        self.record_modes(&mut state)?;
        Ok(Txn { lock, head, state })
    }

    /// Re-points each base whose recorded commit is no longer on this branch (rewritten by
    /// `git pull --rebase`, say) at the newest commit on it holding the same content, so a merge
    /// keeps its base after git collects the old commit. A base with no such commit stays as it
    /// is; a merge then says the base is gone.
    fn heal_bases(&self, state: &mut SyncState) -> Result<()> {
        let on_branch = git::run(&self.env, &self.repo, &["rev-list", "HEAD"])?;
        let on_branch: HashSet<&str> = on_branch.lines().collect();
        for (repo_path, record) in &mut state.entries {
            if on_branch.contains(record.commit.as_str()) {
                continue;
            }
            let Some(wanted) = record.state.as_ref().map(|state| match state {
                FileState::File { sha256, .. } | FileState::Symlink { sha256 } => sha256,
            }) else {
                continue;
            };
            let history = git::run(
                &self.env,
                &self.repo,
                &["log", "--format=%H", "HEAD", "--", repo_path],
            )?;
            let same = history.lines().find(|commit| {
                let spec = format!("{commit}:{repo_path}");
                git::run_bytes(&self.env, &self.repo, &["show", &spec])
                    .is_ok_and(|bytes| sha256_hex(&bytes) == *wanted)
            });
            if let Some(commit) = same {
                record.commit = commit.to_string();
            }
        }
        Ok(())
    }

    /// Records as missing each file that's gone on both sides. Status has no row for one, so
    /// nothing else would, and made again on one side it would read as changed on both.
    fn record_gone(&self, state: &mut SyncState) -> Result<()> {
        let gone = |repo_path: &str| {
            let here = repo_path.split_once('/').map(|(_, relative)| relative);
            let live = here.map(|relative| read_live(&self.env.home.join(relative)));
            matches!(live, Some(Ok(Content::Absent)))
                && matches!(self.read_snapshot(repo_path), Ok(Content::Absent))
        };
        let gone: Vec<String> = state
            .entries
            .iter()
            .filter(|(repo_path, record)| record.state.is_some() && gone(repo_path))
            .map(|(repo_path, _)| repo_path.clone())
            .collect();
        if gone.is_empty() {
            return Ok(());
        }
        // Deleted in the repo folder by hand and not committed: still there for git.
        let paths: Vec<&str> = gone.iter().map(String::as_str).collect();
        let dirty = git::dirty_paths(&self.env, &self.repo, &paths)?;
        for repo_path in gone.iter().filter(|path| !dirty.contains(path)) {
            if let Some(record) = state.entries.get_mut(repo_path) {
                record.state = None;
            }
        }
        Ok(())
    }

    /// Records the mode of each file synced before that has the same one here and in the last
    /// commit, when its contents differ too: the mode is agreed on, the contents aren't, so those
    /// and their commit stay as recorded. Without it, a mode changed back on one side later would
    /// match the older record, and read as never changed there.
    fn record_modes(&self, state: &mut SyncState) -> Result<()> {
        let live = |repo_path: &str| {
            let (_, relative) = repo_path.split_once('/')?;
            let metadata = std::fs::symlink_metadata(self.env.home.join(relative)).ok()?;
            let mode = metadata.permissions().mode();
            metadata.is_file().then(|| Mode::from_bits(mode))
        };
        // Usually none, and then nothing is compared.
        let changed = state.entries.iter().any(|(repo_path, record)| {
            matches!(&record.state, Some(FileState::File { mode, .. })
                if live(repo_path).is_some_and(|live| live != *mode))
        });
        if !changed {
            return Ok(());
        }
        // Only files it can compare, so nothing below a folder that's a link here. What can't be
        // read is left as it is, as in `record_matches`.
        let (Ok(status), Ok(committed)) =
            (self.status(), Manifest::committed(&self.env, &self.repo))
        else {
            return Ok(());
        };
        let now = self.with_manifest(committed);
        let paths: Vec<&str> = status.files.iter().map(|f| f.repo_path.as_str()).collect();
        let committed = git::committed(&self.env, &self.repo, &paths)?;
        for file in &status.files {
            let (Some(record), Some(FileState::File { mode: live, .. })) =
                (state.entries.get_mut(&file.repo_path), &file.live)
            else {
                continue;
            };
            let Some(FileState::File { mode, .. }) = &mut record.state else {
                continue;
            };
            if mode == live || !committed.contains(&file.repo_path) {
                continue;
            }
            let snapshot = self.read_snapshot(&file.repo_path)?.state();
            let snapshot = snapshot.map(|state| now.stored_state(&file.repo_path, state));
            if matches!(snapshot, Some(FileState::File { mode: there, .. }) if there == *live) {
                *mode = *live;
            }
        }
        Ok(())
    }

    /// Records the files that already match the data repo as synced, for right after a clone.
    pub fn record_matching(&mut self) -> Result<()> {
        let lock = StateLock::acquire(&self.env, &self.state.repo.root_commit)?;
        self.record_matches(&lock)
    }

    /// Records each file this machine and the data repo agree on, and each one gone from both, as
    /// synced. Without it, an edit made the same on two machines keeps its older base, and the
    /// next change on either one reads as made on both, or on the wrong one.
    /// An error means a match may not be saved; the next call tries again.
    pub(crate) fn record_matches(&mut self, lock: &StateLock) -> Result<()> {
        // What can't be read now is reported by whatever reads it next, and a pull may bring the
        // fix (of a bad pattern in `dotlens.toml`, say).
        if self.refresh().is_err() {
            return Ok(());
        }
        let Ok(status) = self.status() else {
            return Ok(());
        };
        // Unrelated history came in and changed the root commit; the next pull has its lock.
        if !lock.is_for(&self.env, &self.state.repo.root_commit) {
            return Ok(());
        }
        let mut state = self.state.clone();
        self.record_gone(&mut state)?;
        self.record_modes(&mut state)?;
        self.record_adopts(&mut state, &adopts(&status))?;
        if state != self.state {
            state.save(&self.env, lock)?;
            self.state = state;
        }
        Ok(())
    }

    /// Records each of `adopts` as synced, unless its base already says so: another run may have
    /// recorded a capture or restore of the same content since, and that record stays.
    ///
    /// Only what's committed now counts, the modes in the manifest included: anything else can be
    /// undone without a trace, and would then read as changed there. So this is the only
    /// place that records a match, and a command's own files aren't matches: it records those.
    fn record_adopts(&self, state: &mut SyncState, adopts: &[Adopt]) -> Result<()> {
        if adopts.is_empty() {
            return Ok(());
        }
        let paths: Vec<&str> = adopts.iter().map(|a| a.repo_path.as_str()).collect();
        let committed = git::committed(&self.env, &self.repo, &paths)?;
        // The adopts may come from a manifest edited since, or one with edits not committed.
        let now = self.with_manifest(Manifest::committed(&self.env, &self.repo)?);
        let commit = self.head()?;
        let at = self.env.clock.now();
        for Adopt {
            repo_path,
            state: live,
        } in adopts
        {
            if !committed.contains(repo_path) {
                continue;
            }
            let snapshot = self.read_snapshot(repo_path)?.state();
            let snapshot = snapshot.map(|state| now.stored_state(repo_path, state));
            let recorded = match (state.base(repo_path), live) {
                (Base::Present(base), Some(live)) => base == live,
                (Base::Missing, None) => true,
                _ => false,
            };
            if snapshot == *live && !recorded {
                state.record(repo_path, live.clone(), &commit, Op::Adopt, at);
            }
        }
        Ok(())
    }

    /// `dotlens.toml`'s text, for an edit that starts from `self.manifest`. Refuses when the
    /// file says something else by now: an edit writes whole lists, and would drop the change.
    pub(crate) fn manifest_text(&self) -> Result<String> {
        if Manifest::load(&self.repo)? != self.manifest {
            return Err(Error::ManifestChanged(Manifest::path(&self.repo)));
        }
        crate::fs_util::read(&Manifest::path(&self.repo))
    }

    /// Saves the apply's sync state, releases the lock, and refreshes this context.
    pub(crate) fn finish(&mut self, txn: Txn) -> Result<()> {
        self.save(&txn)?;
        drop(txn);
        self.refresh()
    }

    /// [`Context::finish`], recording the matches the plan came across too. What can't be
    /// checked is left out: the command did its work, and the next pull tries again.
    pub(crate) fn finish_recording(&mut self, mut txn: Txn, adopts: &[Adopt]) -> Result<()> {
        let _ = self.record_adopts(&mut txn.state, adopts);
        self.finish(txn)
    }

    /// Saves the sync state so far and keeps the lock.
    pub(crate) fn save(&self, txn: &Txn) -> Result<()> {
        txn.state.save(&self.env, &txn.lock)
    }

    /// What the data repo folder has at `repo_path`; nothing below a folder that's a link there.
    pub(crate) fn read_snapshot(&self, repo_path: &str) -> Result<Content> {
        let linked = Path::new(repo_path)
            .ancestors()
            .skip(1)
            .filter(|folder| !folder.as_os_str().is_empty())
            .any(|folder| self.repo.join(folder).is_symlink());
        if linked {
            return Ok(Content::Absent);
        }
        read_live(&self.repo.join(repo_path))
    }

    pub(crate) fn head(&self) -> Result<String> {
        git::head(&self.env, &self.repo)
    }

    /// Refuses, before anything is written here, paths that have no room: below a tracked folder
    /// that's a link here, where writing would change the files the link goes to, or where
    /// something these changes don't delete already is. Each path comes with whether it's deleted.
    pub(crate) fn check_place<'a>(
        &self,
        paths: impl Iterator<Item = (&'a HomePath, bool)>,
    ) -> Result<()> {
        let mut deletes = HashSet::new();
        let mut writes = Vec::new();
        let mut linked = Vec::new();
        for (path, deleted) in paths {
            if deleted {
                deletes.insert(Path::new(path.relative()));
            } else {
                writes.push(path.relative());
            }
            let entry = self.entry_containing(path);
            linked.extend(entry.and_then(|entry| link_above(&self.env.home, &entry.target, path)));
        }
        // A link deleted by these changes goes before anything is written below it.
        let mut linked = linked.into_iter();
        if let Some(link) = linked.find(|link| !deletes.contains(Path::new(link.relative()))) {
            return Err(Error::LinkedFolder(link));
        }
        check_room(&self.env.home, &writes, &deletes, true)
    }

    /// Refuses while the repo is mid-merge, mid-rebase or detached, or if any of `paths` has
    /// uncommitted changes, untracked files included.
    pub(crate) fn check_repo_ready(&self, paths: &[&str]) -> Result<()> {
        let state = git::repo_state(&self.env, &self.repo)?;
        if state != RepoState::Ready {
            return Err(Error::RepoBusy(state));
        }
        let dirty = git::dirty_paths(&self.env, &self.repo, paths)?;
        if !dirty.is_empty() {
            return Err(Error::RepoDirty(dirty));
        }
        Ok(())
    }

    /// The files whose line in `[modes]` was added, changed or removed since the last commit, in
    /// `dotlens.toml` as it is now or as this context read it. Capturing or writing one would
    /// record a permission that a later commit, or discarding the edit, makes wrong. Nothing else
    /// in the manifest counts.
    pub fn uncommitted_modes(&self) -> UncommittedModes {
        let Ok(committed) = Manifest::committed(&self.env, &self.repo) else {
            return UncommittedModes::Unreadable;
        };
        // One that can't be read says nothing about a file, and stops the command elsewhere.
        let now = Manifest::load(&self.repo).unwrap_or_else(|_| self.manifest.clone());
        let mut files = BTreeSet::new();
        for modes in [&now.modes, &self.manifest.modes] {
            let paths = modes.keys().chain(committed.modes.keys());
            let changed = paths.filter(|path| modes.get(*path) != committed.modes.get(*path));
            files.extend(changed.cloned());
        }
        UncommittedModes::Edited(files)
    }

    /// Refuses, before anything is written, files that [`Context::uncommitted_modes`] names. A
    /// plan leaves them out already; this is for an edit made since.
    pub(crate) fn check_modes_committed<'a>(
        &self,
        files: impl Iterator<Item = (&'a HomePath, &'a str)>,
    ) -> Result<()> {
        let mut files = files.peekable();
        if files.peek().is_none() {
            return Ok(());
        }
        let modes = self.uncommitted_modes();
        let blocked: Vec<_> = files
            .filter_map(|(path, repo_path)| Some((path.to_string(), modes.why(repo_path)?)))
            .collect();
        match blocked.first() {
            None => Ok(()),
            Some(&(_, why)) => Err(Error::UncommittedMode {
                paths: blocked.into_iter().map(|(path, _)| path).collect(),
                why,
            }),
        }
    }

    /// This machine's context with `home` in place of the real one, for planning.
    pub(crate) fn with_home(&self, home: &Path) -> Context {
        Context {
            env: Env {
                home: home.to_path_buf(),
                ..self.env.clone()
            },
            config: self.config.clone(),
            manifest: self.manifest.clone(),
            repo: self.repo.clone(),
            state: self.state.clone(),
        }
    }

    /// Compares every path under this machine's entries. Reads only; recording a base that
    /// `Clean { record_base }` asks for is left to the next pull, capture or restore.
    pub fn status(&self) -> Result<Status> {
        let mut scanned = Vec::new();
        let entries = self
            .manifest
            .entries
            .iter()
            .filter(|entry| self.config.profiles.contains(&entry.profile));
        for entry in entries {
            let live = scan(entry, &self.env.home)?;
            // The profile folder stands in for home, so snapshot paths line up with live ones.
            let snapshot_root = self.repo.join(entry.profile.as_str());
            let snapshot = scan(entry, &snapshot_root)?;
            let mut issues = Vec::new();
            // Unreadable isn't missing: a path at or under one either side couldn't read gets no
            // state, so nothing offers to delete or restore it.
            let mut unreadable: Vec<PathBuf> = live
                .issues
                .iter()
                .filter_map(|issue| issue.path().strip_prefix(&self.env.home).ok())
                .chain(
                    snapshot
                        .issues
                        .iter()
                        .filter_map(|issue| issue.path().strip_prefix(&snapshot_root).ok()),
                )
                .map(PathBuf::from)
                .collect();
            // Nor does a path below a folder that's a link here: the scan doesn't follow it, so
            // its files would read as deleted, and writing them would land where the link goes.
            for item in &snapshot.items {
                let by_path = |here: &Item| here.path.relative().cmp(item.path.relative());
                if live.items.binary_search_by(by_path).is_ok() {
                    continue;
                }
                if unreadable
                    .iter()
                    .any(|path| Path::new(item.path.relative()).starts_with(path))
                {
                    continue;
                }
                let link = link_above(&self.env.home, &entry.target, &item.path);
                // A link both sides had, replaced there: it goes first.
                let replaced = |link: &HomePath| {
                    let synced = self.state.base(&repo_path(entry, link));
                    let here = live.items.iter().find(|here| here.path == *link);
                    here.is_some_and(|here| synced == Base::Present(&FileState::from(&here.kind)))
                };
                if let Some(link) = link.filter(|link| !replaced(link)) {
                    issues.push(Issue::LinkedFolder(link.under(&self.env.home)));
                    unreadable.push(PathBuf::from(link.relative()));
                }
            }
            issues.extend(live.issues);
            issues.extend(snapshot.issues);

            let mut sides: BTreeMap<HomePath, Sides> = BTreeMap::new();
            for item in live.items {
                sides.entry(item.path).or_default().live = Some(FileState::from(&item.kind));
            }
            for item in snapshot.items {
                let state = self.snapshot_state(&repo_path(entry, &item.path), &item.kind);
                sides.entry(item.path).or_default().snapshot = Some(state);
            }
            scanned.push((entry, issues, unreadable, sides));
        }

        // Uncommitted content is half-written (a hand edit, a conflicted pull, a capture that
        // crashed after its commit), so it gets no state either. Asked once for every entry, and
        // after the scans, so an edit made meanwhile isn't taken for committed.
        let uncommitted: HashSet<String> = match scanned.is_empty() {
            true => HashSet::new(),
            false => git::uncommitted(&self.env, &self.repo)?
                .into_iter()
                .collect(),
        };
        let mut status = Status::default();
        for (entry, issues, unreadable, sides) in scanned {
            status.issues.extend(issues);
            for (path, Sides { live, snapshot }) in sides {
                if unreadable
                    .iter()
                    .any(|blocked| Path::new(path.relative()).starts_with(blocked))
                {
                    continue;
                }
                let repo_path = repo_path(entry, &path);
                if uncommitted.contains(&repo_path) {
                    let issue = Issue::UncommittedInRepo(self.repo.join(&repo_path));
                    status.issues.push(issue);
                    continue;
                }
                let state = classify(
                    live.as_ref(),
                    snapshot.as_ref(),
                    self.state.base(&repo_path),
                );
                status.files.push(FileStatus {
                    profile: entry.profile.clone(),
                    path,
                    repo_path,
                    live,
                    snapshot,
                    state,
                    changed_by: None,
                });
            }
        }
        self.name_machines(&mut status.files)?;
        status
            .files
            .sort_by(|a, b| a.path.relative().cmp(b.path.relative()));
        Ok(status)
    }

    /// Fills in `changed_by`, for every file at once.
    fn name_machines(&self, files: &mut [FileStatus]) -> Result<()> {
        let there = |state: &State| {
            matches!(
                state,
                State::ChangedThere { .. }
                    | State::DeletedThere
                    | State::MissingHere
                    | State::Conflict {
                        first_sync: false,
                        ..
                    }
            )
        };
        let mut files: Vec<_> = files.iter_mut().filter(|f| there(&f.state)).collect();
        let paths: Vec<&str> = files.iter().map(|file| file.repo_path.as_str()).collect();
        let touches = last_touches(&self.env, &self.repo, &paths, None)?;
        for (file, touch) in files.iter_mut().zip(touches) {
            file.changed_by = touch
                .and_then(|touch| touch.machine)
                .filter(|machine| machine.as_str() != &*self.config.machine);
        }
        Ok(())
    }

    /// A snapshot file's mode is the `[modes]` exception, or what git keeps: 0755 with the exec
    /// bit, 0644 without. The repo copy's own mode doesn't count.
    fn snapshot_state(&self, repo_path: &str, kind: &ItemKind) -> FileState {
        self.stored_state(repo_path, FileState::from(kind))
    }

    /// `state` as the data repo stores it: a file's mode is the `[modes]` exception or what git
    /// keeps, not the mode of the copy in the repo folder.
    pub(crate) fn stored_state(&self, repo_path: &str, state: FileState) -> FileState {
        match state {
            FileState::File { sha256, mode } => {
                let mode = self
                    .manifest
                    .modes
                    .get(repo_path)
                    .copied()
                    .unwrap_or(mode.git_implied());
                FileState::File { sha256, mode }
            }
            link => link,
        }
    }
}

#[derive(Default)]
struct Sides {
    live: Option<FileState>,
    snapshot: Option<FileState>,
}

/// The outermost link among the folders from `target` down to `path`, `path` itself left out.
/// Links above `target` are how the person laid out their home, so they're followed.
fn link_above(home: &Path, target: &HomePath, path: &HomePath) -> Option<HomePath> {
    std::iter::successors(path.parent(), HomePath::parent)
        .take_while(|folder| folder == target || target.contains(folder))
        .filter(|folder| folder.under(home).is_symlink())
        .last()
}

fn repo_path(entry: &Entry, path: &HomePath) -> String {
    format!("{}/{}", entry.profile, path.relative())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use sha2::{Digest, Sha256};
    use tempfile::TempDir;

    use super::*;
    use crate::git::tests::{git, init_repo};
    use crate::machine::{MachineName, RepoPath};
    use crate::state::StateLock;
    use crate::{Error, FixedClock};

    const MANIFEST: &str = r#"
version = 1
[profiles.base]
[profiles.work]
[[entry]]
profile = "base"
target = "~/.config/app"
[[entry]]
profile = "work"
target = "~/.gitconfig"
"#;

    pub(crate) struct Fixture {
        pub(crate) dir: TempDir,
        pub(crate) env: Env,
        pub(crate) repo: PathBuf,
    }

    impl Fixture {
        pub(crate) fn new(manifest: &str, profiles: &[&str]) -> Fixture {
            let dir = TempDir::new().unwrap();
            let home = dir.path().join("home");
            fs::create_dir_all(&home).unwrap();
            let env =
                Env::from_vars(|name| (name == "HOME").then(|| OsString::from(&home))).unwrap();
            let env = Env {
                clock: Arc::new(FixedClock(SystemTime::UNIX_EPOCH + Duration::from_secs(1))),
                ..env
            };
            let repo = dir.path().join("repo");
            init_repo(&repo);
            fs::write(repo.join("dotlens.toml"), manifest).unwrap();
            git(&repo, &["add", "dotlens.toml"]);
            git(&repo, &["commit", "-q", "-m", "manifest"]);
            MachineConfig::new(
                RepoPath::try_from(repo.to_str().unwrap().to_string()).unwrap(),
                MachineName::try_from("test-mac".to_string()).unwrap(),
                profiles
                    .iter()
                    .map(|p| ProfileName::try_from(p.to_string()).unwrap())
                    .collect(),
            )
            .save(&env)
            .unwrap();
            Fixture { dir, env, repo }
        }

        pub(crate) fn live(&self, relative: &str, contents: &str) -> &Fixture {
            write(&self.env.home.join(relative), contents);
            self
        }

        pub(crate) fn read_live(&self, relative: &str) -> Option<String> {
            fs::read_to_string(self.env.home.join(relative)).ok()
        }

        /// Writes and commits a snapshot file, as a capture on some machine would.
        pub(crate) fn snapshot(&self, repo_path: &str, contents: &str) -> &Fixture {
            self.snapshot_uncommitted(repo_path, contents);
            git(&self.repo, &["add", "-A"]);
            git(&self.repo, &["commit", "-q", "-m", "snapshot"]);
            self
        }

        /// Writes a snapshot file without committing it, like a hand edit in the repo.
        pub(crate) fn snapshot_uncommitted(&self, repo_path: &str, contents: &str) -> &Fixture {
            write(&self.repo.join(repo_path), contents);
            self
        }

        /// Records a base for `repo_path` as if this machine last synced `contents`.
        pub(crate) fn base(&self, repo_path: &str, contents: Option<&str>) -> &Fixture {
            let ctx = Context::load(self.env.clone()).unwrap();
            let mut state = ctx.state;
            state.record(
                repo_path,
                contents.map(|c| file(c, 0o644)),
                "c0ffee",
                Op::Capture,
                self.env.clock.now(),
            );
            let lock = StateLock::acquire(&self.env, &state.repo.root_commit).unwrap();
            state.save(&self.env, &lock).unwrap();
            self
        }

        pub(crate) fn status(&self) -> BTreeMap<String, State> {
            let status = Context::load(self.env.clone()).unwrap().status().unwrap();
            assert!(status.issues.is_empty(), "{:?}", status.issues);
            status
                .files
                .into_iter()
                .map(|f| (f.path.relative().to_string(), f.state))
                .collect()
        }
    }

    pub(crate) fn write(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    pub(crate) fn file(contents: &str, mode: u32) -> FileState {
        let sha256 = Sha256::digest(contents.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        FileState::File {
            sha256,
            mode: Mode::from_bits(mode),
        }
    }

    pub(crate) fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn status_reports_every_state_end_to_end() {
        let f = Fixture::new(MANIFEST, &["base"]);
        let app = |name: &str| format!(".config/app/{name}");
        let snap = |name: &str| format!("base/.config/app/{name}");
        for (name, live, snapshot, base) in [
            ("clean", Some("A"), Some("A"), Some(Some("A"))),
            ("adopt", Some("A"), Some("A"), None),
            ("heal", Some("B"), Some("B"), Some(Some("A"))),
            ("missing-here", None, Some("A"), None),
            ("untracked", Some("A"), None, None),
            ("first-conflict", Some("A"), Some("B"), None),
            ("changed-here", Some("B"), Some("A"), Some(Some("A"))),
            ("deleted-here", None, Some("A"), Some(Some("A"))),
            ("changed-there", Some("A"), Some("B"), Some(Some("A"))),
            ("deleted-there", Some("A"), None, Some(Some("A"))),
            ("conflict", Some("B"), Some("C"), Some(Some("A"))),
            ("recreated-here", Some("A"), None, Some(None)),
        ] {
            if let Some(contents) = live {
                f.live(&app(name), contents);
            }
            if let Some(contents) = snapshot {
                f.snapshot(&snap(name), contents);
            }
            if let Some(base) = base {
                f.base(&snap(name), base);
            }
        }

        let status = f.status();

        let conflict = |first_sync| State::Conflict {
            first_sync,
            mode_only: false,
            mergeable: true,
        };
        let expected = BTreeMap::from([
            (app("clean"), State::Clean { record_base: false }),
            (app("adopt"), State::Clean { record_base: true }),
            (app("heal"), State::Clean { record_base: true }),
            (app("missing-here"), State::MissingHere),
            (app("untracked"), State::Untracked),
            (app("first-conflict"), conflict(true)),
            (app("changed-here"), State::ChangedHere { mode_only: false }),
            (app("deleted-here"), State::DeletedHere),
            (
                app("changed-there"),
                State::ChangedThere { mode_only: false },
            ),
            (app("deleted-there"), State::DeletedThere),
            (app("conflict"), conflict(false)),
            (
                app("recreated-here"),
                State::ChangedHere { mode_only: false },
            ),
        ]);
        assert_eq!(status, expected);
    }

    #[test]
    fn status_carries_profile_repo_path_and_both_sides() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live(".config/app/a.toml", "A")
            .snapshot("base/.config/app/a.toml", "B");

        let status = Context::load(f.env.clone()).unwrap().status().unwrap();

        let a = &status.files[0];
        assert_eq!(a.profile.as_str(), "base");
        assert_eq!(a.repo_path, "base/.config/app/a.toml");
        assert_eq!(a.live, Some(file("A", 0o644)));
        assert_eq!(a.snapshot, Some(file("B", 0o644)));
    }

    #[test]
    fn only_this_machines_profiles_are_compared() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live(".gitconfig", "work").live(".config/app/a", "A");

        assert_eq!(f.status().keys().collect::<Vec<_>>(), [".config/app/a"]);
    }

    #[test]
    fn snapshot_modes_come_from_the_manifest_or_what_git_implies() {
        let manifest = format!("{MANIFEST}\n[modes]\n\"base/.config/app/key\" = \"0600\"\n");
        let f = Fixture::new(&manifest, &["base"]);
        for name in ["key", "plain", "script", "private"] {
            f.live(&format!(".config/app/{name}"), name)
                .snapshot(&format!("base/.config/app/{name}"), name);
        }
        let home = &f.env.home;
        chmod(&home.join(".config/app/key"), 0o600);
        chmod(&home.join(".config/app/script"), 0o755);
        chmod(&f.repo.join("base/.config/app/script"), 0o755);
        // The repo copy's own mode doesn't count, only what git implies: 0644.
        chmod(&f.repo.join("base/.config/app/plain"), 0o600);
        chmod(&home.join(".config/app/private"), 0o600);
        git(&f.repo, &["commit", "-q", "-am", "modes"]);

        let status = f.status();

        assert_eq!(
            status[".config/app/key"],
            State::Clean { record_base: true }
        );
        assert_eq!(
            status[".config/app/plain"],
            State::Clean { record_base: true }
        );
        assert_eq!(
            status[".config/app/script"],
            State::Clean { record_base: true }
        );
        assert_eq!(
            status[".config/app/private"],
            State::Conflict {
                first_sync: true,
                mode_only: true,
                mergeable: false
            }
        );
    }

    #[test]
    fn a_new_repo_history_means_no_base() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live(".config/app/a", "B")
            .snapshot("base/.config/app/a", "A")
            .base("base/.config/app/a", Some("A"));
        assert_eq!(
            f.status()[".config/app/a"],
            State::ChangedHere { mode_only: false }
        );

        // Same folder, new history: the old base belongs to another root commit. A different
        // message, or the same second would recreate the same root hash.
        fs::remove_dir_all(f.repo.join(".git")).unwrap();
        git(&f.repo, &["init", "-q", "-b", "main"]);
        git(&f.repo, &["add", "-A"]);
        git(&f.repo, &["commit", "-q", "-m", "another root"]);

        assert_eq!(
            f.status()[".config/app/a"],
            State::Conflict {
                first_sync: true,
                mode_only: false,
                mergeable: true
            }
        );
    }

    #[test]
    fn load_runs_the_profile_overlap_check() {
        let manifest = r#"
version = 1
[profiles.work]
[profiles.personal]
[[entry]]
profile = "work"
target = "~/.gitconfig"
[[entry]]
profile = "personal"
target = "~/.gitconfig"
"#;
        let f = Fixture::new(manifest, &["work", "personal"]);

        let err = Context::load(f.env.clone()).unwrap_err();

        assert!(matches!(err, Error::InvalidMachineConfig { .. }), "{err:?}");
    }

    #[test]
    fn load_reports_a_repo_without_commits() {
        let f = Fixture::new(MANIFEST, &["base"]);
        fs::remove_dir_all(f.repo.join(".git")).unwrap();
        git(&f.repo, &["init", "-q"]);

        let err = Context::load(f.env.clone()).unwrap_err();

        assert!(matches!(err, Error::RepoHasNoCommits(_)), "{err:?}");
    }

    #[test]
    fn unreadable_live_files_are_issues() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live(".config/app/ok", "A")
            .live(".config/app/locked", "A");
        chmod(&f.env.home.join(".config/app/locked"), 0o000);

        let status = Context::load(f.env.clone()).unwrap().status().unwrap();

        assert_eq!(status.files.len(), 1);
        assert_eq!(status.issues.len(), 1, "{:?}", status.issues);
        let _ = f.dir.path();
    }

    // Unreadable isn't missing: a path either side can't read gets no state, so nothing offers
    // to delete or restore it.
    #[test]
    fn a_path_either_side_cant_read_gets_no_state() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live(".config/app/a", "A")
            .snapshot("base/.config/app/a", "A")
            .base("base/.config/app/a", Some("A"));
        f.live(".config/app/sub/b", "B")
            .snapshot("base/.config/app/sub/b", "B")
            .base("base/.config/app/sub/b", Some("B"));
        f.live(".config/app/ok", "C");
        chmod(&f.repo.join("base/.config/app/a"), 0o000);
        chmod(&f.env.home.join(".config/app/sub"), 0o000);

        let status = Context::load(f.env.clone()).unwrap().status().unwrap();
        chmod(&f.repo.join("base/.config/app/a"), 0o644);
        chmod(&f.env.home.join(".config/app/sub"), 0o755);

        let paths: Vec<_> = status.files.iter().map(|f| f.path.relative()).collect();
        assert_eq!(paths, [".config/app/ok"]);
        assert_eq!(status.issues.len(), 2, "{:?}", status.issues);
    }

    // Read as deleted here, a plain capture would delete the folder on every machine; read as not
    // here yet, an apply would write into the folder the link goes to.
    #[test]
    fn a_folder_replaced_by_a_link_is_one_issue_and_its_files_get_no_state() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live("stow/themes/synced", "x")
            .live(".config/app/ok", "C");
        symlink(
            f.env.home.join("stow/themes"),
            f.env.home.join(".config/app/themes"),
        )
        .unwrap();
        f.snapshot("base/.config/app/themes/synced", "x")
            .base("base/.config/app/themes/synced", Some("x"))
            .snapshot("base/.config/app/themes/deep/new", "from laptop");

        let status = Context::load(f.env.clone()).unwrap().status().unwrap();

        let paths: Vec<_> = status.files.iter().map(|f| f.path.relative()).collect();
        assert_eq!(paths, [".config/app/ok"]);
        assert!(
            matches!(&status.issues[..], [Issue::LinkedFolder(path)] if *path == f.env.home.join(".config/app/themes")),
            "{:?}",
            status.issues
        );
    }

    #[test]
    fn a_tracked_folder_can_be_reached_through_a_link_but_not_be_one() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live(".config/app/a", "A")
            .snapshot("base/.config/app/a", "A")
            .base("base/.config/app/a", Some("A"));
        let (config, moved) = (f.env.home.join(".config"), f.env.home.join("moved"));
        fs::rename(&config, &moved).unwrap();
        symlink(&moved, &config).unwrap();
        let clean = State::Clean { record_base: false };
        assert_eq!(f.status()[".config/app/a"], clean);

        fs::remove_file(&config).unwrap();
        fs::rename(&moved, &config).unwrap();
        fs::rename(config.join("app"), &moved).unwrap();
        symlink(&moved, config.join("app")).unwrap();

        let status = Context::load(f.env.clone()).unwrap().status().unwrap();
        assert!(status.files.is_empty(), "{:?}", status.files);
        assert!(matches!(status.issues[..], [Issue::LinkedFolder(_)]));
    }

    // Uncommitted content in the data repo is half-written (a hand edit, a conflicted pull, a
    // capture that crashed after its commit): it gets no state, so nothing adopts or restores it.
    #[test]
    fn uncommitted_snapshot_paths_get_no_state() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live(".config/app/a", "A")
            .snapshot("base/.config/app/a", "A");
        f.live(".config/app/b", "B");
        f.snapshot_uncommitted("base/.config/app/a", "A edited in the repo")
            .snapshot_uncommitted("base/.config/app/b", "B");

        let status = Context::load(f.env.clone()).unwrap().status().unwrap();

        assert!(status.files.is_empty(), "{:?}", status.files);
        let issues: Vec<_> = status
            .issues
            .iter()
            .map(|issue| matches!(issue, Issue::UncommittedInRepo(_)))
            .collect();
        assert_eq!(issues, [true, true], "{:?}", status.issues);
    }

    #[test]
    fn load_keeps_existing_repo_attributes_and_adds_its_line_once() {
        let f = Fixture::new(MANIFEST, &["base"]);
        let attributes = f.repo.join(".git/info/attributes");
        write(&attributes, "*.png binary\n");

        Context::load(f.env.clone()).unwrap();
        Context::load(f.env.clone()).unwrap();

        assert_eq!(
            fs::read_to_string(&attributes).unwrap(),
            "*.png binary\n* -text -filter -eol -ident -working-tree-encoding\n"
        );
    }

    // A TUI or desktop app keeps one Context open while files and the repo change.
    #[test]
    fn refresh_picks_up_a_changed_manifest() {
        let f = Fixture::new(MANIFEST, &["base"]);
        let mut ctx = Context::load(f.env.clone()).unwrap();
        let manifest = format!("{MANIFEST}\n[modes]\n\"base/.config/app/k\" = \"0600\"\n");
        fs::write(f.repo.join("dotlens.toml"), manifest).unwrap();

        ctx.refresh().unwrap();

        assert_eq!(ctx.manifest().modes.len(), 1);
    }

    #[test]
    fn the_state_is_keyed_by_the_repos_root_commit() {
        let f = Fixture::new(MANIFEST, &["base"]);
        let root = git(&f.repo, &["rev-list", "--max-parents=0", "HEAD"])
            .trim()
            .to_string();

        let ctx = Context::load(f.env.clone()).unwrap();

        assert_eq!(
            ctx.state.repo,
            RepoId {
                root_commit: root,
                path: f.repo.clone()
            }
        );
        assert_eq!(ctx.state.machine.name, "test-mac");
    }

    // Neither side has the file, so status has no row for it and nothing else would record that.
    #[test]
    fn a_file_deleted_on_both_sides_and_made_again_on_one_is_no_conflict() {
        for again in ["here", "there"] {
            let f = Fixture::new(MANIFEST, &["base"]);
            const A: &str = "base/.config/app/a";
            f.base(A, Some("old")).live(".config/app/b", "x");
            let mut ctx = Context::load(f.env.clone()).unwrap();
            let plan = ctx
                .plan_capture(&[crate::Pick {
                    repo_path: "base/.config/app/b".into(),
                    action: crate::Action::Track,
                }])
                .unwrap();
            ctx.apply_capture(plan).unwrap();

            match again {
                "here" => f.live(".config/app/a", "again"),
                _ => f.snapshot(A, "again"),
            };

            let expected = match again {
                "here" => State::ChangedHere { mode_only: false },
                _ => State::ChangedThere { mode_only: false },
            };
            assert_eq!(f.status()[".config/app/a"], expected);
        }
    }

    const TWO: &str = "version = 1\n[profiles.base]\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.zshrc\"\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.config/app\"\n";
    const APP_A: &str = "base/.config/app/a";

    /// What a plan left out, as the error an apply gives for the same file.
    fn left_out(left_out: &[crate::LeftOut]) -> Result<()> {
        let [one] = left_out else {
            panic!("{left_out:?}")
        };
        let crate::LeftOutReason::Mode { why } = one.reason else {
            panic!("{one:?}")
        };
        Err(Error::UncommittedMode {
            paths: vec!["left out of the plan".into()],
            why,
        })
    }

    /// Runs `command` on `a` (or tracks another file), with `between` called between its plan
    /// and its apply.
    fn run_on_a(f: &Fixture, command: &str, between: &dyn Fn()) -> Result<()> {
        use crate::{Action, MergeTool, Pick};
        let mut ctx = Context::load(f.env.clone())?;
        let pick = |action| {
            [Pick {
                repo_path: APP_A.into(),
                action,
            }]
        };
        match command {
            "capture" | "capture a new file" | "capture a deletion" | "keep live" => {
                let action = match command {
                    "capture" => Action::Capture,
                    "capture a new file" => Action::Track,
                    // Deleted here, and its mode changed in the data repo: a conflict to settle.
                    "capture a deletion" => {
                        let status = ctx.status()?;
                        let a = status.files.iter().find(|file| file.repo_path == APP_A);
                        match a.unwrap().state {
                            State::DeletedHere => Action::CaptureDeletion,
                            _ => Action::KeepLive,
                        }
                    }
                    _ => Action::KeepLive,
                };
                let plan = ctx.plan_capture(&pick(action))?;
                if plan.items().is_empty() {
                    return left_out(plan.left_out());
                }
                between();
                ctx.apply_capture(plan).map(|_| ())
            }
            "apply" | "take snapshot" | "delete here" => {
                let action = match command {
                    "apply" => Action::Restore,
                    "take snapshot" => Action::TakeSnapshot,
                    _ => Action::DeleteHere,
                };
                let plan = ctx.plan_restore(&pick(action))?;
                if plan.items().is_empty() {
                    return left_out(plan.left_out());
                }
                between();
                ctx.apply_restore(plan).map(|_| ())
            }
            "merge" => {
                let merged = ctx.merge(APP_A, &MergeTool::Command("exit 1".into()))?;
                let plan = ctx.plan_merge(&[merged.unwrap()])?;
                between();
                ctx.apply_merge(plan).map(|_| ())
            }
            _ => {
                let path = HomePath::try_from("~/.vimrc".to_string()).unwrap();
                let plan = ctx.plan_track(&path, &ctx.profile_for(&path))?;
                between();
                ctx.apply_track(plan).map(|_| ())
            }
        }
    }

    /// `.zshrc` in sync, and `a` ready for `command`.
    fn ready_for(command: &str) -> Fixture {
        let f = Fixture::new(TWO, &["base"]);
        f.live(".zshrc", "x\n").live(".vimrc", "v\n");
        f.snapshot("base/.zshrc", "x\n")
            .base("base/.zshrc", Some("x\n"));
        let old = "one\ntwo\nthree\n";
        if command == "capture a new file" {
            f.live(".config/app/a", old);
            return f;
        }
        f.live(".config/app/a", old)
            .snapshot(APP_A, old)
            .base(APP_A, Some(old));
        // The base's commit, which a merge reads.
        let mut ctx = Context::load(f.env.clone()).unwrap();
        let txn = ctx.begin(None).unwrap();
        ctx.finish(txn).unwrap();
        match command {
            "capture a deletion" => {
                fs::remove_file(f.env.home.join(".config/app/a")).unwrap();
                return f;
            }
            "delete here" => {
                git(&f.repo, &["rm", "-q", APP_A]);
                git(&f.repo, &["commit", "-qm", "gone"]);
                return f;
            }
            _ => {}
        }
        if command != "apply" {
            f.live(".config/app/a", "ONE\ntwo\nthree\n");
        }
        if command != "capture" {
            f.snapshot(APP_A, "one\ntwo\nTHREE\n");
        }
        f
    }

    const COMMANDS: [&str; 4] = ["capture", "apply", "merge", "track"];

    #[test]
    fn no_command_records_a_match_with_a_mode_that_isnt_committed() {
        let zshrc_after = |command: &'static str, discarded_before_apply: bool| {
            let f = ready_for(command);
            chmod(&f.env.home.join(".zshrc"), 0o600);
            let modes = format!("{TWO}[modes]\n\"base/.zshrc\" = \"0600\"\n");
            f.snapshot_uncommitted("dotlens.toml", &modes);
            let discard = || {
                git(&f.repo, &["checkout", "-q", "dotlens.toml"]);
            };
            let ran = run_on_a(&f, command, &|| {
                if discarded_before_apply {
                    discard();
                }
            });
            match command {
                "track" => assert!(matches!(ran, Err(Error::RepoDirty(_))), "{ran:?}"),
                _ => ran.unwrap(),
            }
            discard();
            (command, f.status()[".zshrc"])
        };
        let here = State::ChangedHere { mode_only: true };

        let after = COMMANDS.map(|command| zshrc_after(command, false));
        assert_eq!(after, COMMANDS.map(|command| (command, here)));

        // A track refuses this one, or commits the mode it was planned with.
        let others = ["capture", "apply", "merge"];
        let after = others.map(|command| zshrc_after(command, true));
        assert_eq!(after, others.map(|command| (command, here)));
    }

    /// The commands that capture or write `a` themselves.
    const OWN: [&str; 8] = [
        "capture",
        "capture a new file",
        "capture a deletion",
        "keep live",
        "apply",
        "take snapshot",
        "delete here",
        "merge",
    ];

    /// `a`'s mode in `dotlens.toml`, or no line for it, saved but not committed.
    fn set_mode(f: &Fixture, mode: Option<u32>) {
        let line = mode.map(|mode| format!("[modes]\n\"{APP_A}\" = \"{mode:04o}\"\n"));
        let manifest = format!("{TWO}{}", line.unwrap_or_default());
        f.snapshot_uncommitted("dotlens.toml", &manifest);
    }

    /// `a` last synced with `mode`.
    fn base_mode(f: &Fixture, mode: u32) {
        let mut ctx = Context::load(f.env.clone()).unwrap();
        let mut txn = ctx.begin(None).unwrap();
        if let Some(record) = txn.state.entries.get_mut(APP_A)
            && let Some(FileState::File { mode: synced, .. }) = &mut record.state
        {
            *synced = Mode::from_bits(mode);
        }
        ctx.finish(txn).unwrap();
    }

    /// `a` here with its mode, the data repo's HEAD, and what's recorded for `a`.
    fn a_as_it_is(f: &Fixture) -> (Option<FileState>, String, Option<crate::Record>) {
        let ctx = Context::load(f.env.clone()).unwrap();
        (
            read_live(&f.env.home.join(".config/app/a"))
                .unwrap()
                .state(),
            ctx.head().unwrap(),
            ctx.state.entries.get(APP_A).cloned(),
        )
    }

    fn edited(ran: &Result<()>) -> bool {
        let why = UncommittedMode::Edited;
        matches!(ran, Err(Error::UncommittedMode { why: said, .. }) if *said == why)
    }

    /// A mode added, changed and removed by hand: what's committed, and the edit.
    const HAND_EDITS: [(Option<u32>, Option<u32>); 3] = [
        (None, Some(0o600)),
        (Some(0o600), Some(0o640)),
        (Some(0o600), None),
    ];

    #[test]
    fn no_command_touches_a_file_whose_own_mode_isnt_committed() {
        for (committed, by_hand) in HAND_EDITS {
            for command in OWN {
                let f = ready_for(command);
                if let Some(mode) = committed {
                    set_mode(&f, committed);
                    git(&f.repo, &["commit", "-qam", "mode"]);
                    base_mode(&f, mode);
                    let here = f.env.home.join(".config/app/a");
                    if here.exists() {
                        chmod(&here, mode);
                    }
                }
                // Capture isn't offered while the two modes differ: changed on both sides.
                if command == "capture" {
                    let mode = by_hand.unwrap_or(0o644);
                    chmod(&f.env.home.join(".config/app/a"), mode);
                }
                let before = a_as_it_is(&f);
                let what = format!("{command}, {committed:?} to {by_hand:?}");

                // Before the plan, which leaves it out.
                set_mode(&f, by_hand);
                let ran = run_on_a(&f, command, &|| panic!("planned: {what}"));
                assert!(edited(&ran), "{what}: {ran:?}");
                assert_eq!(a_as_it_is(&f), before, "{what}");

                // Between the plan and the apply.
                git(&f.repo, &["checkout", "-q", "dotlens.toml"]);
                let ran = run_on_a(&f, command, &|| set_mode(&f, by_hand));
                assert!(edited(&ran), "{what}, after the plan: {ran:?}");
                assert_eq!(a_as_it_is(&f), before, "{what}, after the plan");
                assert!(
                    Context::load(f.env.clone())
                        .unwrap()
                        .backups()
                        .unwrap()
                        .is_empty()
                );

                // Discarded, nothing is in the way.
                git(&f.repo, &["checkout", "-q", "dotlens.toml"]);
                run_on_a(&f, command, &|| ()).unwrap();
            }
        }
    }

    // An open view read the edit, which was discarded before it planned.
    #[test]
    fn a_mode_read_before_it_was_discarded_doesnt_count_either() {
        let f = ready_for("take snapshot");
        set_mode(&f, Some(0o600));
        let ctx = Context::load(f.env.clone()).unwrap();
        git(&f.repo, &["checkout", "-q", "dotlens.toml"]);

        let plan = ctx
            .plan_restore(&[crate::Pick {
                repo_path: APP_A.into(),
                action: crate::Action::TakeSnapshot,
            }])
            .unwrap();

        assert_eq!(plan.items(), []);
        assert!(edited(&left_out(plan.left_out())));
    }

    #[test]
    fn a_file_carries_on_beside_any_other_edit_to_the_manifest() {
        for command in OWN {
            let f = ready_for(command);
            let edit = "# mine\n[limits]\nmax_file_kib = 9\n[modes]\n\"base/.zshrc\" = \"0600\"\n";
            f.snapshot_uncommitted("dotlens.toml", &format!("{TWO}{edit}"));

            run_on_a(&f, command, &|| ()).unwrap();

            let ctx = Context::load(f.env.clone()).unwrap();
            let live = read_live(&f.env.home.join(".config/app/a")).unwrap();
            let recorded = ctx.state.entries[APP_A].state.clone();
            assert_eq!(recorded, live.state(), "{command}");
        }
    }

    #[test]
    fn no_command_touches_a_file_while_the_committed_manifest_cant_be_read() {
        for command in OWN {
            let f = ready_for(command);
            let broken = format!("{TWO}[modes]\n\"{APP_A}\" = \"rw\"\n");
            f.snapshot_uncommitted("dotlens.toml", &broken);
            git(&f.repo, &["commit", "-qam", "broken"]);
            set_mode(&f, Some(0o600));
            if command == "capture" {
                chmod(&f.env.home.join(".config/app/a"), 0o600);
            }
            let before = a_as_it_is(&f);

            let ran = run_on_a(&f, command, &|| ());

            let why = UncommittedMode::Unreadable;
            assert!(
                matches!(&ran, Err(Error::UncommittedMode { why: said, .. }) if *said == why),
                "{command}: {ran:?}"
            );
            assert_eq!(a_as_it_is(&f), before, "{command}");
        }
    }

    // Planned with a hand edit, a track or an untrack would commit it after it was discarded.
    #[test]
    fn a_change_to_the_manifest_isnt_planned_on_top_of_a_hand_edit() {
        let f = ready_for("capture");
        set_mode(&f, Some(0o600));
        let ctx = Context::load(f.env.clone()).unwrap();
        let home = |path: &str| HomePath::try_from(path.to_string()).unwrap();
        let (vimrc, zshrc) = (home("~/.vimrc"), home("~/.zshrc"));
        let track = crate::Track::new(vimrc.clone(), ctx.profile_for(&vimrc));

        for planned in [
            ctx.plan_track(&vimrc, &ctx.profile_for(&vimrc)).map(|_| ()),
            ctx.plan_untrack(&zshrc).map(|_| ()),
            ctx.plan_choices(&[track], &[], &[], &[]).map(|_| ()),
            ctx.plan_choices(&[], &[], &[], &[zshrc]).map(|_| ()),
            ctx.plan_capture_and_ignore(&[], &[home("~/.config/app/a")])
                .map(|_| ()),
        ] {
            assert!(
                matches!(&planned, Err(Error::RepoDirty(paths)) if paths == &["dotlens.toml"]),
                "{planned:?}"
            );
        }
    }

    #[test]
    fn no_command_records_a_match_with_a_file_git_doesnt_have() {
        let after = COMMANDS.map(|command| {
            let f = ready_for(command);
            f.snapshot(".gitignore", "ignored\n");
            let copy = "base/.config/app/ignored";
            f.live(".config/app/ignored", "x\n")
                .snapshot_uncommitted(copy, "x\n");

            run_on_a(&f, command, &|| ()).unwrap();

            fs::remove_file(f.repo.join(copy)).unwrap();
            (command, f.status()[".config/app/ignored"])
        });
        assert_eq!(after, COMMANDS.map(|command| (command, State::Untracked)));
    }

    #[test]
    fn every_command_records_the_matches_it_comes_across() {
        let after = COMMANDS.map(|command| {
            let f = ready_for(command);
            f.live(".config/app/same", "x\n")
                .snapshot("base/.config/app/same", "x\n");

            run_on_a(&f, command, &|| ()).unwrap();

            f.live(".config/app/same", "newer\n");
            (command, f.status()[".config/app/same"])
        });
        let here = State::ChangedHere { mode_only: false };
        assert_eq!(after, COMMANDS.map(|command| (command, here)));
    }

    /// `.zshrc` with its contents edited here, and the same new mode here and in the last commit.
    /// Its record is from before both.
    fn mode_agreed(command: &str) -> Fixture {
        let f = ready_for(command);
        let modes = format!("{TWO}[modes]\n\"base/.zshrc\" = \"0600\"\n");
        f.snapshot("dotlens.toml", &modes).live(".zshrc", "mine\n");
        chmod(&f.env.home.join(".zshrc"), 0o600);
        f
    }

    fn zshrc_record(f: &Fixture) -> Option<crate::Record> {
        let ctx = Context::load(f.env.clone()).unwrap();
        ctx.state.entries.get("base/.zshrc").cloned()
    }

    #[test]
    fn every_command_that_writes_records_a_mode_both_sides_have() {
        let home = |path: &str| HomePath::try_from(path.to_string()).unwrap();
        for command in OWN
            .into_iter()
            .chain(["track", "ignore", "untrack", "undo"])
        {
            let f = mode_agreed(if OWN.contains(&command) {
                command
            } else {
                "track"
            });
            let before = zshrc_record(&f).unwrap();
            let mut ctx = Context::load(f.env.clone()).unwrap();
            match command {
                "ignore" => ctx.ignore(&home("~/.config/app/a")).map(|_| ()).unwrap(),
                "untrack" => {
                    let plan = ctx.plan_untrack(&home("~/.config/app")).unwrap();
                    ctx.apply_untrack(plan).map(|_| ()).unwrap()
                }
                "undo" => {
                    run_on_a(&f, "take snapshot", &|| ()).unwrap();
                    // As it was before the apply, which put it right.
                    let mut txn = ctx.begin(None).unwrap();
                    txn.state
                        .entries
                        .insert("base/.zshrc".into(), before.clone());
                    ctx.finish(txn).unwrap();
                    let id = ctx.backups().unwrap()[0].id.clone();
                    ctx.undo_restore(&id).map(|_| ()).unwrap()
                }
                _ => run_on_a(&f, command, &|| ()).unwrap(),
            }

            let after = zshrc_record(&f).unwrap();
            assert_eq!(after.state, Some(file("x\n", 0o600)), "{command}");
            let base = git(&f.repo, &["show", &format!("{}:base/.zshrc", after.commit)]);
            assert_eq!(base, "x\n", "{command}: what a merge starts from");
            let changed = State::ChangedHere { mode_only: false };
            assert_eq!(f.status()[".zshrc"], changed, "{command}");
        }
    }

    #[test]
    fn a_mode_both_sides_have_leaves_contents_changed_on_both_a_conflict() {
        let f = mode_agreed("capture");
        f.snapshot("base/.zshrc", "theirs\n");

        run_on_a(&f, "capture", &|| ()).unwrap();

        assert_eq!(zshrc_record(&f).unwrap().state, Some(file("x\n", 0o600)));
        let conflict = State::Conflict {
            first_sync: false,
            mode_only: false,
            mergeable: true,
        };
        assert_eq!(f.status()[".zshrc"], conflict);
        // Loosened there since: still both.
        f.snapshot("dotlens.toml", TWO);
        assert_eq!(f.status()[".zshrc"], conflict);
    }

    #[test]
    fn only_a_file_synced_before_and_on_both_sides_gets_the_mode_both_have() {
        // Never synced: its first sync stays a choice.
        let f = mode_agreed("capture");
        let mut ctx = Context::load(f.env.clone()).unwrap();
        let mut txn = ctx.begin(None).unwrap();
        txn.state.entries.remove("base/.zshrc");
        ctx.finish(txn).unwrap();
        run_on_a(&f, "capture", &|| ()).unwrap();
        assert_eq!(zshrc_record(&f), None);

        // Deleted on one side, or on both and made again on one.
        for (gone, state) in [("here", State::DeletedHere), ("there", State::DeletedThere)] {
            let f = ready_for("capture");
            match gone {
                "here" => fs::remove_file(f.env.home.join(".zshrc")).unwrap(),
                _ => {
                    git(&f.repo, &["rm", "-q", "base/.zshrc"]);
                    git(&f.repo, &["commit", "-qm", "gone"]);
                }
            }
            let before = zshrc_record(&f);
            run_on_a(&f, "capture", &|| ()).unwrap();
            assert_eq!(zshrc_record(&f), before, "{gone}");
            assert_eq!(f.status()[".zshrc"], state, "{gone}");
        }

        // A mode in the manifest that isn't committed.
        let f = ready_for("capture");
        f.live(".zshrc", "mine\n");
        chmod(&f.env.home.join(".zshrc"), 0o600);
        let modes = format!("{TWO}[modes]\n\"base/.zshrc\" = \"0600\"\n");
        f.snapshot_uncommitted("dotlens.toml", &modes);
        let before = zshrc_record(&f);
        run_on_a(&f, "capture", &|| ()).unwrap();
        assert_eq!(zshrc_record(&f), before);
    }

    // A folder that can't be read, or a deletion in the repo nobody committed, says nothing.
    #[test]
    fn a_base_stays_while_its_file_may_still_be_there() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live(".config/app/sub/a", "A")
            .snapshot("base/.config/app/b", "B")
            .base("base/.config/app/sub/a", Some("A"))
            .base("base/.config/app/b", Some("B"));
        fs::remove_file(f.repo.join("base/.config/app/b")).unwrap();
        let sub = f.env.home.join(".config/app/sub");

        chmod(&sub, 0o000);
        let mut ctx = Context::load(f.env.clone()).unwrap();
        let txn = ctx.begin(None).unwrap();
        ctx.finish(txn).unwrap();
        chmod(&sub, 0o755);

        for path in ["base/.config/app/sub/a", "base/.config/app/b"] {
            assert!(matches!(ctx.state.base(path), Base::Present(_)), "{path}");
        }
    }

    // It reads the whole repo's files, so once per entry adds up.
    #[test]
    fn status_asks_git_what_isnt_committed_once_for_any_number_of_entries() {
        let calls = |count: usize| {
            let entries: String = (0..count)
                .map(|k| format!("[[entry]]\nprofile = \"base\"\ntarget = \"~/.rc{k}\"\n"))
                .collect();
            let f = Fixture::new(
                &format!("version = 1\n[profiles.base]\n{entries}"),
                &["base"],
            );
            for k in 0..count {
                f.snapshot_uncommitted(&format!("base/.rc{k}"), "x");
            }
            let log = f.dir.path().join("calls.txt");
            let env = Env {
                git: crate::git::tests::logging_git(f.dir.path(), &log),
                ..f.env.clone()
            };
            let ctx = Context::load(env).unwrap();
            fs::write(&log, "").unwrap();
            assert_eq!(ctx.status().unwrap().issues.len(), count);
            fs::read_to_string(log).unwrap().lines().count()
        };

        assert_eq!(calls(2), calls(20));
    }

    /// Adds a one-file repo to the data repo as a submodule at `path`, and commits it.
    fn add_submodule(f: &Fixture, path: &str) {
        let source = f.dir.path().join("source");
        init_repo(&source);
        write(&source.join("file"), "s");
        git(&source, &["add", "-A"]);
        git(&source, &["commit", "-q", "-m", "file"]);
        let from = source.to_str().unwrap();
        let allow = "protocol.file.allow=always";
        git(
            &f.repo,
            &["-c", allow, "submodule", "--quiet", "add", from, path],
        );
        git(&f.repo, &["commit", "-q", "-m", "submodule"]);
    }

    // Git is asked about the whole repo, and stops at a submodule it can't open.
    #[test]
    fn a_broken_submodule_outside_every_entry_doesnt_stop_status() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live(".config/app/a", "A")
            .snapshot("base/.config/app/a", "A")
            .snapshot("base/.config/app/b", "B");
        add_submodule(&f, "elsewhere");
        f.snapshot_uncommitted("base/.config/app/b", "edited");
        write(&f.repo.join("elsewhere/.git"), "gitdir: /nowhere\n");

        let status = Context::load(f.env.clone()).unwrap().status().unwrap();

        assert_eq!(status.files.len(), 1);
        assert!(matches!(status.issues[..], [Issue::UncommittedInRepo(_)]));
    }

    // HEAD has something at that path, but not this file.
    #[test]
    fn a_file_in_place_of_a_submodule_is_uncommitted() {
        let f = Fixture::new(MANIFEST, &["base"]);
        const SUB: &str = "base/.config/app/sub";
        add_submodule(&f, SUB);
        fs::remove_dir_all(f.repo.join(SUB)).unwrap();
        f.snapshot_uncommitted(SUB, "x")
            .live(".config/app/sub", "x");

        let status = Context::load(f.env.clone()).unwrap().status().unwrap();

        assert_eq!(status.files, []);
        assert!(matches!(status.issues[..], [Issue::UncommittedInRepo(_)]));
    }

    // Read together now, each still belongs to its own entry and profile.
    #[test]
    fn uncommitted_paths_are_found_in_every_entry_and_profile() {
        const ODD: &str = "[a] *?";
        let manifest = format!(
            "version = 1\n[profiles.base]\n[profiles.work]\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.config/app\"\n[[entry]]\nprofile = \"work\"\ntarget = \"~/{ODD}\"\n[[entry]]\nprofile = \"work\"\ntarget = \"~/.é\"\n"
        );
        let f = Fixture::new(&manifest, &["base", "work"]);
        let paths = [
            "base/.config/app/sub/x".to_string(),
            format!("work/{ODD}"),
            "work/.é".to_string(),
        ];
        for path in &paths {
            f.snapshot(path, "x");
        }
        f.snapshot("base/.config/app/kept", "x");
        // The same names in the other profile, which say nothing about these.
        f.snapshot_uncommitted("work/.config/app/kept", "x");
        for path in &paths {
            f.snapshot_uncommitted(path, "edited");
        }

        let status = Context::load(f.env.clone()).unwrap().status().unwrap();

        let issues: Vec<&Path> = status.issues.iter().map(Issue::path).collect();
        assert_eq!(issues, paths.each_ref().map(|path| f.repo.join(path)));
        let compared: Vec<&str> = status.files.iter().map(|f| f.repo_path.as_str()).collect();
        assert_eq!(compared, ["base/.config/app/kept"]);
    }

    // A refresh runs this on every change; a process per file made it take seconds.
    #[test]
    fn naming_machines_takes_the_same_git_calls_for_any_number_of_files() {
        let calls = |count: usize| {
            let f = Fixture::new(MANIFEST, &["base"]);
            for k in 0..count {
                let repo_path = format!("base/.config/app/named-{k}");
                f.snapshot_uncommitted(&repo_path, "new");
            }
            git(&f.repo, &["add", "-A"]);
            git(&f.repo, &["commit", "-qm", "Capture\n\nMachine: laptop"]);
            let log = f.dir.path().join("calls.txt");
            let env = Env {
                git: crate::git::tests::logging_git(f.dir.path(), &log),
                ..f.env.clone()
            };
            let status = Context::load(env).unwrap().status().unwrap();
            assert_eq!(status.files.len(), count);
            let laptop = |file: &FileStatus| file.changed_by.as_deref() == Some("laptop");
            assert!(status.files.iter().all(laptop));
            fs::read_to_string(log).unwrap().lines().count()
        };

        assert_eq!(calls(2), calls(20));
    }
}
