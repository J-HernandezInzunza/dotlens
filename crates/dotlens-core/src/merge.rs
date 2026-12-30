//! Merging a file changed on both sides in one step: the merge result is written here, after a
//! backup, and captured into the data repo in one commit. Push stays separate. Plan first, then
//! apply. Producing the result (git, then a merge tool) is [`Context::merge`].

use crate::backup::{self, BackupEntry, BackupKind};
use crate::capture::{Adopt, LeftOut, Warning, adopts, file_count};
use crate::commit::Change;
use crate::compare::{Action, FileState};
use crate::content::{Content, Write, read_live, write_contents};
use crate::context::Context;
use crate::manifest::{MANIFEST_FILE, edited_modes};
use crate::paths::{HomePath, Mode};
use crate::restore::Merged;
use crate::scan::sha256_hex;
use crate::state::Op;
use crate::{Error, Result};

/// What a merge will write and commit, for the frontend to show before applying. Read-only
/// outside the engine.
#[derive(Debug, Clone)]
pub struct MergePlan {
    /// The repo's HEAD when planned; apply refuses if it moved.
    head: String,
    items: Vec<MergeItem>,
    left_out: Vec<LeftOut>,
    adopt: Vec<Adopt>,
    message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeItem {
    pub path: HomePath,
    pub repo_path: String,
    /// What's live now; apply refuses if it changed.
    pub live: FileState,
    /// The snapshot as planned; apply refuses if it changed.
    pub snapshot: FileState,
    /// The merge result as written here and captured.
    pub write: FileState,
    pub warnings: Vec<Warning>,
    pub(crate) content: Vec<u8>,
    pub(crate) mode_edit: Option<Option<Mode>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeOutcome {
    /// The backup holding what was replaced here.
    pub backup: String,
    /// `None` when every result was left out of the capture.
    pub commit: Option<String>,
    pub merged: Vec<String>,
}

impl MergePlan {
    pub fn items(&self) -> &[MergeItem] {
        &self.items
    }

    /// Results written here but not captured, and why: they wait in Capture.
    pub fn left_out(&self) -> &[LeftOut] {
        &self.left_out
    }

    pub fn adopt(&self) -> &[Adopt] {
        &self.adopt
    }

    /// The commit's message; see [`MergePlan::commits`].
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Whether apply commits: some result is captured, not left out and not already the data
    /// repo's version.
    pub fn commits(&self) -> bool {
        !self.captured().is_empty()
    }
}

/// Points apply stops at in tests, to show a crash leaves a usable backup and a state status
/// can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    AfterBackup,
    AfterCommit,
}

impl Context {
    /// Checks each merge result against status and builds what apply will write and commit.
    /// Reads only. A result whose file changed since it was merged is refused; one the capture
    /// checks leave out (a secret, over the size limit) is still written here, and then waits in
    /// Capture like any change here.
    pub fn plan_merge(&self, merged: &[Merged]) -> Result<MergePlan> {
        let paths: Vec<&str> = merged.iter().map(|m| m.repo_path.as_str()).collect();
        self.check_repo_ready(&paths)?;
        let status = self.status()?;
        let head = self.head()?;

        let mut items = Vec::new();
        let mut left_out = Vec::new();
        for result in merged {
            let file = status
                .files
                .iter()
                .find(|file| file.repo_path == result.repo_path)
                .ok_or_else(|| Error::NotInStatus(result.repo_path.clone()))?;
            if !file.state.actions().contains(&Action::Merge) {
                return Err(Error::NotOffered {
                    repo_path: result.repo_path.clone(),
                    action: Action::Merge,
                    state: file.state,
                });
            }
            let (Some(live), Some(snapshot)) = (&file.live, &file.snapshot) else {
                unreachable!("a mergeable file exists on both sides");
            };
            if *live != result.live || *snapshot != result.snapshot {
                return Err(Error::ChangedSincePlan(vec![result.repo_path.clone()]));
            }
            self.check_modes_committed([(&file.path, &*file.repo_path)].into_iter())?;
            let mode_of = |state: &FileState| match state {
                FileState::File { mode, .. } => *mode,
                FileState::Symlink { .. } => Mode::from_bits(0o644),
            };
            let base = self.state.entries.get(&result.repo_path);
            let base = base.and_then(|record| record.state.as_ref()).map(mode_of);
            // This machine's mode, unless only the other one changed it.
            let mode = match mode_of(live) {
                mode if base == Some(mode) => mode_of(snapshot),
                mode => mode,
            };
            let write = FileState::File {
                sha256: sha256_hex(&result.content),
                mode,
            };
            let warnings = match self.check_bytes(&result.repo_path, &result.content) {
                Ok(warnings) => warnings,
                Err(reason) => {
                    left_out.push(LeftOut {
                        repo_path: result.repo_path.clone(),
                        reason,
                    });
                    Vec::new()
                }
            };
            items.push(MergeItem {
                path: file.path.clone(),
                repo_path: result.repo_path.clone(),
                live: live.clone(),
                snapshot: snapshot.clone(),
                mode_edit: self.mode_edit(&result.repo_path, Some(&write)),
                write,
                warnings,
                content: result.content.clone(),
            });
        }
        items.sort_by(|a, b| a.repo_path.cmp(&b.repo_path));
        left_out.sort_by(|a, b| a.repo_path.cmp(&b.repo_path));

        let mut plan = MergePlan {
            head,
            items,
            left_out,
            adopt: adopts(&status),
            message: String::new(),
        };
        plan.message = commit_message(&plan.captured(), &self.config.machine);
        Ok(plan)
    }

