//! Profiles: adding and removing them in the data repo, and switching this machine from one to
//! another.

use std::collections::BTreeSet;
use std::path::Path;

use crate::commit::Change;
use crate::compare::State;
use crate::content::{Content, clear_empty_folder, read_live};
use crate::context::{Basis, Context, FileStatus, Status, taken_by};
use crate::error::names;
use crate::machine::MachineConfig;
use crate::manifest::{
    AllowedSecret, Entry, MANIFEST_FILE, Manifest, edited, edited_text, push_allowed, push_entry,
    push_profile, remove_allowed, remove_entry, remove_profile, with_modes,
};
use crate::paths::{HomePath, Mode, ProfileName};
use crate::state::{Op, StateLock, SyncState};
use crate::track::has_files;
use crate::view::{NotTaken, RemoveProfileView, UseProfileView, default_restore};
use crate::{Error, Problem, Result, git};

/// What switching to a profile changes, for the frontend to show before applying. Read-only
/// outside the engine.
#[derive(Debug, Clone, PartialEq)]
pub struct UseProfilePlan {
    basis: Basis,
    manifest: Manifest,
    /// Every file of the profiles used until now; apply refuses if one changed.
    files: Vec<FileStatus>,
    view: UseProfileView,
}

impl UseProfilePlan {
    pub fn view(&self) -> &UseProfileView {
        &self.view
    }
}

/// What removing a profile will do. Read-only outside the engine.
#[derive(Debug, Clone)]
pub struct RemoveProfilePlan {
    basis: Basis,
    /// `dotlens.toml` without the profile.
    text: String,
    removed: BTreeSet<String>,
    view: RemoveProfileView,
}

impl RemoveProfilePlan {
    pub fn view(&self) -> &RemoveProfileView {
        &self.view
    }
}

impl Context {
    /// Refuses a name another profile has, or one that differs from it only in case.
    pub fn check_new_profile(&self, name: &ProfileName) -> Result<()> {
        let mut names = self.manifest.profiles.keys();
        match names.find(|p| p.as_str().eq_ignore_ascii_case(name.as_str())) {
            None => Ok(()),
            Some(existing) if existing == name => Err(Error::ProfileExists(name.clone())),
            Some(existing) => Err(Error::ProfileNameTooClose {
                name: name.clone(),
                existing: existing.clone(),
            }),
        }
    }

    /// Commits a new profile and returns the commit. This machine doesn't use it yet. With
    /// `copy`, it starts with everything committed for the profile this machine uses (or each,
    /// with an older config that lists several): entries, files, `[modes]` and allowed secrets.
    pub fn add_profile(&mut self, name: &ProfileName, copy: bool) -> Result<String> {
        self.refresh()?;
        self.check_new_profile(name)?;
        let basis = self.basis()?;
        let mut text = edited(&self.repo, |doc| push_profile(doc, name))?;
        let mut subject = format!("Add profile {name}");
        let mut files = Vec::new();
        if copy {
            let folder = format!("{name}/");
            if has_files(&self.repo.join(&folder)) || !self.committed_under(&folder)?.is_empty() {
                return Err(Error::ProfileFolderTaken(name.clone()));
            }
            for from in &self.config.profiles {
                text = self.with_copy(&text, from, name)?;
                for target in self.manifest.targets(from) {
                    let committed =
                        self.read_committed(&format!("{from}/{}", target.relative()))?;
                    let renamed = committed
                        .into_iter()
                        .filter_map(|(path, content)| Some((renamed(&path, from, name)?, content)));
                    files.extend(renamed);
                }
            }
            subject += &format!(", a copy of {}", names(&self.config.profiles));
        }
        self.commit_profile(basis, name, &subject, &text, &files)
    }

    /// `text`, the manifest as `self.manifest` stands, with all it says about `from` again for
    /// `to`.
    fn with_copy(&self, text: &str, from: &ProfileName, to: &ProfileName) -> Result<String> {
        let path = Manifest::path(&self.repo);
        let modes = self.manifest.modes.iter();
        let modes: Vec<(String, Option<Mode>)> = modes
            .filter_map(|(file, mode)| Some((renamed(file, from, to)?, Some(*mode))))
            .collect();
        let modes: Vec<_> = modes.iter().map(|(file, m)| (file.as_str(), *m)).collect();
        let text = edited_text(&path, text, |doc| {
            for entry in self.manifest.entries.iter().filter(|e| e.profile == *from) {
                // With nothing captured from it yet, home says it's a folder, or its lists do.
                let is_dir = self.repo.join(entry.snapshot_path()).is_dir()
                    || entry.target.under(&self.env.home).is_dir()
                    || !(entry.include.is_empty() && entry.ignore.is_empty());
                let entry = Entry {
                    profile: to.clone(),
                    ..entry.clone()
                };
                push_entry(doc, &entry, is_dir)?;
            }
            for allowed in &self.manifest.secrets.allow {
                if let Some(file) = renamed(&allowed.file, from, to) {
                    let allowed = AllowedSecret {
                        file,
                        ..allowed.clone()
                    };
                    push_allowed(doc, &allowed)?;
                }
            }
            Ok(())
        })?;
        with_modes(&path, &text, &modes)
    }

    /// What removing the profile takes out of the data repo. Reads only. Refuses the one this
    /// machine uses.
    pub fn plan_remove_profile(&self, name: &ProfileName) -> Result<RemoveProfilePlan> {
        self.manifest.check_has(name)?;
        if self.config.profiles.contains(name) {
            return Err(Error::ProfileInUse(name.clone()));
        }
        let folder = format!("{name}/");
        let mut dirty = git::uncommitted(&self.env, &self.repo)?;
        dirty.retain(|path| path == MANIFEST_FILE || path.starts_with(&folder));
        if !dirty.is_empty() {
            return Err(Error::RepoDirty(dirty));
        }
        let basis = self.basis()?;

        let targets = self.manifest.targets(name);
        let takes = taken_by(&self.manifest, name, &self.env.home);
        let mut removed = BTreeSet::new();
        for target in &targets {
            let root = format!("{name}/{}", target.relative());
            let depth = root.split('/').count();
            for file in self.committed_under(&root)? {
                // Git may spell an accent in the target its own way.
                let inside = file.split('/').skip(depth);
                let path: Vec<&str> = std::iter::once(target.relative()).chain(inside).collect();
                if takes(&path.join("/")) {
                    removed.insert(file);
                }
            }
        }
        let mut left = self.committed_under(&folder)?;
        left.retain(|file| !removed.contains(file));

        let text = edited(&self.repo, |doc| {
            for target in &targets {
                remove_entry(doc, name, target)?;
            }
            let allowed = &self.manifest.secrets.allow;
            if allowed.iter().any(|a| a.file.starts_with(&folder)) {
                remove_allowed(doc, &folder)?;
            }
            remove_profile(doc, name)
        })?;
        let modes = self.manifest.modes.keys().map(String::as_str);
        let modes: Vec<_> = modes
            .filter(|file| file.starts_with(&folder))
            .map(|file| (file, None))
            .collect();
        Ok(RemoveProfilePlan {
            basis,
            text: with_modes(&Manifest::path(&self.repo), &text, &modes)?,
            view: RemoveProfileView {
                profile: name.clone(),
                targets,
                files: removed.len(),
                left,
            },
            removed,
        })
    }

    /// Commits the plan and drops this machine's records of the profile's files; nothing in home
    /// changes. Other machines that use the profile have to switch themselves.
    pub fn apply_remove_profile(&mut self, plan: RemoveProfilePlan) -> Result<String> {
        let name = &plan.view.profile;
        let gone = |file: String| (file, Content::Absent);
        let files: Vec<_> = plan.removed.into_iter().map(gone).collect();
        let subject = format!("Remove profile {name}");
        let commit = self.commit_profile(plan.basis, name, &subject, &plan.text, &files)?;
        // Only the folders its files were in are left; one with a file in it stays.
        let _ = clear_empty_folder(&self.repo.join(name.as_str()));
        Ok(commit)
    }

    /// Commits `dotlens.toml` as `text`, with `files`, all of them `name`'s. No record of the
    /// profile's files counts any more: it's new, or gone.
    fn commit_profile(
        &mut self,
        basis: Basis,
        name: &ProfileName,
        subject: &str,
        text: &str,
        files: &[(String, Content)],
    ) -> Result<String> {
        let mut txn = self.begin(Some(basis))?;
        let mut changes = vec![(MANIFEST_FILE, Change::Manifest(text))];
        changes.extend(
            files
                .iter()
                .map(|(path, content)| (path.as_str(), Change::Snapshot(content))),
        );
        let paths: Vec<&str> = changes.iter().map(|(path, _)| *path).collect();
        self.check_repo_ready(&paths)?;
        let message = format!("{subject}\n\nMachine: {}\n", &*self.config.machine);
        let commit = self.commit_changes(&txn, &changes, &message, &|_| Ok(()))?;
        let folder = format!("{name}/");
        txn.state
            .entries
            .retain(|path, _| !path.starts_with(&folder));
        self.finish(txn)?;
        Ok(commit)
    }

