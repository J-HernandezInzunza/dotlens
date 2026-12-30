//! Profiles: adding and removing them in the data repo.

use std::collections::BTreeSet;

use crate::commit::Change;
use crate::content::{Content, clear_empty_folder};
use crate::context::{Basis, Context, taken_by};
use crate::error::names;
use crate::manifest::{
    AllowedSecret, Entry, MANIFEST_FILE, Manifest, edited, edited_text, push_allowed, push_entry,
    push_profile, remove_allowed, remove_entry, remove_profile, with_modes,
};
use crate::paths::{Mode, ProfileName};
use crate::track::has_files;
use crate::view::RemoveProfileView;
use crate::{Error, Result, git};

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

    /// Repeats in `text` everything `self.manifest` says about the profile `from`, for the profile
    /// `to`. `text` is a manifest that has `to` already.
    fn with_copy(&self, text: &str, from: &ProfileName, to: &ProfileName) -> Result<String> {
        let path = Manifest::path(&self.repo);
        let modes = self.manifest.modes.iter();
        let modes: Vec<(String, Option<Mode>)> = modes
            .filter_map(|(file, mode)| Some((renamed(file, from, to)?, Some(*mode))))
            .collect();
        let modes: Vec<_> = modes.iter().map(|(file, m)| (file.as_str(), *m)).collect();
        let text = edited_text(&path, text, |doc| {
            for entry in self.manifest.entries.iter().filter(|e| e.profile == *from) {
                // With nothing captured yet, a folder is known by what's in home, or by the entry's
                // lists, which only a folder has.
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
        // The files are gone and their folders are left. A folder that still has a file stays.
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
}

/// Where a file in the folder of the profile `from` goes in the folder of `to`; `None` for a file
/// of any other profile.
pub(crate) fn renamed(file: &str, from: &ProfileName, to: &ProfileName) -> Option<String> {
    let relative = file.strip_prefix(from.as_str())?.strip_prefix('/')?;
    Some(format!("{to}/{relative}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::compare::State;
    use crate::context::tests::{Fixture, chmod, write};
    use crate::git::tests::git;
    use crate::machine::MachineConfig;
    use crate::switch::tests::switch;

    pub(crate) const MANIFEST: &str = r#"version = 1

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
    pub(crate) const FOLDERS: &str = r#"version = 1
[profiles.personal]
[profiles.work]
[[entry]]
profile = "personal"
target = "~/.config/app"
[[entry]]
profile = "work"
target = "~/.config/app"
"#;

    pub(crate) const CLEAN: State = State::Clean { record_base: false };

    pub(crate) fn profile(name: &str) -> ProfileName {
        ProfileName::try_from(name.to_string()).unwrap()
    }

    #[track_caller]
    pub(crate) fn ctx(f: &Fixture) -> Context {
        Context::load_unchecked(f.env.clone()).unwrap()
    }

    #[track_caller]
    fn remove(f: &Fixture, name: &str) -> RemoveProfileView {
        let mut ctx = ctx(f);
        let plan = ctx.plan_remove_profile(&profile(name)).unwrap();
        let view = plan.view().clone();
        ctx.apply_remove_profile(plan).unwrap();
        view
    }

    /// Records what matches, as a pull does.
    #[track_caller]
    pub(crate) fn sync(f: &Fixture) {
        ctx(f).record_matching().unwrap();
    }

    pub(crate) fn used(f: &Fixture) -> Vec<String> {
        let config = MachineConfig::load(&f.env).unwrap();
        config.profiles.iter().map(ToString::to_string).collect()
    }

    pub(crate) fn head(f: &Fixture) -> String {
        git(&f.repo, &["rev-parse", "HEAD"]).trim().to_string()
    }

    pub(crate) fn manifest_text(f: &Fixture) -> String {
        fs::read_to_string(f.repo.join("dotlens.toml")).unwrap()
    }

    /// Everything a refused command must leave alone.
    pub(crate) fn everything(f: &Fixture) -> (String, String, String, String) {
        (
            fs::read_to_string(MachineConfig::path(&f.env)).unwrap(),
            manifest_text(f),
            head(f),
            git(&f.repo, &["status", "--porcelain"]),
        )
    }

    /// Runs `change`, which must be refused with `text` and change nothing.
    #[track_caller]
    pub(crate) fn refused<T: std::fmt::Debug>(
        f: &Fixture,
        text: &str,
        change: impl FnOnce(&mut Context) -> Result<T>,
    ) {
        let before = everything(f);
        let err = change(&mut ctx(f)).unwrap_err();
        assert_eq!(err.to_string(), text);
        assert_eq!(everything(f), before, "refused, and changed something");
    }

    /// `~/.gitconfig` in sync with `personal` as `a`, and `b` in `work`.
    pub(crate) fn two_versions() -> Fixture {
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
                format!("version = 1\n{profiles}").trim_end(),
                "{profiles}"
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
