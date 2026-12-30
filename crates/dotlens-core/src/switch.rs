//! Switching this machine from one profile to another.
//!
//! A switch changes the profile in this machine's config, and nothing in home. After it, status
//! compares home with the new profile, and `dotlens apply` finishes the switch. For a file the new
//! profile tracks, status then says:
//!
//! | The file here                                             | Status    |
//! | --------------------------------------------------------- | --------- |
//! | the new profile has no copy of it                         | new here  |
//! | equals the new profile's copy                             | in sync   |
//! | is missing                                                | to apply  |
//! | differs, and is as last synced here, under either profile | to apply  |
//! | differs, and was edited since or never synced             | to choose |
//!
//! The exceptions are at `record_unedited` (an unedited file to delete) and at
//! `drop_mismatched_records` (a new profile this machine already used, beside others).
//!
//! Status goes by the sync records: what each file held when this machine last synced it, kept for
//! each profile. So the switch works by setting the records right, in three steps:
//!
//! 1. Record the files that match the old profile and have no record yet.
//! 2. Drop each record of the new profile that isn't what's here now. Another profile may have
//!    written the file since.
//! 3. With the new profile in the config, record each file nobody edited under the old one as last
//!    synced under the new one.
//!
//! The plan takes the same steps on a copy, to say beforehand what status will.

use std::collections::BTreeSet;
use std::path::Path;

use crate::compare::State;
use crate::content::read_live;
use crate::context::{Basis, Context, FileStatus, Status, taken_by};
use crate::machine::MachineConfig;
use crate::manifest::{Entry, Manifest};
use crate::paths::{HomePath, ProfileName};
use crate::profiles::renamed;
use crate::state::{Op, StateLock, SyncState};
use crate::view::{NotTaken, UseProfileView, default_restore};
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

impl Context {
    /// What switching this machine to the profile changes, whatever it uses now. Reads only. Also
    /// for a context from [`Context::load_unchecked`]: a switch repairs a config that names a
    /// missing profile, or two that overlap.
    pub fn plan_use_profile(&self, name: &ProfileName) -> Result<UseProfilePlan> {
        self.manifest.check_has(name)?;
        let from = &self.config.profiles;
        if from.as_slice() == std::slice::from_ref(name) {
            return Err(Error::ProfileAlreadyUsed(name.clone()));
        }
        let stops: BTreeSet<&ProfileName> = from.iter().filter(|used| *used != name).collect();
        let (files, unchecked) = self.files_in_use();
        let uncaptured = self.uncaptured(name, &files)?;
        let (after, to_apply_unknown) = match self.status_after_switch(name) {
            Ok(status) => (status.files, None),
            Err(err) => (Vec::new(), Some(err.to_string())),
        };
        let to_apply = after.iter().filter(|file| default_restore(file).is_some());
        let to_choose = after
            .iter()
            .filter(|file| matches!(file.state, State::Conflict { .. }));
        Ok(UseProfilePlan {
            basis: self.basis()?,
            manifest: self.manifest.clone(),
            view: UseProfileView {
                profile: name.clone(),
                stops: stops.into_iter().cloned().collect(),
                no_longer_synced: self.no_longer_synced(name, &files),
                uncaptured,
                unchecked,
                to_apply: to_apply.cloned().collect(),
                to_choose: to_choose.map(|file| file.path.clone()).collect(),
                left_behind: left_behind(&files, &after),
                to_apply_unknown,
            },
            files,
        })
    }