    /// What switching this machine to the profile changes, whatever it uses now. Reads only, and
    /// works on [`Context::load_unchecked`]: it's how a config that names a missing profile, or
    /// two that overlap, is repaired.
    pub fn plan_use_profile(&self, name: &ProfileName) -> Result<UseProfilePlan> {
        self.manifest.check_has(name)?;
        let from = &self.config.profiles;
        if from.as_slice() == std::slice::from_ref(name) {
            return Err(Error::ProfileAlreadyUsed(name.clone()));
        }
        let (files, unchecked) = self.files_in_use();
        let (after, to_apply_unknown) = match self.status_after_switch(name) {
            Ok(status) => (status.files, None),
            Err(err) => (Vec::new(), Some(err.to_string())),
        };
        let paths = |wanted: &dyn Fn(&FileStatus) -> bool| {
            let files = after.iter().filter(|file| wanted(file));
            files.map(|file| file.path.clone()).collect()
        };
        let had = files.iter().filter(|file| file.snapshot.is_some());
        let had: BTreeSet<&str> = had.map(|file| file.path.relative()).collect();
        let left = |file: &FileStatus| {
            file.state == State::Untracked && had.contains(file.path.relative())
        };
        let mut uncaptured = Vec::new();
        for file in files.iter().filter(|file| file.profile != *name) {
            let at_stake = match file.state {
                State::ChangedHere { .. } | State::DeletedHere | State::Conflict { .. } => true,
                // A new file may be the new profile's own, from the last time it was used.
                State::Untracked => {
                    let path = format!("{name}/{}", file.path.relative());
                    let theirs = self.read_snapshot(&path)?.state();
                    theirs.map(|state| self.stored_state(&path, state)) != file.live
                }
                _ => false,
            };
            if at_stake {
                uncaptured.push(file.clone());
            }
        }
        let stops: BTreeSet<&ProfileName> = from.iter().filter(|used| *used != name).collect();
        Ok(UseProfilePlan {
            basis: self.basis()?,
            manifest: self.manifest.clone(),
            view: UseProfileView {
                profile: name.clone(),
                stops: stops.into_iter().cloned().collect(),
                no_longer_synced: self.no_longer_synced(name, &files),
                uncaptured,
                unchecked,
                left_behind: paths(&left),
                to_choose: paths(&|file| matches!(file.state, State::Conflict { .. })),
                to_apply: after
                    .iter()
                    .filter(|file| default_restore(file).is_some())
                    .cloned()
                    .collect(),
                to_apply_unknown,
            },
            files,
        })
    }

    /// Every file of the profiles in the config, and why some, or all, couldn't be checked.
    fn files_in_use(&self) -> (Vec<FileStatus>, Vec<String>) {
        let mut problems = self.config.profile_problems(&self.manifest);
        problems.retain(|problem| !matches!(problem, Problem::ProfileListedTwice(_)));
        let mut unchecked: Vec<String> = problems.iter().map(ToString::to_string).collect();
        let status = match self.profiles_overlap() {
            // With two versions of one file, neither says what's changed here.
            true => Ok(Status::default()),
            false => self.status(),
        };
        match status {
            Ok(status) => {
                unchecked.extend(status.issues.iter().map(ToString::to_string));
                (status.files, unchecked)
            }
            Err(err) => {
                unchecked.push(err.to_string());
                (Vec::new(), unchecked)
            }
        }
    }

    /// What status will say once this machine uses `name`: the switch, on a copy of what's loaded,
    /// with nothing saved.
    fn status_after_switch(&self, name: &ProfileName) -> Result<Status> {
        let mut after = self.with_home(&self.env.home);
        after.records_before_switch(None, name)?;
        after.config.profiles = vec![name.clone()];
        // The switch goes on without these records too.
        let _ = after.records_after_switch(None, name, &self.config.profiles);
        after.status()
    }

    /// Whether two of the profiles in the config hold the same path.
    fn profiles_overlap(&self) -> bool {
        let problems = self.config.profile_problems(&self.manifest);
        problems.iter().any(|problem| {
            matches!(
                problem,
                Problem::SameTarget { .. } | Problem::TargetInside { .. }
            )
        })
    }

    /// What the other profiles in the config track and `name` doesn't, going by `files`.
    fn no_longer_synced(&self, name: &ProfileName, files: &[FileStatus]) -> Vec<NotTaken> {
        let new = self.manifest.targets(name);
        let takes = taken_by(&self.manifest, name, &self.env.home);
        let mut all = Vec::new();
        let used = |entry: &&Entry| self.config.profiles.contains(&entry.profile);
        for entry in self.manifest.entries.iter().filter(used) {
            let target = &entry.target;
            let near = |other: &HomePath| {
                other == target || other.contains(target) || target.contains(other)
            };
            let files: Vec<HomePath> = files
                .iter()
                .filter(|file| file.profile == entry.profile && file.snapshot.is_some())
                .filter(|file| file.path == *target || target.contains(&file.path))
                .filter(|file| !takes(file.path.relative()))
                .map(|file| file.path.clone())
                .collect();
            let some = new.iter().any(near);
            if !some || !files.is_empty() {
                all.push(NotTaken {
                    target: target.clone(),
                    files: if some { files } else { Vec::new() },
                });
            }
        }
        all
    }

    /// Makes the profile the only one this machine uses. Writes nothing in home: what differs
    /// shows in status. Refuses if the config, the repo or a tracked file changed since the plan.
    ///
    /// `Some` is why the files that match couldn't be recorded, once the profile is in use.
    pub fn apply_use_profile(&mut self, plan: UseProfilePlan) -> Result<Option<Error>> {
        let lock = StateLock::acquire(&self.env, &self.state.repo.root_commit)?;
        *self = Context::load_unchecked(self.env.clone())?;
        plan.basis.clone().check(&self.basis()?)?;
        if self.manifest != plan.manifest {
            return Err(Error::ManifestChanged(Manifest::path(&self.repo)));
        }
        let name = &plan.view.profile;
        let (files, _) = self.files_in_use();
        if files != plan.files {
            let new = files.iter().filter(|file| !plan.files.contains(file));
            let old = plan.files.iter().filter(|file| !files.contains(file));
            let changed: BTreeSet<_> = new.chain(old).map(|f| f.repo_path.clone()).collect();
            return Err(Error::ChangedSincePlan(changed.into_iter().collect()));
        }

        self.records_before_switch(Some(&lock), name)?;
        MachineConfig::save_profile(&self.env, &lock, name)?;
        *self = Context::load_unchecked(self.env.clone())?;
        let recorded = self.records_after_switch(Some(&lock), name, &plan.basis.profiles);
        Ok(recorded.err())
    }

    /// Gets the records ready for this machine to use `name`, while it still uses the others. For
    /// `lock`, here and in what follows, see [`Context::keep_records`].
    fn records_before_switch(
        &mut self,
        lock: Option<&StateLock>,
        name: &ProfileName,
    ) -> Result<()> {
        // So a match with no record yet has one to go by; one that can't be recorded is asked about.
        // Only with a valid config: this drops the records of a profile that's gone.
        if self.check_profiles().is_ok() {
            let _ = self.record_loaded_matches(lock);
        }
        // Used until now among others, its records are up to date; with an overlap, the file here
        // may be another one's.
        if !self.config.profiles.contains(name) || self.profiles_overlap() {
            self.drop_outdated_records(lock, name)?;
        }
        Ok(())
    }

    /// Records what the switch from the `old` profiles leaves here, once this machine uses `name`.
    fn records_after_switch(
        &mut self,
        lock: Option<&StateLock>,
        name: &ProfileName,
        old: &[ProfileName],
    ) -> Result<()> {
        self.record_switch(lock, name, old)?;
        self.record_loaded_matches(lock)
    }