    /// Backs up what's live, commits the results, then writes them here and records the sync
    /// state. Refuses before backing up if a live file, a snapshot or the repo's HEAD changed
    /// since the plan. The commit comes before any write here, so a commit git refuses (a hook,
    /// signing) leaves this machine as it was.
    pub fn apply_merge(&mut self, plan: MergePlan) -> Result<MergeOutcome> {
        self.apply_merge_with(plan, &|_| Ok(()))
    }

    pub(crate) fn apply_merge_with(
        &mut self,
        plan: MergePlan,
        fault: &dyn Fn(Stage) -> Result<()>,
    ) -> Result<MergeOutcome> {
        let mut txn = self.begin(Some(&plan.head))?;

        let mut lives = Vec::new();
        let mut moved = Vec::new();
        for item in &plan.items {
            let live = read_live(&item.path.under(&self.env.home))?;
            let snapshot = self
                .read_snapshot(&item.repo_path)?
                .state()
                .map(|state| self.stored_state(&item.repo_path, state));
            if live.state().as_ref() != Some(&item.live)
                || snapshot.as_ref() != Some(&item.snapshot)
            {
                moved.push(item.repo_path.clone());
            }
            lives.push(live);
        }
        if !moved.is_empty() {
            return Err(Error::ChangedSincePlan(moved));
        }
        self.check_modes_committed(plan.items.iter().map(|item| (&item.path, &*item.repo_path)))?;
        self.check_place(plan.items.iter().map(|item| (&item.path, false)))?;
        let captured = plan.captured();
        let mut paths: Vec<&str> = plan.items.iter().map(|i| i.repo_path.as_str()).collect();
        if captured.iter().any(|item| item.mode_edit.is_some()) {
            paths.push(MANIFEST_FILE);
        }
        self.check_repo_ready(&paths)?;

        let entries: Vec<(BackupEntry, &Content)> = plan
            .items
            .iter()
            .zip(&lives)
            .map(|(item, live)| {
                let entry = BackupEntry {
                    path: item.path.clone(),
                    repo_path: item.repo_path.clone(),
                    before: Some(item.live.clone()),
                    after: Some(item.write.clone()),
                    record: self.state.entries.get(&item.repo_path).cloned(),
                };
                (entry, live)
            })
            .collect();
        let backup = backup::create(
            &self.env,
            &self.state.repo.root_commit,
            &txn.head,
            BackupKind::Merge,
            &entries,
        )?;
        fault(Stage::AfterBackup)?;

        let contents: Vec<Content> = plan
            .items
            .iter()
            .map(|item| Content::File(item.content.clone(), item.write_mode()))
            .collect();
        let commit = if captured.is_empty() {
            None
        } else {
            match self.commit_merge(&plan, &captured, &contents) {
                Ok(commit) => Some(commit),
                // Nothing was written: a backup of it would only hide the one before.
                Err(err) => {
                    backup::discard(&self.env, &backup)?;
                    return Err(err);
                }
            }
        };
        fault(Stage::AfterCommit)?;
        let writes: Vec<Write> = plan
            .items
            .iter()
            .zip(&contents)
            .map(|(item, content)| Write {
                target: item.path.under(&self.env.home),
                content,
                mode: None,
            })
            .collect();
        write_contents(&writes, &mut || Ok(()))?;

        let at = self.env.clock.now();
        for item in &plan.items {
            match &commit {
                Some(commit) if captured.contains(&item) => txn.state.record(
                    &item.repo_path,
                    Some(item.write.clone()),
                    commit,
                    Op::Capture,
                    at,
                ),
                // Not captured: this machine agrees with the snapshot as it was. A result left
                // out then reads as a change here; one equal to the snapshot, as in sync.
                _ => txn.state.record(
                    &item.repo_path,
                    Some(item.snapshot.clone()),
                    &txn.head,
                    Op::Restore,
                    at,
                ),
            }
        }
        self.finish_recording(txn, &plan.adopt)?;
        backup::prune(&self.env)?;

        Ok(MergeOutcome {
            backup,
            commit,
            merged: plan.items.into_iter().map(|item| item.repo_path).collect(),
        })
    }