    /// Every file of the profiles in the config, and why some of them, or all, couldn't be checked
    /// for changes.
    fn files_in_use(&self) -> (Vec<FileStatus>, Vec<String>) {
        let mut problems = self.config.profile_problems(&self.manifest);
        problems.retain(|problem| !matches!(problem, Problem::ProfileListedTwice(_)));
        let mut unchecked: Vec<String> = problems.iter().map(ToString::to_string).collect();
        let status = match self.profiles_overlap() {
            // With two copies of one file to compare with, nothing says what changed here.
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

    /// Which of `files` have a change here that isn't captured in the profile that stops. A new
    /// file doesn't count when `name` has the same copy: it's here from the last time this machine
    /// used `name`.
    fn uncaptured(&self, name: &ProfileName, files: &[FileStatus]) -> Result<Vec<FileStatus>> {
        let mut uncaptured = Vec::new();
        for file in files.iter().filter(|file| file.profile != *name) {
            let at_stake = match file.state {
                State::ChangedHere { .. } | State::DeletedHere | State::Conflict { .. } => true,
                State::Untracked => {
                    let path = format!("{name}/{}", file.path.relative());
                    let copy = self.read_snapshot(&path)?.state();
                    copy.map(|state| self.stored_state(&path, state)) != file.live
                }
                _ => false,
            };
            if at_stake {
                uncaptured.push(file.clone());
            }
        }
        Ok(uncaptured)
    }

    /// What status will say once this machine uses `name`. It takes the steps of
    /// [`Context::apply_use_profile`] on a copy of what's loaded, and saves nothing.
    fn status_after_switch(&self, name: &ProfileName) -> Result<Status> {
        let mut after = self.with_home(&self.env.home);
        let _ = after.record_matches_before_switch();
        after.drop_mismatched_records(name);
        after.config.profiles = vec![name.clone()];
        after.records_after_switch(name, &self.config.profiles)?;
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

    /// What the other profiles in the config track and `name` doesn't. `files` are theirs.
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
            let takes_some = new.iter().any(near);
            if !takes_some || !files.is_empty() {
                all.push(NotTaken {
                    target: target.clone(),
                    files: if takes_some { files } else { Vec::new() },
                });
            }
        }
        all
    }

    /// Makes the profile the only one this machine uses. Writes nothing in home: status then says
    /// what differs. Refuses if the config, the repo or a tracked file changed since the plan.
    ///
    /// `Some` is why the switch couldn't be recorded, once the profile is in use: status may then
    /// ask about files the plan said an apply would write. No later command records it.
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

        // An error here doesn't stop the switch: status asks about a match with no record.
        let _ = self.change_records(&lock, Context::record_matches_before_switch);
        // This has to be saved before the config. With `name` in use and its old records still
        // there, another profile's contents would read as a change made here, and a plain capture
        // would put them in `name`.
        self.change_records(&lock, |ctx| {
            ctx.drop_mismatched_records(name);
            Ok(())
        })?;
        MachineConfig::save_profile(&self.env, &lock, name)?;
        *self = Context::load_unchecked(self.env.clone())?;
        // If dotlens is killed before these are saved, status asks about the files it would have
        // called ready to apply.
        let recorded = self.change_records(&lock, |ctx| {
            ctx.records_after_switch(name, &plan.basis.profiles)
        });
        Ok(recorded.err())
    }

    /// Step 1: records the files that match the profiles used until now.
    ///
    /// It does nothing while something is wrong with those profiles. One may be gone from
    /// `dotlens.toml`: recording matches would drop its records, and step 3 needs them.
    fn record_matches_before_switch(&mut self) -> Result<()> {
        match self.check_profiles() {
            Ok(()) => self.record_loaded_matches(),
            Err(_) => Ok(()),
        }
    }

    /// Step 2: drops the records of `name` that [`Context::without_mismatched`] leaves out.
    ///
    /// They all stay when this machine has been using `name`, beside other profiles: a file that
    /// differs from its record was edited here. When two of those profiles track the same path,
    /// that isn't certain, since the other one may have written the file.
    fn drop_mismatched_records(&mut self, name: &ProfileName) {
        if !self.config.profiles.contains(name) || self.profiles_overlap() {
            self.state = self.without_mismatched(name);
        }
    }