    /// Records each file that's still what this machine last synced under one of the `old`
    /// profiles as what `name` last synced too, where `name` has something else in its place. The
    /// person changed nothing in it, so it reads as changed there, and an apply finishes the
    /// switch. It goes by the records alone: the old profile may have changed since, or be gone.
    /// A file `name` has nothing for gets no record: it would read as deleted there.
    fn record_switch(
        &mut self,
        lock: Option<&StateLock>,
        name: &ProfileName,
        old: &[ProfileName],
    ) -> Result<()> {
        // Each file's path in `name`'s folder, and what it holds here.
        let mut unchanged = Vec::new();
        for (repo_path, record) in &self.state.entries {
            let path = old.iter().find_map(|from| renamed(repo_path, from, name));
            let (Some(path), Some(synced)) = (path, &record.state) else {
                continue;
            };
            let relative = &path[name.as_str().len() + 1..];
            let here = read_live(&self.env.home.join(relative));
            if here.is_ok_and(|here| here.state().as_ref() == Some(synced)) {
                unchanged.push((path, synced.clone()));
            }
        }
        let theirs = self.committed_under(&format!("{name}/"))?;
        let theirs: BTreeSet<&str> = theirs.iter().map(String::as_str).collect();
        // The file itself, one where it has a folder, or files in a folder where it's a file.
        let in_place = |path: &str| {
            let folder = format!("{path}/");
            let mut inside = theirs.range(folder.as_str()..);
            let mut at_or_above = Path::new(path).ancestors().filter_map(Path::to_str);
            at_or_above.any(|above| theirs.contains(above))
                || inside.next().is_some_and(|file| file.starts_with(&folder))
        };
        let mut state = self.state.clone();
        // In a repo `init` made, the root commit is from before any file was captured, so a merge
        // finds no base there, also in dotlens 0.1.0, which doesn't check what a recorded commit
        // holds. In one made by hand it may hold files, and there 0.1.0 can take one as the base.
        let (root, at) = (&self.state.repo.root_commit, self.env.clock.now());
        let paths: Vec<&str> = unchanged.iter().map(|(path, _)| path.as_str()).collect();
        let stored = git::stored_names(&self.env, &self.repo, &paths)?;
        for ((path, here), stored) in unchanged.iter().zip(&stored) {
            let snapshot = self.read_snapshot(path)?.state();
            let same = snapshot.map(|s| self.stored_state(path, s)).as_ref() == Some(here);
            if !same && !state.entries.contains_key(path) && in_place(stored) {
                state.record(path, Some(here.clone()), root, Op::Adopt, at);
            }
        }
        self.keep_records(lock, state)
    }

    /// Drops the sync record of each of the profile's files that isn't here as last synced, or
    /// can't be read. While the profile wasn't used, another one may have written the file or an
    /// apply deleted it, and against the old record that would read as this machine's own change,
    /// for a plain capture to put in the profile.
    fn drop_outdated_records(
        &mut self,
        lock: Option<&StateLock>,
        name: &ProfileName,
    ) -> Result<()> {
        let state = self.without_outdated(name);
        self.keep_records(lock, state)
    }

    fn without_outdated(&self, name: &ProfileName) -> SyncState {
        let folder = format!("{name}/");
        let home = &self.env.home;
        let mut state = self.state.clone();
        state.entries.retain(|repo_path, record| {
            let Some(relative) = repo_path.strip_prefix(&folder) else {
                return true;
            };
            read_live(&home.join(relative)).is_ok_and(|here| here.state() == record.state)
        });
        state
    }

    /// [`Context::drop_outdated_records`] for a machine that's being set up. With nothing to drop,
    /// it needs no lock and writes nothing.
    pub(crate) fn forget_outdated_records(&mut self, name: &ProfileName) -> Result<()> {
        if self.without_outdated(name) == self.state {
            return Ok(());
        }
        let lock = StateLock::acquire(&self.env, &self.state.repo.root_commit)?;
        self.refresh()?;
        self.drop_outdated_records(Some(&lock), name)
    }
}