    /// `dotlens.toml` with the `[modes]` edits the captured results need; `None` when it
    /// doesn't change.
    pub(crate) fn merge_manifest(&self, plan: &MergePlan) -> Result<Option<String>> {
        let edits: Vec<(&str, Option<Mode>)> = plan
            .captured()
            .iter()
            .filter_map(|item| Some((item.repo_path.as_str(), item.mode_edit?)))
            .collect();
        match edits.is_empty() {
            true => Ok(None),
            false => Ok(Some(edited_modes(&self.repo, &edits)?)),
        }
    }

    fn commit_merge(
        &self,
        plan: &MergePlan,
        captured: &[&MergeItem],
        contents: &[Content],
    ) -> Result<String> {
        let manifest = self.merge_manifest(plan)?;
        let mut changes: Vec<(&str, Change)> = plan
            .items
            .iter()
            .zip(contents)
            .filter(|(item, _)| captured.contains(item))
            .map(|(item, content)| (item.repo_path.as_str(), Change::Snapshot(content)))
            .collect();
        if let Some(text) = &manifest {
            changes.push((MANIFEST_FILE, Change::Manifest(text)));
        }
        self.commit_changes(&changes, &plan.message, &|_| Ok(()))
    }
}

impl MergePlan {
    /// The results the commit holds: not left out, and not already the data repo's version (a
    /// merge run again after a crash, or one that took the other machine's side whole).
    fn captured(&self) -> Vec<&MergeItem> {
        self.items
            .iter()
            .filter(|item| {
                item.write != item.snapshot
                    && !self.left_out.iter().any(|l| l.repo_path == item.repo_path)
            })
            .collect()
    }
}

impl MergeItem {
    pub(crate) fn write_mode(&self) -> Mode {
        match &self.write {
            FileState::File { mode, .. } => *mode,
            FileState::Symlink { .. } => Mode::from_bits(0o644),
        }
    }
}

/// "Merge `~/.zshrc` on mini" (more files are counted: "Merge 2 files on mini"), the paths, and
/// the `Machine:` trailer.
fn commit_message(items: &[&MergeItem], machine: &str) -> String {
    let lines: String = items
        .iter()
        .map(|item| format!("- {}\n", item.repo_path))
        .collect();
    let what = match items {
        [one] => format!("`{}`", one.path),
        all => file_count(all.len()),
    };
    format!("Merge {what} on {machine}\n\n{lines}\nMachine: {machine}\n")
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::compare::State;
    use crate::context::tests::{Fixture, chmod, file};
    use crate::git::tests::{git, write_script};
    use crate::restore::MergeTool;
    use crate::state::Op;
    use crate::{Error, LeftOutReason};

    const MANIFEST: &str = r#"version = 1

[profiles.base]

[[entry]]
profile = "base"
target = "~/.config/app"
"#;
    pub(crate) const A: &str = "base/.config/app/a";

    fn ctx(f: &Fixture) -> Context {
        Context::load(f.env.clone()).unwrap()
    }

    fn head(f: &Fixture) -> String {
        git(&f.repo, &["rev-parse", "HEAD"]).trim().to_string()
    }

    fn state_of(f: &Fixture) -> State {
        f.status()[".config/app/a"]
    }

    /// `a` changed on both sides since a base recorded at a real commit, so git can merge it.
    pub(crate) fn both_changed(base: &str, mine: &str, theirs: &str) -> Fixture {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.snapshot(A, base);
        let mut ctx = ctx(&f);
        ctx.state.record(
            A,
            Some(file(base, 0o644)),
            &head(&f),
            Op::Capture,
            f.env.clock.now(),
        );
        let lock = crate::StateLock::acquire(&f.env, &ctx.state.repo.root_commit).unwrap();
        ctx.state.save(&f.env, &lock).unwrap();
        f.live(".config/app/a", mine);
        f.snapshot_uncommitted(A, theirs);
        git(
            &f.repo,
            &[
                "commit",
                "-q",
                "-am",
                "Capture 1 file from laptop\n\nMachine: laptop",
            ],
        );
        f
    }

    pub(crate) fn merged(f: &Fixture, tool: &str) -> Merged {
        let tool = MergeTool::Command(tool.into());
        ctx(f).merge(A, &tool).unwrap().unwrap()
    }

    /// A merge that git does on its own.
    fn clean() -> (Fixture, Merged) {
        let f = both_changed(
            "one\ntwo\nthree\n",
            "ONE\ntwo\nthree\n",
            "one\ntwo\nTHREE\n",
        );
        let result = merged(&f, "exit 1");
        (f, result)
    }

    #[test]
    fn a_clean_merge_is_written_here_and_captured_in_one_commit() {
        let (f, result) = clean();
        let before = head(&f);
        let mut ctx = ctx(&f);
        let plan = ctx.plan_merge(&[result]).unwrap();

        let outcome = ctx.apply_merge(plan).unwrap();

        let both = "ONE\ntwo\nTHREE\n";
        assert_eq!(f.read_live(".config/app/a").as_deref(), Some(both));
        assert_eq!(fs::read_to_string(f.repo.join(A)).unwrap(), both);
        assert_eq!(outcome.merged, [A]);
        assert_eq!(outcome.commit.as_deref(), Some(head(&f).as_str()));
        assert_eq!(git(&f.repo, &["rev-parse", "HEAD~1"]).trim(), before);
        let message = git(&f.repo, &["log", "-1", "--format=%B"]);
        assert_eq!(
            message.trim(),
            format!("Merge `~/.config/app/a` on test-mac\n\n- {A}\n\nMachine: test-mac")
        );
        assert_eq!(state_of(&f), State::Clean { record_base: false });
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
        let backup = &self::ctx(&f).backups().unwrap()[0];
        assert_eq!(backup.id, outcome.backup);
        assert_eq!(
            backup.entries[0].before,
            Some(file("ONE\ntwo\nthree\n", 0o644))
        );
        assert_eq!(backup.entries[0].after, Some(file(both, 0o644)));
    }

    #[test]
    fn a_merge_tool_result_is_written_and_captured_too() {
        let f = both_changed("base\n", "mine\n", "theirs\n");
        let result = merged(&f, r#"cat "$LOCAL" "$REMOTE" > "$MERGED""#);
        let mut ctx = ctx(&f);
        let plan = ctx.plan_merge(&[result]).unwrap();

        ctx.apply_merge(plan).unwrap();

        assert_eq!(
            f.read_live(".config/app/a").as_deref(),
            Some("mine\ntheirs\n")
        );
        assert_eq!(
            fs::read_to_string(f.repo.join(A)).unwrap(),
            "mine\ntheirs\n"
        );
        assert_eq!(state_of(&f), State::Clean { record_base: false });
    }

    #[test]
    fn the_merge_keeps_this_machines_mode() {
        let (f, _) = clean();
        chmod(&f.env.home.join(".config/app/a"), 0o600);
        let result = merged(&f, "exit 1");
        let mut ctx = ctx(&f);
        let plan = ctx.plan_merge(&[result]).unwrap();

        ctx.apply_merge(plan).unwrap();

        let manifest = fs::read_to_string(f.repo.join("dotlens.toml")).unwrap();
        assert!(
            manifest.contains(&format!("\"{A}\" = \"0600\"")),
            "{manifest}"
        );
        assert_eq!(state_of(&f), State::Clean { record_base: false });
    }

    // Agreeing on the mode settles only the mode.
    #[test]
    fn contents_changed_on_both_still_merge_when_the_mode_changed_the_same_on_both() {
        let (f, _) = clean();
        chmod(&f.env.home.join(".config/app/a"), 0o755);
        chmod(&f.repo.join(A), 0o755);
        git(&f.repo, &["commit", "-qam", "Capture\n\nMachine: laptop"]);
        assert!(matches!(state_of(&f), State::Conflict { .. }));
        let result = merged(&f, "exit 1");
        let mut ctx = ctx(&f);
        let plan = ctx.plan_merge(&[result]).unwrap();

        ctx.apply_merge(plan).unwrap();

        let both = "ONE\ntwo\nTHREE\n";
        assert_eq!(f.read_live(".config/app/a").as_deref(), Some(both));
        let mode = fs::metadata(f.env.home.join(".config/app/a")).unwrap();
        assert_eq!(mode.permissions().mode() & 0o777, 0o755);
        assert_eq!(state_of(&f), State::Clean { record_base: false });
    }

    #[test]
    fn a_mode_changed_only_there_comes_with_the_merge() {
        // With its contents changed there too, and on its own.
        for theirs in ["1\n2\n3\nTHERE\n", "1\n2\n3\n4\n"] {
            let f = both_changed("1\n2\n3\n4\n", "HERE\n2\n3\n4\n", "in between\n");
            f.snapshot_uncommitted(A, theirs);
            chmod(&f.repo.join(A), 0o755);
            git(&f.repo, &["commit", "-qam", "Capture\n\nMachine: laptop"]);
            let expected = theirs.replacen('1', "HERE", 1);
            let result = merged(&f, "exit 1");
            assert_eq!(String::from_utf8_lossy(&result.content), expected);
            let mut ctx = ctx(&f);
            let plan = ctx.plan_merge(&[result]).unwrap();

            ctx.apply_merge(plan).unwrap();

            let live = fs::metadata(f.env.home.join(".config/app/a")).unwrap();
            assert_eq!(live.permissions().mode() & 0o777, 0o755);
            let tree = git(&f.repo, &["ls-tree", "HEAD", "--", A]);
            assert!(tree.starts_with("100755"), "{tree}");
            assert_eq!(state_of(&f), State::Clean { record_base: false });
        }
    }

    #[test]
    fn a_crash_after_the_commit_leaves_a_backup_and_a_merge_that_runs_again() {
        let (f, result) = clean();
        let mut ctx = ctx(&f);
        let plan = ctx.plan_merge(&[result]).unwrap();

        let crash = |stage| match stage {
            Stage::AfterCommit => Err(Error::HomeNotSet),
            Stage::AfterBackup => Ok(()),
        };
        assert!(ctx.apply_merge_with(plan, &crash).is_err());

        // Nothing written here yet; the commit is in; the backup is complete.
        assert_eq!(
            f.read_live(".config/app/a").as_deref(),
            Some("ONE\ntwo\nthree\n")
        );
        assert_eq!(
            git(&f.repo, &["show", &format!("HEAD:{A}")]),
            "ONE\ntwo\nTHREE\n"
        );
        assert_eq!(self::ctx(&f).backups().unwrap().len(), 1);
        assert!(matches!(state_of(&f), State::Conflict { .. }));

        // Merging again gives the same result, and finishes.
        let again = merged(&f, "exit 1");
        assert_eq!(again.content, b"ONE\ntwo\nTHREE\n");
        let mut ctx = self::ctx(&f);
        let plan = ctx.plan_merge(&[again]).unwrap();
        ctx.apply_merge(plan).unwrap();
        assert_eq!(state_of(&f), State::Clean { record_base: false });
    }

    #[test]
    fn after_undoing_a_merge_the_conflict_names_no_machine() {
        let (f, result) = clean();
        let mut ctx = ctx(&f);
        let plan = ctx.plan_merge(&[result]).unwrap();
        let id = ctx.apply_merge(plan).unwrap().backup;
        ctx.undo_restore(&id).unwrap();

        let status = self::ctx(&f).status().unwrap();

        // The data repo's version is this machine's own merge: there's no other machine to name.
        assert!(matches!(status.files[0].state, State::Conflict { .. }));
        assert_eq!(status.files[0].changed_by, None);
    }

    #[test]
    fn a_crash_after_the_backup_changes_nothing_but_keeps_it() {
        let (f, result) = clean();
        let before = head(&f);
        let mut ctx = ctx(&f);
        let plan = ctx.plan_merge(&[result]).unwrap();

        let crash = |stage| match stage {
            Stage::AfterBackup => Err(Error::HomeNotSet),
            Stage::AfterCommit => Ok(()),
        };
        assert!(ctx.apply_merge_with(plan, &crash).is_err());

        assert_eq!(head(&f), before);
        assert_eq!(
            f.read_live(".config/app/a").as_deref(),
            Some("ONE\ntwo\nthree\n")
        );
        assert_eq!(self::ctx(&f).backups().unwrap().len(), 1);
    }

    #[test]
    fn a_rejected_commit_writes_nothing_here() {
        let (f, result) = clean();
        let hooks = f.dir.path().join("hooks");
        write_script(&hooks.join("pre-commit"), "#!/bin/sh\nexit 1\n");
        git(
            &f.repo,
            &["config", "core.hooksPath", hooks.to_str().unwrap()],
        );
        let before = head(&f);
        let mut ctx = ctx(&f);
        let plan = ctx.plan_merge(&[result]).unwrap();

        assert!(ctx.apply_merge(plan).is_err());

        assert!(
            self::ctx(&f).backups().unwrap().is_empty(),
            "a backup of nothing written would hide the one before it"
        );
        assert_eq!(head(&f), before);
        assert_eq!(
            f.read_live(".config/app/a").as_deref(),
            Some("ONE\ntwo\nthree\n")
        );
        assert!(matches!(state_of(&f), State::Conflict { .. }));
    }

    #[test]
    fn a_result_holding_a_secret_is_written_here_and_waits_in_capture() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let f = both_changed(
            "one\ntwo\nthree\n",
            &format!("TOKEN={token}\ntwo\nthree\n"),
            "one\ntwo\nTHREE\n",
        );
        let result = merged(&f, "exit 1");
        let before = head(&f);
        let mut ctx = ctx(&f);
        let plan = ctx.plan_merge(&[result]).unwrap();
        assert!(matches!(
            plan.left_out(),
            [LeftOut {
                reason: LeftOutReason::Secrets { .. },
                ..
            }]
        ));

        let outcome = ctx.apply_merge(plan).unwrap();

        assert_eq!(outcome.commit, None);
        assert_eq!(head(&f), before);
        assert_eq!(
            f.read_live(".config/app/a").unwrap(),
            format!("TOKEN={token}\ntwo\nTHREE\n")
        );
        assert_eq!(state_of(&f), State::ChangedHere { mode_only: false });
    }

    // Its base stays the old snapshot, so the merge isn't mistaken for shared.
    #[test]
    fn a_result_left_out_of_a_commit_with_others_still_waits_in_capture() {
        let (f, result) = clean();
        const B: &str = "base/.config/app/b";
        f.live(".config/app/b", "mine\n").snapshot(B, "theirs\n");
        let secret = Merged {
            repo_path: B.into(),
            live: file("mine\n", 0o644),
            snapshot: file("theirs\n", 0o644),
            content: format!("TOKEN=ghp_{}\n", "a1B2".repeat(9)).into_bytes(),
        };
        let mut ctx = ctx(&f);
        let plan = ctx.plan_merge(&[result, secret]).unwrap();

        let outcome = ctx.apply_merge(plan).unwrap();

        assert!(outcome.commit.is_some());
        assert_eq!(fs::read_to_string(f.repo.join(B)).unwrap(), "theirs\n");
        let status = f.status();
        assert_eq!(status[".config/app/a"], State::Clean { record_base: false });
        assert_eq!(
            status[".config/app/b"],
            State::ChangedHere { mode_only: false }
        );
    }

    #[test]
    fn a_result_over_the_size_limit_is_written_here_and_waits_in_capture() {
        let big = "x".repeat(2 * 1024 * 1024);
        let f = both_changed("base\n", "mine\n", "theirs\n");
        let result = Merged {
            content: format!("{big}\n").into_bytes(),
            ..merged(&f, r#"cat "$LOCAL" > "$MERGED""#)
        };
        let before = head(&f);
        let mut ctx = ctx(&f);
        let plan = ctx.plan_merge(&[result]).unwrap();
        assert!(matches!(
            plan.left_out(),
            [LeftOut {
                reason: LeftOutReason::TooLarge { .. },
                ..
            }]
        ));

        ctx.apply_merge(plan).unwrap();

        assert_eq!(head(&f), before);
        assert_eq!(state_of(&f), State::ChangedHere { mode_only: false });
    }

    #[test]
    fn only_a_file_changed_on_both_sides_merges() {
        let (f, result) = clean();
        f.live(".config/app/b", "new");
        let ctx = ctx(&f);
        let other = Merged {
            repo_path: "base/.config/app/b".into(),
            ..result
        };

        let err = ctx.plan_merge(&[other]).unwrap_err();

        assert!(matches!(err, Error::NotOffered { .. }), "{err:?}");
    }

    #[test]
    fn a_result_merged_against_an_older_snapshot_is_refused() {
        let (f, result) = clean();
        // A pull while the merge tool was open brought a newer version from the other machine.
        f.snapshot_uncommitted(A, "one\ntwo\nTHREE!\n");
        git(
            &f.repo,
            &["commit", "-q", "-am", "newer\n\nMachine: laptop"],
        );

        let err = ctx(&f).plan_merge(&[result]).unwrap_err();

        assert!(matches!(err, Error::ChangedSincePlan(_)), "{err:?}");
    }

    #[test]
    fn plan_and_apply_refuse_a_file_changed_since_the_merge() {
        let (f, result) = clean();
        f.live(".config/app/a", "edited\n");
        assert!(matches!(
            ctx(&f)
                .plan_merge(std::slice::from_ref(&result))
                .unwrap_err(),
            Error::ChangedSincePlan(_)
        ));

        let (f, result) = clean();
        let mut ctx = ctx(&f);
        let plan = ctx.plan_merge(&[result]).unwrap();
        f.live(".config/app/a", "edited\n");
        assert!(matches!(
            ctx.apply_merge(plan).unwrap_err(),
            Error::ChangedSincePlan(_)
        ));
        assert_eq!(f.read_live(".config/app/a").as_deref(), Some("edited\n"));
    }
}