    /// The sync records without the mismatched ones of `name`: the file here isn't what the record
    /// says, or can't be read. While this machine didn't use `name`, an apply of another profile
    /// may have written or deleted the file. Compared with the old record, that would read as a
    /// change made here, and a plain capture would put it in `name`.
    fn without_mismatched(&self, name: &ProfileName) -> SyncState {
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

    /// Step 3, once the config has `name` in place of the `old` profiles: records the unedited
    /// files, then the ones that match `name` already.
    fn records_after_switch(&mut self, name: &ProfileName, old: &[ProfileName]) -> Result<()> {
        self.record_unedited(name, old)?;
        self.record_loaded_matches()
    }

    /// Finds the files that are still as this machine last synced them under one of the `old`
    /// profiles, and records the same contents as last synced under `name`. The person edited none
    /// of them, so where `name` has other contents, status says the file changed in the data repo,
    /// and it's ready to apply.
    ///
    /// Only the records of the `old` profiles count, not their files in the data repo: those may
    /// have changed since, or be gone.
    ///
    /// A file `name` has nothing in place of gets no record: with one, status would say it was
    /// deleted in the data repo, and an apply would delete it. That's only right for a file in the
    /// way, where `name` has a folder for a file or a file for a folder, and for one `name` had when
    /// this machine last synced it, whose record is already there.
    fn record_unedited(&mut self, name: &ProfileName, old: &[ProfileName]) -> Result<()> {
        // Each file's path in `name`'s folder, and what the file here holds.
        let mut unedited = Vec::new();
        for (repo_path, record) in &self.state.entries {
            let path = old.iter().find_map(|from| renamed(repo_path, from, name));
            let (Some(path), Some(synced)) = (path, &record.state) else {
                continue;
            };
            let relative = &path[name.as_str().len() + 1..];
            let here = read_live(&self.env.home.join(relative));
            if here.is_ok_and(|here| here.state().as_ref() == Some(synced)) {
                unedited.push((path, synced.clone()));
            }
        }
        let committed = self.committed_under(&format!("{name}/"))?;
        let committed: BTreeSet<&str> = committed.iter().map(String::as_str).collect();
        let mut state = self.state.clone();
        // A record names the commit a merge takes its base from, and here no commit has these
        // contents under `name`. The root commit makes a merge find no base: `init` makes that
        // commit before any file is captured. This version also checks what the commit holds, but
        // 0.1.0 doesn't, and in a repo made by hand, where the root commit may hold files, it can
        // take one of those as the base.
        let (root, at) = (&self.state.repo.root_commit, self.env.clock.now());
        let paths: Vec<&str> = unedited.iter().map(|(path, _)| path.as_str()).collect();
        let stored = git::stored_names(&self.env, &self.repo, &paths)?;
        for ((path, here), stored) in unedited.iter().zip(&stored) {
            let snapshot = self.read_snapshot(path)?.state();
            let same = snapshot.map(|s| self.stored_state(path, s)).as_ref() == Some(here);
            if !same && !state.entries.contains_key(path) && has_in_place(&committed, stored) {
                state.record(path, Some(here.clone()), root, Op::Adopt, at);
            }
        }
        self.state = state;
        Ok(())
    }

    /// Drops the mismatched records of `name` on a machine that's being set up, which may have
    /// been set up before. With nothing to drop, it takes no lock and writes nothing.
    pub(crate) fn forget_mismatched_records(&mut self, name: &ProfileName) -> Result<()> {
        if self.without_mismatched(name) == self.state {
            return Ok(());
        }
        let lock = StateLock::acquire(&self.env, &self.state.repo.root_commit)?;
        self.refresh()?;
        self.change_records(&lock, |ctx| {
            ctx.state = ctx.without_mismatched(name);
            Ok(())
        })
    }
}

/// The files the old profiles had a copy of, by `before`, and that are new here in `after`: the
/// new profile takes them and has no copy.
fn left_behind(before: &[FileStatus], after: &[FileStatus]) -> Vec<HomePath> {
    let had = before.iter().filter(|file| file.snapshot.is_some());
    let had: BTreeSet<&str> = had.map(|file| file.path.relative()).collect();
    let new = after.iter().filter(|file| file.state == State::Untracked);
    new.filter(|file| had.contains(file.path.relative()))
        .map(|file| file.path.clone())
        .collect()
}

/// Whether the data repo has something where `path` goes: a file at `path`, a file where `path`
/// needs a folder, or a folder of files at `path`.
fn has_in_place(committed: &BTreeSet<&str>, path: &str) -> bool {
    let mut at_or_above = Path::new(path).ancestors().filter_map(Path::to_str);
    let folder = format!("{path}/");
    let mut from_folder = committed.range(folder.as_str()..);
    at_or_above.any(|above| committed.contains(above))
        || from_folder
            .next()
            .is_some_and(|file| file.starts_with(&folder))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    use super::*;
    use crate::capture::Pick;
    use crate::compare::Action;
    use crate::context::tests::{Fixture, chmod, while_read_only, write};
    use crate::git::tests::{git, git_failing_on};
    use crate::profiles::tests::{
        CLEAN, FOLDERS, MANIFEST, ctx, everything, head, manifest_text, profile, refused, sync,
        two_versions, used,
    };
    use crate::restore::MergeTool;
    use crate::state::Record;

    const HERE: State = State::ChangedHere { mode_only: false };
    const THERE: State = State::ChangedThere { mode_only: false };
    /// Differs from the data repo with nothing to say who changed it: the person is asked.
    const ASKED: State = State::Conflict {
        first_sync: true,
        mode_only: false,
        mergeable: true,
    };

    /// Switches to `name`, and checks that the plan said what status says after it.
    #[track_caller]
    pub(crate) fn switch(f: &Fixture, name: &str) {
        let mut ctx = ctx(f);
        let plan = ctx.plan_use_profile(&profile(name)).unwrap();
        let said = plan.view().clone();
        let unrecorded = ctx.apply_use_profile(plan).unwrap();
        assert!(
            unrecorded.is_none(),
            "the switch to {name} wasn't recorded: {unrecorded:?}"
        );
        let mut status = match ctx.status() {
            Ok(status) => status,
            Err(err) => {
                assert_eq!(
                    said.to_apply_unknown,
                    Some(err.to_string()),
                    "status fails after the switch to {name}, and the plan didn't say why"
                );
                return;
            }
        };
        assert_eq!(
            said.to_apply_unknown, None,
            "status works after the switch to {name}, and the plan said it can't tell"
        );
        let asked = status.files.iter();
        let asked = asked.filter(|file| matches!(file.state, State::Conflict { .. }));
        let asked: Vec<_> = asked.map(|file| file.path.clone()).collect();
        assert_eq!(
            said.to_choose, asked,
            "the plan's to_choose differs from status after the switch to {name}"
        );
        status.files.retain(|file| default_restore(file).is_some());
        assert_eq!(
            said.to_apply, status.files,
            "the plan's to_apply differs from status after the switch to {name}"
        );
    }

    #[track_caller]
    fn view(f: &Fixture, name: &str) -> UseProfileView {
        let plan = ctx(f).plan_use_profile(&profile(name)).unwrap();
        plan.view().clone()
    }

    /// Applies everything a plain `apply` takes.
    #[track_caller]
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

    fn use_by_hand(f: &Fixture, profiles: &[&str]) {
        let mut config = MachineConfig::load(&f.env).unwrap();
        config.profiles = profiles.iter().map(|name| profile(name)).collect();
        config.save(&f.env).unwrap();
    }

    fn record(f: &Fixture, repo_path: &str) -> Option<Record> {
        ctx(f).state().entries.get(repo_path).cloned()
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
                config.replace(r#"["personal"]"#, r#"["work"]"#),
                "from {before}"
            );
            let here = f.read_live(".gitconfig");
            assert_eq!(here.as_deref(), Some("a\n"), "from {before}");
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
    fn a_switch_that_cant_be_tried_out_says_why_it_cant_say_what_an_apply_will_write() {
        let mut f = two_versions();
        // Asked for what `work` has in place of the files here.
        f.env.git = git_failing_on(f.dir.path(), "*'HEAD -- work/'");

        let view = view(&f, "work");

        let why = view.to_apply_unknown.unwrap();
        assert!(why.contains("refused"), "{why}");
        assert_eq!((view.to_apply, view.to_choose), (vec![], vec![]));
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

    // The profile's entries are gone with it. Only the record still says what was synced here.
    #[test]
    fn a_file_edited_since_its_profile_was_removed_is_asked_about() {
        for (here, state) in [("a\n", THERE), ("edited\n", ASKED)] {
            let f = two_versions();
            let text = manifest_text(&f).replace("personal", "renamed");
            f.snapshot("dotlens.toml", &text);
            f.live(".gitconfig", here);

            switch(&f, "work");

            assert_eq!(f.status()[".gitconfig"], state, "{here:?} here");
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

    // The old profile's copy matches the file, but it isn't committed, so an edit could undo it.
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

    // With a record in `work`, status would say `a` was deleted there, and an apply would delete it.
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

    // Synced under `work` earlier, and nobody edited the file here since.
    #[test]
    fn a_file_the_new_profile_deleted_since_it_was_used_here_is_to_delete() {
        let f = Fixture::new(FOLDERS, &["work"]);
        f.live(".config/app/a", "a\n")
            .snapshot("work/.config/app/a", "a\n");
        sync(&f);
        switch(&f, "personal");
        fs::remove_file(f.repo.join("work/.config/app/a")).unwrap();
        git(&f.repo, &["commit", "-qam", "Deleted on another machine"]);

        switch(&f, "work");

        assert_eq!(f.status()[".config/app/a"], State::DeletedThere);
    }

    // The machine used `work` before, and the file is still here from then.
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

    // An apply deletes what's in the way of the new profile's files first, or it could write none.
    // The file or link in the way is recorded, so that it's one of the changes to apply.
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
            assert_eq!(
                (app.is_symlink(), app.is_file()),
                (link, !link),
                "link: {link}"
            );

            switch(&f, "work");
            apply(&f);
            let inside = f.read_live(".config/app/a");
            assert_eq!(inside.as_deref(), Some("a\n"), "link: {link}");
            let status = f.status();
            assert!(
                status.values().all(|state| *state == CLEAN),
                "link: {link}, {status:?}"
            );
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

    // However the record came to be there, by hand for one.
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

    // Git on a Mac lists the name with the accent as one character, whatever the name here has.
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

    // Compared with the record of `work`, the older contents would read as a change made here, for
    // a plain capture to put in `work`.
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

    // With no record of the match, status couldn't tell which side changed.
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
            assert_eq!(
                view.unchecked.len(),
                1,
                "{profiles:?}: {:?}",
                view.unchecked
            );
            assert!(
                view.unchecked[0].starts_with(unchecked),
                "{profiles:?}: {:?}",
                view.unchecked
            );
            switch(&f, "work");

            let loaded = Context::load(f.env.clone());
            assert!(loaded.is_ok(), "{profiles:?}: {loaded:?}");
            assert_eq!(used(&f), ["work"], "{profiles:?}");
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
        let changes: [(&str, Change, Refusal); 5] = [
            (
                "the config",
                |f| use_by_hand(f, &["personal", "work"]),
                |err| matches!(err, Error::ProfilesChanged(_)),
            ),
            (
                "a commit",
                |f| {
                    f.snapshot("work/.gitconfig", "newer\n");
                },
                |err| matches!(err, Error::RepoMovedSincePlan { .. }),
            ),
            (
                "dotlens.toml, not committed",
                |f| {
                    let edited = MANIFEST.replacen("~/.zshrc", "~/.bashrc", 1);
                    f.snapshot_uncommitted("dotlens.toml", &edited);
                },
                |err| matches!(err, Error::ManifestChanged(_)),
            ),
            (
                "a file edited",
                |f| {
                    f.live(".gitconfig", "edited since\n");
                },
                |err| matches!(err, Error::ChangedSincePlan(paths) if paths[..] == ["personal/.gitconfig"]),
            ),
            (
                "a file deleted",
                |f| fs::remove_file(f.env.home.join(".gitconfig")).unwrap(),
                |err| matches!(err, Error::ChangedSincePlan(_)),
            ),
        ];
        for (what, change, expected) in changes {
            let f = two_versions();
            let mut open = ctx(&f);
            let plan = open.plan_use_profile(&profile("work")).unwrap();
            change(&f);
            let before = everything(&f);

            let err = open.apply_use_profile(plan).unwrap_err();

            assert!(expected(&err), "{what}: {err:?}");
            assert_eq!(everything(&f), before, "{what}");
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
        for (write, err) in [
            ("capture", open.apply_capture(capture).unwrap_err()),
            ("restore", open.apply_restore(restore).unwrap_err()),
            ("untrack", open.apply_untrack(untrack).unwrap_err()),
            ("undo", open.undo_restore(&backup).unwrap_err()),
            (
                "dotlens.toml",
                open.commit_manifest(MANIFEST, "Older").unwrap_err(),
            ),
        ] {
            assert_eq!(err.to_string(), text, "{write}");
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
    #[track_caller]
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

    // Another profile may have written the file, and a plain capture would put that profile's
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

    // What's saved, and when

    /// What the sync state file says, as it is on disk.
    fn saved(f: &Fixture) -> String {
        let root = ctx(f).state().repo.root_commit.clone();
        fs::read_to_string(SyncState::path(&f.env, &root).unwrap()).unwrap()
    }

    /// `personal` in use, with one record of each kind that a switch to `work` changes: `gone` is
    /// tracked by nothing, `match` has no record yet, and `work`'s of `old` isn't what's here.
    fn each_kind_of_record() -> Fixture {
        let f = Fixture::new(FOLDERS, &["personal"]);
        f.base("personal/gone", Some("x\n"))
            .base("work/.config/app/old", Some("older\n"));
        for name in ["match", "old"] {
            f.live(&format!(".config/app/{name}"), "a\n")
                .snapshot(&format!("personal/.config/app/{name}"), "a\n")
                .snapshot(&format!("work/.config/app/{name}"), "b\n");
        }
        f
    }

    #[test]
    fn a_plan_writes_no_record_and_needs_no_lock() {
        let f = each_kind_of_record();
        let before = saved(&f);
        let held = StateLock::acquire(&f.env, &ctx(&f).state().repo.root_commit).unwrap();

        let planned = view(&f, "work").to_apply;

        assert_eq!(planned.len(), 2, "it tried the changes out: {planned:?}");
        assert_eq!(saved(&f), before);
        drop(held);
        switch(&f, "work");
        let records = ctx(&f).state().entries.clone();
        let app = |profile: &str, name: &str| format!("{profile}/.config/app/{name}");
        assert_eq!(
            records.into_keys().collect::<Vec<_>>(),
            [
                app("personal", "match"),
                app("personal", "old"),
                app("work", "match"),
                app("work", "old"),
            ]
        );
        assert_eq!(f.status()[".config/app/old"], THERE);
    }

    #[test]
    fn whats_recorded_before_an_error_is_saved() {
        let mut f = each_kind_of_record();
        // In sync with `work`: a match to record once it's used.
        f.live(".config/app/same", "s\n")
            .snapshot("personal/.config/app/same", "s\n")
            .snapshot("work/.config/app/same", "s\n")
            .base("personal/.config/app/match", Some("a\n"));
        // Asked for which matches are committed: the last thing before they're recorded.
        f.env.git = git_failing_on(f.dir.path(), "*'--name-only HEAD'");
        let mut ctx = ctx(&f);
        let plan = ctx.plan_use_profile(&profile("work")).unwrap();

        let unrecorded = ctx.apply_use_profile(plan).unwrap();

        assert!(
            matches!(unrecorded, Some(Error::Git { .. })),
            "{unrecorded:?}"
        );
        let paths: Vec<_> = ctx.state().entries.keys().collect();
        assert_eq!(
            paths,
            ["personal/.config/app/match", "work/.config/app/match"]
        );
        assert_eq!(Context::load(f.env.clone()).unwrap().state(), ctx.state());
    }

    #[test]
    fn a_switch_whose_records_cant_be_saved_asks_about_what_it_would_apply() {
        // With a match to record first, or not.
        for synced in [true, false] {
            let f = two_versions();
            if !synced {
                f.live(".zshrc", "z\n").snapshot("personal/.zshrc", "z\n");
            }
            let mut ctx = ctx(&f);
            let plan = ctx.plan_use_profile(&profile("work")).unwrap();

            let applied = while_read_only(&f.env.state_dir, || ctx.apply_use_profile(plan));

            let unrecorded = applied.unwrap();
            assert!(
                matches!(unrecorded, Some(Error::Write { .. })),
                "synced: {synced}, {unrecorded:?}"
            );
            assert_eq!(used(&f), ["work"], "synced: {synced}");
            assert_eq!(f.status()[".gitconfig"], ASKED, "synced: {synced}");
            let on_disk = Context::load(f.env.clone()).unwrap();
            assert_eq!(on_disk.state(), ctx.state(), "synced: {synced}");
        }
    }

    // Kept, `work`'s old record would make `personal`'s contents a change to capture into `work`.
    #[test]
    fn a_switch_that_cant_drop_an_old_record_is_refused() {
        let f = two_versions();
        f.base("work/.gitconfig", Some("b\n"));
        let before = (everything(&f), saved(&f));
        let mut ctx = ctx(&f);
        let plan = ctx.plan_use_profile(&profile("work")).unwrap();

        let applied = while_read_only(&f.env.state_dir, || ctx.apply_use_profile(plan));

        let err = applied.unwrap_err();
        assert!(matches!(err, Error::Write { .. }), "{err:?}");
        assert_eq!((everything(&f), saved(&f)), before);
        assert_eq!(Context::load(f.env.clone()).unwrap().state(), ctx.state());
    }

    // As when the process dies there: the profile in use changes only once no old record is left.
    #[test]
    fn old_records_are_dropped_before_the_config_is_written() {
        let f = two_versions();
        f.base("work/.gitconfig", Some("b\n"));
        let before = everything(&f);
        let mut open = ctx(&f);
        let plan = open.plan_use_profile(&profile("work")).unwrap();

        let applied = while_read_only(&f.env.config_dir, || open.apply_use_profile(plan));

        let err = applied.unwrap_err();
        assert!(matches!(err, Error::Write { .. }), "{err:?}");
        assert_eq!(everything(&f), before);
        assert_eq!(record(&f, "work/.gitconfig"), None);
        assert_eq!(f.status()[".gitconfig"], CLEAN);
        switch(&f, "work");
        assert_eq!(f.status()[".gitconfig"], THERE);
    }
}