/// `file`, a path in `from`'s folder, in `to`'s; `None` for another profile's.
fn renamed(file: &str, from: &ProfileName, to: &ProfileName) -> Option<String> {
    let relative = file.strip_prefix(from.as_str())?.strip_prefix('/')?;
    Some(format!("{to}/{relative}"))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    use super::*;
    use crate::capture::Pick;
    use crate::compare::Action;
    use crate::context::tests::{Fixture, chmod, write};
    use crate::git::tests::git;
    use crate::restore::MergeTool;
    use crate::state::Record;

    const MANIFEST: &str = r#"version = 1

# At home.
[profiles.personal]

# The laptop.
[profiles.work]

# Shell
[[entry]]
profile = "personal"
target = "~/.zshrc"

[[entry]]
profile = "personal"
target = "~/.gitconfig"

[[entry]]
profile = "work"
target = "~/.gitconfig"
"#;

    /// Both profiles track the folder `~/.config/app`.
    const FOLDERS: &str = r#"version = 1
[profiles.personal]
[profiles.work]
[[entry]]
profile = "personal"
target = "~/.config/app"
[[entry]]
profile = "work"
target = "~/.config/app"
"#;

    const HERE: State = State::ChangedHere { mode_only: false };
    const THERE: State = State::ChangedThere { mode_only: false };
    const CLEAN: State = State::Clean { record_base: false };
    /// Differs from the data repo with nothing to say who changed it: the person is asked.
    const ASKED: State = State::Conflict {
        first_sync: true,
        mode_only: false,
        mergeable: true,
    };

    fn profile(name: &str) -> ProfileName {
        ProfileName::try_from(name.to_string()).unwrap()
    }

    fn ctx(f: &Fixture) -> Context {
        Context::load_unchecked(f.env.clone()).unwrap()
    }

    fn switch(f: &Fixture, name: &str) {
        let mut ctx = ctx(f);
        let plan = ctx.plan_use_profile(&profile(name)).unwrap();
        let said = plan.view().clone();
        let unrecorded = ctx.apply_use_profile(plan).unwrap();
        assert!(unrecorded.is_none(), "{unrecorded:?}");
        // Every switch here says beforehand what an apply will find.
        match ctx.status() {
            Ok(mut status) => {
                let asked = status.files.iter();
                let asked = asked.filter(|file| matches!(file.state, State::Conflict { .. }));
                let asked: Vec<_> = asked.map(|file| file.path.clone()).collect();
                assert_eq!(said.to_choose, asked);
                status.files.retain(|file| default_restore(file).is_some());
                assert_eq!(said.to_apply, status.files);
                assert_eq!(said.to_apply_unknown, None);
            }
            Err(err) => assert_eq!(said.to_apply_unknown, Some(err.to_string())),
        }
    }

    fn view(f: &Fixture, name: &str) -> UseProfileView {
        let plan = ctx(f).plan_use_profile(&profile(name)).unwrap();
        plan.view().clone()
    }

    fn remove(f: &Fixture, name: &str) -> RemoveProfileView {
        let mut ctx = ctx(f);
        let plan = ctx.plan_remove_profile(&profile(name)).unwrap();
        let view = plan.view().clone();
        ctx.apply_remove_profile(plan).unwrap();
        view
    }

    /// Records what matches, as a pull does.
    fn sync(f: &Fixture) {
        ctx(f).record_matching().unwrap();
    }

    /// Applies everything a plain `apply` takes.
    fn apply(f: &Fixture) -> Option<String> {
        let mut ctx = ctx(f);
        let status = ctx.status().unwrap();
        let picks = status.files.iter().filter_map(|file| {
            let action = match file.state {
                State::ChangedThere { .. } | State::MissingHere => Action::Restore,
                State::DeletedThere => Action::DeleteHere,
                _ => return None,
            };
            let repo_path = file.repo_path.clone();
            Some(Pick { repo_path, action })
        });
        let plan = ctx.plan_restore(&picks.collect::<Vec<_>>()).unwrap();
        ctx.apply_restore(plan).unwrap().backup
    }

    fn used(f: &Fixture) -> Vec<String> {
        let config = MachineConfig::load(&f.env).unwrap();
        config.profiles.iter().map(ToString::to_string).collect()
    }

    fn use_by_hand(f: &Fixture, profiles: &[&str]) {
        let mut config = MachineConfig::load(&f.env).unwrap();
        config.profiles = profiles.iter().map(|name| profile(name)).collect();
        config.save(&f.env).unwrap();
    }

    fn record(f: &Fixture, repo_path: &str) -> Option<Record> {
        ctx(f).state().entries.get(repo_path).cloned()
    }

    fn head(f: &Fixture) -> String {
        git(&f.repo, &["rev-parse", "HEAD"]).trim().to_string()
    }

    fn manifest_text(f: &Fixture) -> String {
        fs::read_to_string(f.repo.join("dotlens.toml")).unwrap()
    }

    /// Everything a refused command must leave alone.
    fn everything(f: &Fixture) -> (String, String, String, String) {
        (
            fs::read_to_string(MachineConfig::path(&f.env)).unwrap(),
            manifest_text(f),
            head(f),
            git(&f.repo, &["status", "--porcelain"]),
        )
    }

    /// Runs `change`, which must be refused with `text` and change nothing.
    fn refused<T: std::fmt::Debug>(
        f: &Fixture,
        text: &str,
        change: impl FnOnce(&mut Context) -> Result<T>,
    ) {
        let before = everything(f);
        let err = change(&mut ctx(f)).unwrap_err();
        assert_eq!(err.to_string(), text);
        assert_eq!(everything(f), before);
    }

    /// `~/.gitconfig` in sync with `personal` as `a`, and `b` in `work`.
    fn two_versions() -> Fixture {
        let f = Fixture::new(MANIFEST, &["personal"]);
        f.live(".gitconfig", "a\n")
            .snapshot("personal/.gitconfig", "a\n")
            .snapshot("work/.gitconfig", "b\n");
        sync(&f);
        f
    }

    // Add

    #[test]
    fn add_commits_the_profile_after_the_others_and_doesnt_use_it() {
        let f = Fixture::new(MANIFEST, &["personal"]);

        let commit = ctx(&f).add_profile(&profile("studio"), false).unwrap();

        assert_eq!(
            manifest_text(&f),
            MANIFEST.replace(
                "[profiles.work]\n",
                "[profiles.work]\n\n[profiles.studio]\n"
            )
        );
        assert_eq!(head(&f), commit);
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
        let subject = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(subject.trim(), "Add profile studio");
        assert_eq!(
            f.trailers(),
            format!("Machine: test-mac\nMachine-Id: {}", f.saved_id())
        );
        assert_eq!(used(&f), ["personal"]);
    }

    #[test]
    fn add_and_remove_work_however_the_profiles_are_written() {
        for profiles in [
            "[profiles.base]\n",
            "[profiles]\nbase = {}\n",
            "profiles = { base = {} }\n",
            "profiles.base.description = \"Everywhere\"\n",
        ] {
            let f = Fixture::new(&format!("version = 1\n{profiles}"), &["base"]);

            ctx(&f).add_profile(&profile("work"), false).unwrap();
            let manifest = Manifest::load(&f.repo).unwrap();
            assert_eq!(manifest.profiles.len(), 2, "{profiles}");

            remove(&f, "work");
            assert_eq!(
                manifest_text(&f).trim_end(),
                format!("version = 1\n{profiles}").trim_end()
            );
        }
    }

    #[test]
    fn add_refuses_a_name_thats_taken_or_would_share_its_folder() {
        let f = Fixture::new(MANIFEST, &["personal"]);
        refused(&f, "there's already a profile `work`", |ctx| {
            ctx.add_profile(&profile("work"), false)
        });
        refused(
            &f,
            "`Work` differs from profile `work` only in case, and on a Mac the two would be one folder; choose another name",
            |ctx| ctx.add_profile(&profile("Work"), true),
        );
    }

    #[test]
    fn add_and_remove_refuse_while_dotlens_toml_has_uncommitted_edits() {
        let f = Fixture::new(MANIFEST, &["personal"]);
        f.snapshot_uncommitted("dotlens.toml", &format!("{MANIFEST}# by hand\n"));
        let text =
            "the data repo has uncommitted changes in dotlens.toml; commit or discard them first";

        refused(&f, text, |ctx| ctx.add_profile(&profile("new"), false));
        refused(&f, text, |ctx| ctx.add_profile(&profile("new"), true));
        refused(&f, text, |ctx| ctx.plan_remove_profile(&profile("work")));
    }

    // Text read before another run's commit would take that commit's change out again.
    #[test]
    fn a_change_made_from_an_older_dotlens_toml_is_refused() {
        let f = Fixture::new(MANIFEST, &["personal"]);
        let mut old = ctx(&f);
        ctx(&f).add_profile(&profile("studio"), false).unwrap();
        let before = everything(&f);

        let err = old.commit_manifest(MANIFEST, "Older").unwrap_err();

        assert!(matches!(err, Error::ManifestChanged(_)), "{err}");
        assert_eq!(everything(&f), before);
    }

    #[test]
    fn add_starts_from_what_other_runs_did() {
        let f = Fixture::new(MANIFEST, &["personal"]);
        let mut open = ctx(&f);
        ctx(&f).add_profile(&profile("studio"), false).unwrap();

        let err = open.add_profile(&profile("studio"), false).unwrap_err();

        assert!(matches!(err, Error::ProfileExists(_)), "{err:?}");
    }

    // Add, as a copy

    const TO_COPY: &str = r#"version = 1

[profiles.personal]

[[entry]]
profile = "personal"
target = "~/.npmrc"

[[entry]]
profile = "personal"
target = "~/.claude"
recipe = { name = "claude", version = 1 } # lists from the claude recipe; see it with `dotlens rules claude`
include = ["CLAUDE.md", "settings.json"]
added = ["skills/"]
ignore = ["skills/synced/"]

[modes]
"personal/.npmrc" = "0600"

[[secrets.allow]]
file = "personal/.npmrc"
rule = "secret"
fingerprint = "sha256:1"
"#;

    /// `personal` with a private file, a script and a link, all in sync.
    fn to_copy() -> Fixture {
        let f = Fixture::new(TO_COPY, &["personal"]);
        for root in [f.env.home.clone(), f.repo.join("personal")] {
            write(&root.join(".npmrc"), "x\n");
            write(&root.join(".claude/CLAUDE.md"), "hi\n");
            write(&root.join(".claude/skills/run.sh"), "#!/bin/sh\n");
            chmod(&root.join(".claude/skills/run.sh"), 0o755);
            symlink("run.sh", root.join(".claude/skills/again")).unwrap();
        }
        chmod(&f.env.home.join(".npmrc"), 0o600);
        git(&f.repo, &["add", "-A"]);
        git(&f.repo, &["commit", "-qm", "files"]);
        sync(&f);
        f
    }

    #[test]
    fn a_copy_has_the_entries_files_modes_and_allowed_secrets_in_one_commit() {
        let f = to_copy();
        let before = head(&f);

        let commit = ctx(&f).add_profile(&profile("work"), true).unwrap();

        let added = r#"
[[entry]]
profile = "work"
target = "~/.npmrc"

[[entry]]
profile = "work"
target = "~/.claude"
recipe = { name = "claude", version = 1 } # lists from the claude recipe; see it with `dotlens rules claude`
include = ["CLAUDE.md", "settings.json"]
added = ["skills/"]
ignore = ["skills/synced/"]
"#;
        let expected = TO_COPY
            .replace(
                "[profiles.personal]\n",
                "[profiles.personal]\n\n[profiles.work]\n",
            )
            .replace("\n[modes]\n", &format!("{added}\n[modes]\n"))
            .replace("\"0600\"\n", "\"0600\"\n\"work/.npmrc\" = \"0600\"\n")
            + "\n[[secrets.allow]]\nfile = \"work/.npmrc\"\nrule = \"secret\"\nfingerprint = \"sha256:1\"\n";
        assert_eq!(manifest_text(&f), expected);
        assert_eq!(git(&f.repo, &["rev-parse", "HEAD~1"]).trim(), before);
        assert_eq!(head(&f), commit);
        let tree = |name: &str| git(&f.repo, &["ls-tree", "-r", &format!("HEAD:{name}")]);
        assert_eq!(tree("work"), tree("personal"));
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
        let subject = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(subject.trim(), "Add profile work, a copy of personal");

        assert_eq!(used(&f), ["personal"]);
        switch(&f, "work");
        let states = f.status().into_values();
        assert!(
            states.into_iter().all(|state| state == CLEAN),
            "nothing to do"
        );
    }

    #[test]
    fn a_copy_is_of_whats_committed_not_of_home_or_edits_in_the_data_repo() {
        let f = to_copy();
        f.live(".npmrc", "here\n")
            .live(".claude/settings.json", "{}")
            .snapshot_uncommitted("personal/.npmrc", "by hand\n")
            .snapshot_uncommitted("personal/.claude/settings.json", "{}");

        ctx(&f).add_profile(&profile("work"), true).unwrap();

        assert_eq!(git(&f.repo, &["show", "HEAD:work/.npmrc"]), "x\n");
        assert!(!f.repo.join("work/.claude/settings.json").exists());
    }

    // Nothing of the folder is captured, so only home, or the lists themselves, say it's one. With
    // no lists, the copy would take all of it.
    #[test]
    fn a_copy_of_a_folder_with_nothing_captured_keeps_its_lists() {
        for (lists, here) in [
            (
                "include = [] # empty: everything in the folder\nignore = []\n",
                true,
            ),
            ("include = [\"a\"]\nignore = [\"/b\"]\n", true),
            ("include = [\"a\"]\nignore = [\"/b\"]\n", false),
        ] {
            let entry = |name: &str| {
                format!("[[entry]]\nprofile = \"{name}\"\ntarget = \"~/.config/app\"\n{lists}")
            };
            let manifest = format!("version = 1\n[profiles.personal]\n{}", entry("personal"));
            let f = Fixture::new(&manifest, &["personal"]);
            if here {
                f.live(".config/app/a", "a\n");
            }

            ctx(&f).add_profile(&profile("work"), true).unwrap();

            let copied = manifest_text(&f);
            assert!(copied.contains(&entry("work")), "{copied}");
        }
    }

    // An older config can still list several, whose files together are this machine's.
    #[test]
    fn a_copy_on_a_machine_with_two_profiles_has_both() {
        let manifest = MANIFEST.replacen("\"~/.gitconfig\"", "\"~/.bashrc\"", 1);
        let f = Fixture::new(&manifest, &["personal", "work"]);
        f.snapshot("personal/.zshrc", "z\n")
            .snapshot("work/.gitconfig", "g\n");

        ctx(&f).add_profile(&profile("all"), true).unwrap();

        assert_eq!(git(&f.repo, &["show", "HEAD:all/.zshrc"]), "z\n");
        assert_eq!(git(&f.repo, &["show", "HEAD:all/.gitconfig"]), "g\n");
        let manifest = Manifest::load(&f.repo).unwrap();
        let copied = manifest
            .entries
            .iter()
            .filter(|e| e.profile == profile("all"));
        let copied: Vec<String> = copied.map(|e| e.target.to_string()).collect();
        assert_eq!(copied, ["~/.zshrc", "~/.bashrc", "~/.gitconfig"]);
    }

    #[test]
    fn a_copy_refuses_a_folder_that_has_files_already() {
        let text = "the data repo already has files in `studio/`; delete that folder with git, or choose another name";
        let f = two_versions();
        f.snapshot("studio/notes", "x\n");
        refused(&f, text, |ctx| ctx.add_profile(&profile("studio"), true));

        let f = two_versions();
        f.snapshot_uncommitted("studio/notes", "x\n");
        refused(&f, text, |ctx| ctx.add_profile(&profile("studio"), true));
    }

    // Git on a Mac stores the accent as one character, whatever the file's name here has.
    #[test]
    fn a_name_with_a_decomposed_accent_is_copied_and_removed() {
        let name = "cafe\u{301}";
        let manifest = FOLDERS.replace(".config/app", &format!(".config/{name}"));
        let f = Fixture::new(&manifest, &["personal"]);
        f.snapshot(&format!("personal/.config/{name}/a"), "a\n");

        ctx(&f).add_profile(&profile("copy"), true).unwrap();
        assert_eq!(git(&f.repo, &["ls-files", "copy"]).lines().count(), 1);

        assert_eq!(remove(&f, "copy").left, [""; 0]);
        assert_eq!(git(&f.repo, &["ls-files", "copy"]), "");
    }

    // Use

    #[test]
    fn use_replaces_the_whole_list_and_keeps_the_rest_of_the_config() {
        for before in [
            r#"["personal"]"#,
            r#"["personal", "work"]"#,
            "[\n  \"gone\", # old\n  \"personal\",\n]",
        ] {
            let f = two_versions();
            let path = MachineConfig::path(&f.env);
            let config = fs::read_to_string(&path).unwrap();
            let config = format!("# mine\n{config}\n# light in the office\n");
            fs::write(&path, config.replace(r#"["personal"]"#, before)).unwrap();

            switch(&f, "work");

            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                config.replace(r#"["personal"]"#, r#"["work"]"#)
            );
            assert_eq!(f.read_live(".gitconfig").as_deref(), Some("a\n"));
        }
    }

    // The person has nothing of theirs to lose in it: what's here is committed.
    #[test]
    fn a_file_in_sync_with_the_old_profile_is_to_apply_and_one_apply_finishes_the_switch() {
        let f = two_versions();

        switch(&f, "work");
        assert_eq!(f.status()[".gitconfig"], THERE);

        apply(&f);
        assert_eq!(f.status()[".gitconfig"], CLEAN);
        assert_eq!(f.read_live(".gitconfig").as_deref(), Some("b\n"));

        // And back, where `personal` still has its own record of the older contents.
        switch(&f, "personal");
        assert_eq!(f.status()[".gitconfig"], THERE);
        apply(&f);
        assert_eq!(f.read_live(".gitconfig").as_deref(), Some("a\n"));
    }

    #[test]
    fn the_plan_says_what_an_apply_will_replace_add_and_delete_and_saves_nothing() {
        let f = Fixture::new(FOLDERS, &["personal"]);
        f.live(".config/app/both", "a\n")
            .snapshot("personal/.config/app/both", "a\n")
            .snapshot("work/.config/app/both", "b\n")
            .snapshot("work/.config/app/new", "n\n")
            // Matches, with no record of it yet; `work` has a folder there.
            .live(".config/app/x", "x\n")
            .snapshot("personal/.config/app/x", "x\n")
            .snapshot("work/.config/app/x/inside", "i\n")
            // The person's: asked about, so an apply leaves it.
            .live(".config/app/mine", "mine\n")
            .snapshot("work/.config/app/mine", "m\n");
        let (records, before) = (ctx(&f).state().entries.clone(), everything(&f));

        let to_apply = view(&f, "work").to_apply;

        let to_apply = to_apply
            .iter()
            .map(|file| (file.path.relative(), file.state));
        assert_eq!(
            to_apply.collect::<Vec<_>>(),
            [
                (".config/app/both", THERE),
                (".config/app/new", State::MissingHere),
                (".config/app/x", State::DeletedThere),
                (".config/app/x/inside", State::MissingHere),
            ]
        );
        assert_eq!(ctx(&f).state().entries, records);
        assert_eq!(everything(&f), before);
        switch(&f, "work");
    }

    #[test]
    fn a_profile_with_a_pattern_that_isnt_valid_cant_say_what_an_apply_will_write() {
        let f = Fixture::new(
            &(FOLDERS.to_string() + "ignore = [\"{a\"]\n"),
            &["personal"],
        );
        f.live(".config/app/a", "a\n");

        let view = view(&f, "work");

        assert_eq!(view.to_apply, []);
        let why = view.to_apply_unknown.unwrap();
        assert!(why.starts_with("`{a` isn't a valid pattern"), "{why}");
        switch(&f, "work");
    }

    #[test]
    fn switching_back_before_applying_leaves_everything_as_it_was() {
        let f = two_versions();
        let before = record(&f, "personal/.gitconfig");

        switch(&f, "work");
        switch(&f, "personal");

        assert_eq!(f.status()[".gitconfig"], CLEAN);
        assert_eq!(record(&f, "personal/.gitconfig"), before);
        switch(&f, "work");
        assert_eq!(f.status()[".gitconfig"], THERE);
    }

    #[test]
    fn a_change_that_isnt_captured_is_named_and_then_asked_about() {
        let f = two_versions();
        f.live(".gitconfig", "edited\n");

        let view = view(&f, "work");
        let named = view
            .uncaptured
            .iter()
            .map(|f| (f.path.to_string(), f.state));
        assert_eq!(named.collect::<Vec<_>>(), [("~/.gitconfig".into(), HERE)]);

        switch(&f, "work");
        assert_eq!(f.status()[".gitconfig"], ASKED);
        switch(&f, "personal");
        assert_eq!(f.status()[".gitconfig"], ASKED);
    }

    // Removed with its profile, the entry is gone, and the record is all that says it.
    #[test]
    fn a_file_edited_since_its_profile_was_removed_is_asked_about() {
        for (here, state) in [("a\n", THERE), ("edited\n", ASKED)] {
            let f = two_versions();
            let text = manifest_text(&f).replace("personal", "renamed");
            f.snapshot("dotlens.toml", &text);
            f.live(".gitconfig", here);

            switch(&f, "work");

            assert_eq!(f.status()[".gitconfig"], state);
        }
    }

    #[test]
    fn a_file_that_matches_and_has_no_record_yet_is_to_apply() {
        let f = Fixture::new(MANIFEST, &["personal"]);
        f.live(".gitconfig", "a\n")
            .snapshot("personal/.gitconfig", "a\n")
            .snapshot("work/.gitconfig", "b\n");

        switch(&f, "work");

        assert_eq!(f.status()[".gitconfig"], THERE);
    }

    // It matches the old profile's copy only as long as that copy isn't committed.
    #[test]
    fn a_match_with_a_copy_that_isnt_committed_is_asked_about() {
        let f = two_versions();
        fs::write(f.repo.join(".git/info/exclude"), "personal/.zshrc\n").unwrap();
        let entry = "\n[[entry]]\nprofile = \"work\"\ntarget = \"~/.zshrc\"\n";
        f.snapshot("dotlens.toml", &format!("{MANIFEST}{entry}"));
        f.snapshot("work/.zshrc", "work\n")
            .snapshot_uncommitted("personal/.zshrc", "here\n")
            .live(".zshrc", "here\n");

        switch(&f, "work");

        assert_eq!(f.status()[".zshrc"], ASKED);
    }

    #[test]
    fn a_file_only_the_new_profile_has_is_to_apply_when_missing_and_asked_about_when_not() {
        let f = Fixture::new(MANIFEST, &["work"]);
        f.snapshot("personal/.zshrc", "z\n")
            .snapshot("personal/.gitconfig", "g\n")
            .live(".zshrc", "mine\n");

        switch(&f, "personal");

        assert_eq!(f.status()[".zshrc"], ASKED);
        assert_eq!(f.status()[".gitconfig"], State::MissingHere);
    }

    #[test]
    fn what_only_the_old_profile_tracks_is_named_and_stays() {
        let f = two_versions();
        f.live(".zshrc", "z\n").snapshot("personal/.zshrc", "z\n");

        let left = view(&f, "work").no_longer_synced;
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].target.to_string(), "~/.zshrc");
        switch(&f, "work");

        assert!(!f.status().contains_key(".zshrc"));
        assert_eq!(f.read_live(".zshrc").as_deref(), Some("z\n"));
    }

    #[test]
    fn files_only_the_old_profiles_lists_take_are_named_one_by_one() {
        let manifest = FOLDERS.to_string() + "ignore = [\"/ignored\"]\n";
        let f = Fixture::new(&manifest, &["personal"]);
        for name in ["ignored", "kept"] {
            f.snapshot(&format!("personal/.config/app/{name}"), "x\n");
        }

        let left = view(&f, "work").no_longer_synced;

        assert_eq!(left.len(), 1);
        let files: Vec<String> = left[0].files.iter().map(ToString::to_string).collect();
        assert_eq!(files, ["~/.config/app/ignored"]);
    }

    // Recorded, it would read as deleted there, and an apply would delete it here.
    #[test]
    fn a_file_the_new_profiles_folder_takes_and_doesnt_have_is_new_here() {
        let f = Fixture::new(FOLDERS, &["personal"]);
        f.live(".config/app/a", "a\n")
            .snapshot("personal/.config/app/a", "a\n")
            .snapshot("work/.config/app/b", "b\n");
        sync(&f);

        switch(&f, "work");

        assert_eq!(f.status()[".config/app/a"], State::Untracked);
        assert_eq!(f.status()[".config/app/b"], State::MissingHere);
        apply(&f);
        assert_eq!(f.read_live(".config/app/a").as_deref(), Some("a\n"));
    }

    // Left over from the profile this machine goes back to, which has it.
    #[test]
    fn a_new_file_the_new_profile_has_as_it_is_here_isnt_named() {
        let f = Fixture::new(FOLDERS, &["personal"]);
        f.live(".config/app/a", "a\n")
            .live(".config/app/b", "mine\n")
            .snapshot("work/.config/app/a", "a\n")
            .snapshot("work/.config/app/b", "b\n");

        let uncaptured = view(&f, "work").uncaptured;

        assert_eq!(uncaptured.len(), 1);
        assert_eq!(uncaptured[0].path.to_string(), "~/.config/app/b");
    }

    #[test]
    fn a_mode_or_a_link_that_differs_is_to_apply() {
        let manifest = format!("{FOLDERS}[modes]\n\"personal/.config/app/key\" = \"0600\"\n");
        let f = Fixture::new(&manifest, &["personal"]);
        let app = f.env.home.join(".config/app");
        f.live(".config/app/key", "k\n")
            .snapshot("personal/.config/app/key", "k\n")
            .snapshot("work/.config/app/key", "k\n")
            .snapshot("work/.config/app/link", "a file\n");
        chmod(&app.join("key"), 0o600);
        symlink("key", app.join("link")).unwrap();
        symlink("key", f.repo.join("personal/.config/app/link")).unwrap();
        git(&f.repo, &["add", "-A"]);
        git(&f.repo, &["commit", "-qm", "link"]);
        sync(&f);

        switch(&f, "work");
        assert_eq!(
            f.status()[".config/app/key"],
            State::ChangedThere { mode_only: true }
        );
        assert_eq!(f.status()[".config/app/link"], THERE);
        apply(&f);

        assert_eq!(f.read_live(".config/app/link").as_deref(), Some("a file\n"));
        let mode = fs::metadata(app.join("key")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644);
        switch(&f, "personal");
        apply(&f);
        assert_eq!(
            fs::read_link(app.join("link")).unwrap(),
            PathBuf::from("key")
        );
        let mode = fs::metadata(app.join("key")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    // What's in the way of the new profile's files goes first, or nothing could be applied.
    #[test]
    fn a_link_or_a_file_in_one_profile_and_a_folder_in_the_other_apply_both_ways() {
        for link in [true, false] {
            let f = Fixture::new(FOLDERS, &["work"]);
            let (home, repo) = (&f.env.home, &f.repo);
            let elsewhere = f.dir.path().join("elsewhere");
            fs::create_dir_all(&elsewhere).unwrap();
            let one = repo.join("personal/.config/app");
            if link {
                fs::create_dir_all(one.parent().unwrap()).unwrap();
                symlink(&elsewhere, &one).unwrap();
            } else {
                write(&one, "a file\n");
            }
            f.live(".config/app/a", "a\n")
                .snapshot("work/.config/app/a", "a\n");
            sync(&f);

            switch(&f, "personal");
            apply(&f);
            let app = home.join(".config/app");
            assert_eq!((app.is_symlink(), app.is_file()), (link, !link));

            switch(&f, "work");
            apply(&f);
            assert_eq!(f.read_live(".config/app/a").as_deref(), Some("a\n"));
            assert!(f.status().into_values().all(|state| state == CLEAN));
        }
    }

    /// In `work` with `b` to apply over `a`, edited here first. `work` had another version when
    /// `a` was synced, so the commit of that sync isn't the base of a merge in `work`.
    #[test]
    fn a_file_edited_before_the_apply_is_a_conflict_with_no_base() {
        let f = two_versions();

        switch(&f, "work");
        f.live(".gitconfig", "a\nmore\n");

        assert_eq!(
            f.status()[".gitconfig"],
            State::Conflict {
                first_sync: false,
                mode_only: false,
                mergeable: true
            }
        );
        let ctx = ctx(&f);
        assert_eq!(ctx.lost_base("work/.gitconfig").unwrap(), None);
        // Against either version as the base, git would settle it by itself and drop a side.
        let merged = ctx.merge("work/.gitconfig", &MergeTool::GitOnly).unwrap();
        assert_eq!(merged, None);
        let status = ctx.status().unwrap();
        let diff = ctx.diff_conflict(&status.files[0]).unwrap();
        assert_eq!(diff.base, crate::BaseKind::FirstSync);
    }

    // Written before the check of its contents, or by hand.
    #[test]
    fn a_recorded_commit_that_holds_something_else_is_no_base() {
        let f = two_versions();
        switch(&f, "work");
        f.live(".gitconfig", "a\nmore\n");
        let mut ctx = ctx(&f);
        let commit = head(&f);
        let record = ctx.state.entries.get_mut("work/.gitconfig").unwrap();
        record.commit = commit;

        let merged = ctx.merge("work/.gitconfig", &MergeTool::GitOnly).unwrap();

        assert_eq!(merged, None);
    }

    #[test]
    fn a_later_write_doesnt_give_the_record_a_base() {
        let f = two_versions();
        switch(&f, "work");
        let before = record(&f, "work/.gitconfig").unwrap();
        assert_eq!(before.commit, ctx(&f).state().repo.root_commit);

        ctx(&f).add_profile(&profile("studio"), false).unwrap();

        assert_eq!(record(&f, "work/.gitconfig").unwrap(), before);
    }

    #[test]
    fn a_file_the_same_in_both_profiles_has_a_base_to_merge_against() {
        let f = two_versions();
        f.live(".gitconfig", "1\n2\n3\n")
            .snapshot("personal/.gitconfig", "1\n2\n3\n")
            .snapshot("work/.gitconfig", "1\n2\n3\n");

        switch(&f, "work");
        f.live(".gitconfig", "here\n2\n3\n")
            .snapshot("work/.gitconfig", "1\n2\nthere\n");

        let merged = ctx(&f)
            .merge("work/.gitconfig", &MergeTool::GitOnly)
            .unwrap();
        assert_eq!(merged.unwrap().content, b"here\n2\nthere\n");
    }

    // `work`'s own record knows the commit both sides had, which a merge needs.
    #[test]
    fn a_record_the_new_profile_has_already_keeps_its_base() {
        let f = Fixture::new(MANIFEST, &["work"]);
        f.live(".gitconfig", "1\n2\n3\n")
            .snapshot("work/.gitconfig", "1\n2\n3\n")
            .snapshot("personal/.gitconfig", "1\n2\n3\n");
        sync(&f);
        let before = record(&f, "work/.gitconfig");
        switch(&f, "personal");
        f.snapshot("work/.gitconfig", "1\n2\nthere\n");

        switch(&f, "work");

        assert_eq!(f.status()[".gitconfig"], THERE);
        assert_eq!(record(&f, "work/.gitconfig"), before);
        f.live(".gitconfig", "here\n2\n3\n");
        let merged = ctx(&f)
            .merge("work/.gitconfig", &MergeTool::GitOnly)
            .unwrap();
        assert_eq!(merged.unwrap().content, b"here\n2\nthere\n");
    }

    // Git on a Mac lists it with the accent as one character, whatever its name here has.
    #[test]
    fn a_file_with_a_decomposed_accent_in_its_name_is_to_apply() {
        let f = Fixture::new(FOLDERS, &["personal"]);
        let name = ".config/app/cafe\u{301}";
        f.live(name, "a\n")
            .snapshot(&format!("personal/{name}"), "a\n")
            .snapshot(&format!("work/{name}"), "b\n");
        sync(&f);

        switch(&f, "work");

        assert_eq!(f.status()[name], THERE);
        apply(&f);
        assert_eq!(f.read_live(name).as_deref(), Some("b\n"));
    }

    #[test]
    fn undoing_the_apply_after_a_switch_leaves_it_to_apply_again() {
        let f = two_versions();
        switch(&f, "work");
        let backup = apply(&f).unwrap();

        ctx(&f).undo_restore(&backup).unwrap();

        assert_eq!(f.read_live(".gitconfig").as_deref(), Some("a\n"));
        assert_eq!(f.status()[".gitconfig"], THERE);
    }

    // Its record would make the older contents read as a change to capture into `work`.
    #[test]
    fn undoing_an_apply_from_the_old_profile_is_asked_about_in_the_new_one() {
        let f = two_versions();
        f.snapshot("personal/.gitconfig", "b\n");
        let backup = apply(&f).unwrap();
        switch(&f, "work");
        assert_eq!(f.status()[".gitconfig"], CLEAN);

        ctx(&f).undo_restore(&backup).unwrap();

        assert_eq!(f.status()[".gitconfig"], ASKED);
        switch(&f, "personal");
        assert_eq!(f.status()[".gitconfig"], THERE);
    }

    // With no record of the match, the edit would read as made on both sides.
    #[test]
    fn a_file_that_matches_the_new_profile_too_reads_as_changed_here_after_an_edit() {
        let f = two_versions();
        f.snapshot("work/.gitconfig", "a\n");

        switch(&f, "work");
        f.live(".gitconfig", "edited\n");

        assert_eq!(f.status()[".gitconfig"], HERE);
    }

    // Among several, the profile was used all along: its records are this machine's own.
    #[test]
    fn use_of_one_of_several_keeps_what_its_records_say() {
        let manifest = MANIFEST.replacen("\"~/.gitconfig\"", "\"~/.bashrc\"", 1);
        let f = Fixture::new(&manifest, &["personal", "work"]);
        f.live(".gitconfig", "a\n")
            .snapshot("work/.gitconfig", "a\n");
        sync(&f);
        f.live(".gitconfig", "edited\n");

        let view = view(&f, "work");
        assert_eq!(view.stops, [profile("personal")]);
        assert_eq!(view.uncaptured, []);
        switch(&f, "work");

        assert_eq!(used(&f), ["work"]);
        assert_eq!(f.status()[".gitconfig"], HERE);
    }

    // `work` was added to the config by hand, and its record is from before `personal` wrote the
    // file: against it, `personal`'s contents would be a change to capture into `work`.
    #[test]
    fn use_of_one_of_two_that_overlap_doesnt_trust_its_records() {
        let f = two_versions();
        f.base("work/.gitconfig", Some("b\n"));
        use_by_hand(&f, &["personal", "work"]);

        switch(&f, "work");

        assert_eq!(f.status()[".gitconfig"], THERE);
    }

    #[test]
    fn use_refuses_a_profile_that_isnt_there_or_is_used_already() {
        let f = Fixture::new(MANIFEST, &["personal"]);
        refused(
            &f,
            "dotlens.toml has no profile `wrok`; it has personal, work",
            |ctx| ctx.plan_use_profile(&profile("wrok")),
        );
        refused(&f, "this machine already uses profile `personal`", |ctx| {
            ctx.plan_use_profile(&profile("personal"))
        });
    }

    #[test]
    fn use_repairs_a_config_and_says_what_it_couldnt_check() {
        let bad = MANIFEST.replacen(
            "target = \"~/.gitconfig\"\n",
            "target = \"~/.config/bad\"\nignore = [\"{a\"]\n",
            1,
        );
        for (manifest, profiles, unchecked) in [
            (
                MANIFEST,
                &["gone"][..],
                "profile `gone` isn't in dotlens.toml",
            ),
            (
                MANIFEST,
                &["personal", "work"],
                "`personal` and `work` both hold `~/.gitconfig`",
            ),
            (&bad, &["personal"], "`{a` isn't a valid pattern"),
        ] {
            let f = Fixture::new(manifest, &["personal"]);
            f.live(".config/bad/a", "a\n");
            use_by_hand(&f, profiles);

            let view = view(&f, "work");
            assert_eq!(view.unchecked.len(), 1, "{:?}", view.unchecked);
            assert!(
                view.unchecked[0].starts_with(unchecked),
                "{:?}",
                view.unchecked
            );
            switch(&f, "work");

            assert!(Context::load(f.env.clone()).is_ok());
            assert_eq!(used(&f), ["work"]);
        }
    }

    #[test]
    fn a_file_that_cant_be_read_is_among_what_couldnt_be_checked() {
        let f = two_versions();
        chmod(&f.env.home.join(".gitconfig"), 0o000);

        let unchecked = view(&f, "work").unchecked;

        assert_eq!(unchecked.len(), 1);
        assert!(unchecked[0].starts_with("can't read `"), "{unchecked:?}");
    }

    // A pull that takes a profile away stops before it records matches, and so does every pull
    // until the config is repaired.
    #[test]
    fn matches_are_recorded_when_use_repairs_the_config() {
        let f = Fixture::new(MANIFEST, &["personal"]);
        use_by_hand(&f, &["personal", "gone"]);
        f.live(".zshrc", "both\n")
            .snapshot("personal/.zshrc", "both\n");

        switch(&f, "personal");
        f.live(".zshrc", "edited\n");

        assert_eq!(f.status()[".zshrc"], HERE);
    }

    #[test]
    fn use_refuses_what_changed_since_the_plan() {
        type Change = fn(&Fixture);
        type Refusal = fn(&Error) -> bool;
        let changes: [(Change, Refusal); 5] = [
            (
                |f| use_by_hand(f, &["personal", "work"]),
                |err| matches!(err, Error::ProfilesChanged(_)),
            ),
            (
                |f| {
                    f.snapshot("work/.gitconfig", "newer\n");
                },
                |err| matches!(err, Error::RepoMovedSincePlan { .. }),
            ),
            (
                |f| {
                    let edited = MANIFEST.replacen("~/.zshrc", "~/.bashrc", 1);
                    f.snapshot_uncommitted("dotlens.toml", &edited);
                },
                |err| matches!(err, Error::ManifestChanged(_)),
            ),
            (
                |f| {
                    f.live(".gitconfig", "edited since\n");
                },
                |err| matches!(err, Error::ChangedSincePlan(paths) if paths[..] == ["personal/.gitconfig"]),
            ),
            (
                |f| fs::remove_file(f.env.home.join(".gitconfig")).unwrap(),
                |err| matches!(err, Error::ChangedSincePlan(_)),
            ),
        ];
        for (n, (change, expected)) in changes.into_iter().enumerate() {
            let f = two_versions();
            let mut open = ctx(&f);
            let plan = open.plan_use_profile(&profile("work")).unwrap();
            change(&f);
            let before = everything(&f);

            let err = open.apply_use_profile(plan).unwrap_err();

            assert!(expected(&err), "{n}: {err:?}");
            assert_eq!(everything(&f), before);
        }
    }

    #[test]
    fn use_refuses_while_another_dotlens_is_working() {
        let f = two_versions();
        let mut ctx = ctx(&f);
        let plan = ctx.plan_use_profile(&profile("work")).unwrap();
        let _held = StateLock::acquire(&f.env, &ctx.state().repo.root_commit).unwrap();

        let err = ctx.apply_use_profile(plan).unwrap_err();

        assert!(matches!(err, Error::Locked { .. }), "{err:?}");
        assert_eq!(used(&f), ["personal"]);
    }

    // An open full screen would capture into the profile that was just left.
    #[test]
    fn a_context_from_before_a_switch_refuses_every_write_until_its_read_again() {
        let f = two_versions();
        let backup = {
            f.snapshot("personal/.gitconfig", "c\n");
            apply(&f).unwrap()
        };
        f.live(".gitconfig", "edited\n");
        let mut open = ctx(&f);
        let pick = |action| Pick {
            repo_path: "personal/.gitconfig".into(),
            action,
        };
        let capture = open.plan_capture(&[pick(Action::Capture)]).unwrap();
        let restore = open.plan_restore(&[]).unwrap();
        let untrack = open
            .plan_untrack(&HomePath::try_from("~/.zshrc".to_string()).unwrap())
            .unwrap();
        switch(&f, "work");
        let before = everything(&f);

        let text = "this machine's profiles changed since dotlens read them (now work); try again";
        for err in [
            open.apply_capture(capture).unwrap_err(),
            open.apply_restore(restore).unwrap_err(),
            open.apply_untrack(untrack).unwrap_err(),
            open.undo_restore(&backup).unwrap_err(),
            open.commit_manifest(MANIFEST, "Older").unwrap_err(),
        ] {
            assert_eq!(err.to_string(), text);
        }

        assert_eq!(everything(&f), before);
        open.refresh().unwrap();
        let plan = open.plan_capture(&[]).unwrap();
        open.apply_capture(plan).unwrap();
    }

    // The full screen reads everything again when a fetch ends, also with a plan open.
    #[test]
    fn a_plan_from_before_a_switch_is_refused_in_a_context_read_again_since() {
        let f = two_versions();
        f.live(".gitconfig", "edited\n");
        let mut open = ctx(&f);
        let pick = Pick {
            repo_path: "personal/.gitconfig".into(),
            action: Action::Capture,
        };
        let plan = open.plan_capture(&[pick]).unwrap();
        switch(&f, "work");
        open.refresh().unwrap();
        let before = everything(&f);

        let err = open.apply_capture(plan).unwrap_err();

        assert!(matches!(err, Error::ProfilesChanged(_)), "{err:?}");
        assert_eq!(everything(&f), before);
    }

    #[test]
    fn the_config_keeps_its_permissions_and_stays_a_link() {
        let f = Fixture::new(MANIFEST, &["personal"]);
        let path = MachineConfig::path(&f.env);
        let real: PathBuf = f.dir.path().join("elsewhere/config.toml");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::rename(&path, &real).unwrap();
        chmod(&real, 0o640);
        symlink(&real, &path).unwrap();

        switch(&f, "work");

        assert_eq!(fs::read_link(&path).unwrap(), real);
        let mode = fs::metadata(&real).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        assert_eq!(used(&f), ["work"]);
    }

    // Used again: a record counts only if the file here is still what it says

    /// `~/.zshrc`, which only `personal` tracks, synced as `a`; then `personal` is left, and used
    /// again after `meanwhile`.
    fn used_again(meanwhile: impl FnOnce(&Fixture)) -> Fixture {
        let f = Fixture::new(MANIFEST, &["personal"]);
        f.live(".zshrc", "a\n")
            .snapshot("personal/.zshrc", "a\n")
            .base("personal/.zshrc", Some("a\n"));
        switch(&f, "work");
        meanwhile(&f);
        switch(&f, "personal");
        f
    }

    #[test]
    fn a_file_nobody_changed_while_its_profile_wasnt_used_keeps_its_record() {
        let f = used_again(|_| {});

        assert_eq!(f.status()[".zshrc"], CLEAN);
        let record = record(&f, "personal/.zshrc").unwrap();
        assert_eq!(record.op, Op::Capture, "not recorded anew");
    }

    #[test]
    fn a_file_changed_only_there_while_its_profile_wasnt_used_is_changed_there() {
        let f = used_again(|f| {
            f.snapshot("personal/.zshrc", "pulled\n");
        });

        assert_eq!(f.status()[".zshrc"], THERE);
    }

    // Another profile may have written it, so capturing it by itself could put that one's
    // contents in this one.
    #[test]
    fn a_file_edited_while_its_profile_wasnt_used_is_asked_about() {
        let f = used_again(|f| {
            f.live(".zshrc", "edited\n");
        });
        assert_eq!(f.status()[".zshrc"], ASKED);

        let f = used_again(|f| chmod(&f.env.home.join(".zshrc"), 0o600));
        assert_eq!(
            f.status()[".zshrc"],
            State::Conflict {
                first_sync: true,
                mode_only: true,
                mergeable: false
            }
        );
    }

    #[test]
    fn a_file_deleted_while_its_profile_wasnt_used_isnt_a_deletion_to_capture() {
        let f = used_again(|f| fs::remove_file(f.env.home.join(".zshrc")).unwrap());

        assert_eq!(f.status()[".zshrc"], State::MissingHere);
    }

    #[test]
    fn a_file_made_while_its_profile_wasnt_used_loses_the_record_that_it_was_gone() {
        let f = Fixture::new(MANIFEST, &["work"]);
        f.base("personal/.zshrc", None).live(".zshrc", "new\n");

        switch(&f, "personal");

        assert_eq!(record(&f, "personal/.zshrc"), None);
        assert_eq!(f.status()[".zshrc"], State::Untracked);
    }

    #[test]
    fn a_file_that_cant_be_read_loses_its_record() {
        let f = used_again(|f| chmod(&f.env.home.join(".zshrc"), 0o000));

        assert_eq!(record(&f, "personal/.zshrc"), None);
    }

    #[test]
    fn a_file_that_changed_the_same_way_on_both_sides_is_recorded_again() {
        let f = used_again(|f| {
            f.live(".zshrc", "same\n")
                .snapshot("personal/.zshrc", "same\n");
        });

        assert_eq!(f.status()[".zshrc"], CLEAN);
        assert_eq!(record(&f, "personal/.zshrc").unwrap().op, Op::Adopt);
    }

    // Remove

    #[test]
    fn remove_takes_everything_of_the_profile_in_one_commit_and_nothing_in_home() {
        let f = to_copy();
        let (before, files) = (manifest_text(&f), git(&f.repo, &["ls-files"]));
        ctx(&f).add_profile(&profile("work"), true).unwrap();
        f.base("work/.npmrc", Some("x\n"));

        let removed = remove(&f, "work");

        let tracked: Vec<String> = removed.targets.iter().map(ToString::to_string).collect();
        assert_eq!(tracked, ["~/.npmrc", "~/.claude"]);
        assert_eq!((removed.files, removed.left.len()), (4, 0));
        assert_eq!(manifest_text(&f), before);
        assert_eq!(git(&f.repo, &["ls-files"]), files);
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
        assert!(!f.repo.join("work").exists());
        let subject = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(subject.trim(), "Remove profile work");
        assert!(f.trailers().contains("Machine-Id: "), "{}", f.trailers());
        assert_eq!(f.read_live(".npmrc").as_deref(), Some("x\n"));
        let records = ctx(&f).state().entries.clone();
        assert!(records.keys().all(|path| path.starts_with("personal/")));
        assert_eq!(records.len(), 4);
    }

    #[test]
    fn remove_leaves_files_no_entry_takes_and_names_them() {
        let manifest = FOLDERS.to_string() + "ignore = [\"/ignored\"]\n";
        let f = Fixture::new(&manifest, &["personal"]);
        f.snapshot("work/notes", "x\n")
            .snapshot("work/.config/app/ignored", "x\n")
            .snapshot("work/.config/app/a", "x\n");

        let removed = remove(&f, "work");

        assert_eq!(removed.files, 1);
        assert_eq!(removed.left, ["work/.config/app/ignored", "work/notes"]);
        assert!(f.repo.join("work/notes").exists());
        assert!(!f.repo.join("work/.config/app/a").exists());
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    }

    #[test]
    fn remove_refuses_a_profile_thats_used_here_isnt_there_or_has_uncommitted_files() {
        let f = Fixture::new(MANIFEST, &["personal"]);
        refused(
            &f,
            "this machine uses profile `personal`; switch to another one first, with `dotlens profile use <name>`",
            |ctx| ctx.plan_remove_profile(&profile("personal")),
        );
        refused(
            &f,
            "dotlens.toml has no profile `wrok`; it has personal, work",
            |ctx| ctx.plan_remove_profile(&profile("wrok")),
        );
        f.snapshot_uncommitted("work/.gitconfig", "x\n");
        refused(
            &f,
            "the data repo has uncommitted changes in work/.gitconfig; commit or discard them first",
            |ctx| ctx.plan_remove_profile(&profile("work")),
        );
    }

    #[test]
    fn remove_refuses_what_changed_since_the_plan() {
        let f = two_versions();
        let mut open = ctx(&f);
        let plan = open.plan_remove_profile(&profile("work")).unwrap();
        f.snapshot("work/.gitconfig", "newer\n");
        let err = open.apply_remove_profile(plan).unwrap_err();
        assert!(matches!(err, Error::RepoMovedSincePlan { .. }), "{err:?}");

        open.refresh().unwrap();
        let plan = open.plan_remove_profile(&profile("work")).unwrap();
        switch(&f, "work");
        let err = open.apply_remove_profile(plan).unwrap_err();
        assert!(matches!(err, Error::ProfilesChanged(_)), "{err:?}");
    }
}
