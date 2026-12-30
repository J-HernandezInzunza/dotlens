//! Restore: write snapshots onto this machine, always after a backup and with the stored mode,
//! and only where the user chose to for conflicts. Plan first, then apply.

use std::fs;
use std::path::Path;

use crate::backup::{self, BackupEntry, BackupKind};
use crate::capture::{Adopt, LeftOut, LeftOutReason, Pick, adopts};
use crate::compare::{Action, FileState};
use crate::content::{Content, Write, read_live, write_contents};
use crate::context::Context;
use crate::paths::HomePath;
use crate::state::Op;
use crate::{Error, Result, fs_util, git};

/// What a restore will write, for the frontend to show before applying. Read-only outside
/// the engine.
#[derive(Debug, Clone)]
pub struct RestorePlan {
    /// The repo's HEAD when planned; apply refuses if it moved.
    head: String,
    items: Vec<RestoreItem>,
    left_out: Vec<LeftOut>,
    adopt: Vec<Adopt>,
}

impl RestorePlan {
    pub fn items(&self) -> &[RestoreItem] {
        &self.items
    }

    /// Chosen paths that won't be written, and why.
    pub fn left_out(&self) -> &[LeftOut] {
        &self.left_out
    }

    /// Clean paths whose base gets recorded on apply: adopt on first sync, or self-heal when live
    /// and snapshot agree but the base is stale.
    pub fn adopt(&self) -> &[Adopt] {
        &self.adopt
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreItem {
    pub path: HomePath,
    pub repo_path: String,
    pub action: Action,
    /// What's live now; apply refuses if it changed.
    pub live: Option<FileState>,
    /// The snapshot as planned; apply refuses if it changed.
    pub snapshot: Option<FileState>,
    /// What gets written; `None` deletes the live path.
    pub write: Option<FileState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreOutcome {
    /// The backup holding what was replaced; `None` when nothing was written.
    pub backup: Option<String>,
    pub restored: Vec<String>,
}

/// Which merge tool to run when git can't merge on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeTool {
    /// The user's `merge.tool` from their git config, run in their terminal.
    Configured,
    /// A shell command in git's `mergetool.<tool>.cmd` form, with `$BASE`, `$LOCAL`, `$REMOTE`
    /// and `$MERGED`.
    Command(String),
    /// No tool: only what git merges on its own. A frontend tries this first, so it can ask
    /// before opening a tool.
    GitOnly,
}

/// A merge result, ready for [`Context::plan_merge`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    pub repo_path: String,
    /// What was live when merged; the merge plan refuses if it changed since.
    pub live: FileState,
    /// The data repo's version it was merged with; the merge plan refuses if a pull brought a
    /// newer one since, so the result never drops the other machine's latest edit.
    pub snapshot: FileState,
    pub content: Vec<u8>,
}

/// Points apply stops at in tests, to show a crash leaves a usable backup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage {
    AfterBackup,
    AfterWrite(usize),
}

impl Context {
    /// Checks each pick against status and builds what apply will write. Reads only. Refuses
    /// picks whose snapshot has uncommitted changes in the repo, so half-merged or hand-edited
    /// files never reach this machine. A merge is [`Context::plan_merge`]: it captures too.
    pub fn plan_restore(&self, picks: &[Pick]) -> Result<RestorePlan> {
        let picked: Vec<&str> = picks.iter().map(|pick| pick.repo_path.as_str()).collect();
        self.check_repo_ready(&picked)?;
        let status = self.status()?;
        let head = self.head()?;
        let modes = self.uncommitted_modes();
        let mut items = Vec::new();
        let mut left_out = Vec::new();
        for pick in picks {
            let file = status
                .files
                .iter()
                .find(|file| file.repo_path == pick.repo_path)
                .ok_or_else(|| Error::NotInStatus(pick.repo_path.clone()))?;
            if !file.state.actions().contains(&pick.action) {
                return Err(Error::NotOffered {
                    repo_path: pick.repo_path.clone(),
                    action: pick.action,
                    state: file.state,
                });
            }
            if !RESTORE_ACTIONS.contains(&pick.action) {
                return Err(Error::NotARestoreAction {
                    repo_path: pick.repo_path.clone(),
                    action: pick.action,
                });
            }

            if let Some(why) = modes.why(&pick.repo_path) {
                left_out.push(LeftOut {
                    repo_path: pick.repo_path.clone(),
                    reason: LeftOutReason::Mode { why },
                });
                continue;
            }

            let write = match pick.action {
                Action::DeleteHere => None,
                _ => file.snapshot.clone(),
            };
            items.push(RestoreItem {
                path: file.path.clone(),
                repo_path: pick.repo_path.clone(),
                action: pick.action,
                live: file.live.clone(),
                snapshot: file.snapshot.clone(),
                write,
            });
        }
        items.sort_by(|a, b| a.repo_path.cmp(&b.repo_path));
        left_out.sort_by(|a, b| a.repo_path.cmp(&b.repo_path));

        Ok(RestorePlan {
            head,
            items,
            left_out,
            adopt: adopts(&status),
        })
    }

    /// Backs up what will be replaced, then writes the plan onto this machine and records the
    /// sync state. Refuses before backing up if a live file, a snapshot or the repo's HEAD
    /// changed since the plan.
    pub fn apply_restore(&mut self, plan: RestorePlan) -> Result<RestoreOutcome> {
        self.apply_restore_with(plan, &|_| Ok(()))
    }

    pub(crate) fn apply_restore_with(
        &mut self,
        plan: RestorePlan,
        fault: &dyn Fn(Stage) -> Result<()>,
    ) -> Result<RestoreOutcome> {
        let mut txn = self.begin(Some(&plan.head))?;

        let mut lives = Vec::new();
        let mut writes = Vec::new();
        let mut moved = Vec::new();
        for item in &plan.items {
            let live = read_live(&item.path.under(&self.env.home))?;
            let snapshot = self.read_snapshot(&item.repo_path)?;
            let snapshot_state = snapshot
                .state()
                .map(|state| self.stored_state(&item.repo_path, state));
            if live.state() != item.live || snapshot_state != item.snapshot {
                moved.push(item.repo_path.clone());
            }
            let write = match (snapshot, &item.write) {
                (_, None) => Content::Absent,
                // A restore writes the snapshot with its stored mode.
                (Content::File(bytes, _), Some(FileState::File { mode, .. })) => {
                    Content::File(bytes, *mode)
                }
                (other, _) => other,
            };
            lives.push(live);
            writes.push(write);
        }
        if !moved.is_empty() {
            return Err(Error::ChangedSincePlan(moved));
        }
        self.check_modes_committed(plan.items.iter().map(|item| (&item.path, &*item.repo_path)))?;
        self.check_place(
            plan.items
                .iter()
                .map(|item| (&item.path, item.write.is_none())),
        )?;
        let paths: Vec<&str> = plan.items.iter().map(|i| i.repo_path.as_str()).collect();
        if !paths.is_empty() {
            self.check_repo_ready(&paths)?;
        }

        let mut backup_id = None;
        if !plan.items.is_empty() {
            let entries: Vec<(BackupEntry, &Content)> = plan
                .items
                .iter()
                .zip(&lives)
                .map(|(item, live)| {
                    let entry = BackupEntry {
                        path: item.path.clone(),
                        repo_path: item.repo_path.clone(),
                        before: item.live.clone(),
                        after: item.write.clone(),
                        record: self.state.entries.get(&item.repo_path).cloned(),
                    };
                    (entry, live)
                })
                .collect();
            backup_id = Some(backup::create(
                &self.env,
                &self.state.repo.root_commit,
                &txn.head,
                BackupKind::Restore,
                &entries,
            )?);
            fault(Stage::AfterBackup)?;
            let writes: Vec<Write> = plan
                .items
                .iter()
                .zip(&writes)
                .map(|(item, content)| Write {
                    target: item.path.under(&self.env.home),
                    content,
                    mode: None,
                })
                .collect();
            let mut written = 0;
            write_contents(&writes, &mut || {
                written += 1;
                fault(Stage::AfterWrite(written - 1))
            })?;
        }

        let at = self.env.clock.now();
        for item in &plan.items {
            // The base is the snapshot this machine now agrees with.
            txn.state.record(
                &item.repo_path,
                item.snapshot.clone(),
                &txn.head,
                Op::Restore,
                at,
            );
        }
        self.finish_recording(txn, &plan.adopt)?;
        backup::prune(&self.env)?;

        Ok(RestoreOutcome {
            backup: backup_id,
            restored: plan.items.into_iter().map(|item| item.repo_path).collect(),
        })
    }

    /// The commit the last sync recorded as `repo_path`'s base, when git no longer has it. A
    /// merge then compares only the two versions, so lines both sides once shared can come back
    /// or go.
    pub fn lost_base(&self, repo_path: &str) -> Result<Option<String>> {
        Ok(self.base_content(repo_path)?.1)
    }

    /// The `merge.tool` git opens when it can't merge on its own. Without one (`None`), git
    /// picks a tool from its own list (opendiff on macOS).
    pub fn merge_tool(&self) -> Result<Option<String>> {
        let tool = git::run(
            &self.env,
            &self.repo,
            &["config", "--default", "", "--get", "merge.tool"],
        )?;
        let tool = tool.trim();
        Ok((!tool.is_empty()).then(|| tool.to_string()))
    }

    /// Merges live and snapshot against the base from the last sync. Git merges first;
    /// if it can't, `tool` runs. `None` when the tool gives up without resolving, or, with
    /// [`MergeTool::GitOnly`], when git can't merge on its own.
    pub fn merge(&self, repo_path: &str, tool: &MergeTool) -> Result<Option<Merged>> {
        let status = self.status()?;
        let file = status
            .files
            .iter()
            .find(|file| file.repo_path == repo_path)
            .ok_or_else(|| Error::NotInStatus(repo_path.to_string()))?;
        if !file.state.actions().contains(&Action::Merge) {
            return Err(Error::NotOffered {
                repo_path: repo_path.to_string(),
                action: Action::Merge,
                state: file.state,
            });
        }
        // Before any tool opens: its result couldn't be written.
        self.check_modes_committed([(&file.path, repo_path)].into_iter())?;
        let (Content::File(live, _), Content::File(snapshot, _)) = (
            read_live(&file.path.under(&self.env.home))?,
            self.read_snapshot(repo_path)?,
        ) else {
            return Err(Error::ChangedSincePlan(vec![repo_path.to_string()]));
        };
        let (base, _) = self.base_content(repo_path)?;

        let dir = tempfile::TempDir::new().map_err(|source| Error::Write {
            path: std::env::temp_dir(),
            source,
        })?;
        let name = Path::new(repo_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file");
        let work = dir.path();
        let file_path = work.join(name);
        let put = |bytes: &[u8]| fs_util::write_atomic_bytes(&file_path, bytes);
        // A throwaway repo, so the user's own identity, signing and hooks stay out of it. A side
        // can equal the base (only its mode changed, or it's empty on a first sync).
        let run = |args: &[&str]| {
            let mut all = vec![
                "-c",
                "user.name=dotlens",
                "-c",
                "user.email=dotlens@localhost",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ];
            all.extend(args);
            git::run(&self.env, work, &all)
        };
        run(&["init", "-q", "-b", "base"])?;
        git::keep_bytes_exact(&self.env, work)?;
        put(&base)?;
        // Forced: a `.gitignore` can ignore itself.
        run(&["add", "-f", "--", name])?;
        run(&["commit", "-q", "-m", "base"])?;
        run(&["checkout", "-q", "-b", "snapshot"])?;
        put(&snapshot)?;
        run(&["commit", "-q", "--allow-empty", "-am", "snapshot"])?;
        run(&["checkout", "-q", "base"])?;
        run(&["checkout", "-q", "-b", "live"])?;
        put(&live)?;
        run(&["commit", "-q", "--allow-empty", "-am", "live"])?;

        let merge = [
            "merge",
            "-q",
            "--no-edit",
            "--no-ff",
            "--no-verify-signatures",
            "snapshot",
        ];
        let resolved = match run(&merge) {
            Ok(_) => true,
            // With no conflict, git never merged: the file still holds this machine's version,
            // and a tool would call that resolved.
            Err(err @ Error::Git { .. }) if run(&["ls-files", "-u"])?.is_empty() => {
                return Err(err);
            }
            Err(Error::Git { .. }) if *tool == MergeTool::GitOnly => false,
            Err(Error::Git { .. }) => {
                let mut args = vec!["-c".to_string(), "mergetool.keepBackup=false".into()];
                if let MergeTool::Command(cmd) = tool {
                    args.extend([
                        "-c".into(),
                        format!("mergetool.dotlens.cmd={cmd}"),
                        "-c".into(),
                        "mergetool.dotlens.trustExitCode=true".into(),
                    ]);
                }
                args.extend(["mergetool".into(), "--no-prompt".into()]);
                if let MergeTool::Command(_) = tool {
                    args.push("--tool=dotlens".into());
                }
                args.extend(["--".into(), name.to_string()]);
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                git::run_interactive(&self.env, work, &args)?
            }
            Err(err) => return Err(err),
        };
        if !resolved {
            return Ok(None);
        }
        let content = fs::read(&file_path).map_err(|source| Error::Read {
            path: file_path.clone(),
            source,
        })?;
        Ok(Some(Merged {
            repo_path: repo_path.to_string(),
            live: file.live.clone().expect("a mergeable file exists here"),
            snapshot: file
                .snapshot
                .clone()
                .expect("a mergeable file exists in the repo"),
            content,
        }))
    }

    /// The base's bytes from the commit the last sync recorded, or empty with no base (a
    /// first-sync merge is two-way). The recorded commit comes back too when git no longer has
    /// it, so the merge can say it went two-way.
    pub(crate) fn base_content(&self, repo_path: &str) -> Result<(Vec<u8>, Option<String>)> {
        let Some(record) = self.state.entries.get(repo_path) else {
            return Ok((Vec::new(), None));
        };
        if record.state.is_none() {
            return Ok((Vec::new(), None));
        }
        let spec = format!("{}:{repo_path}", record.commit);
        match git::run_bytes(&self.env, &self.repo, &["show", &spec]) {
            Ok(bytes) => Ok((bytes, None)),
            Err(Error::Git { .. }) => Ok((Vec::new(), Some(record.commit.clone()))),
            Err(err) => Err(err),
        }
    }
}

const RESTORE_ACTIONS: [Action; 3] = [Action::Restore, Action::TakeSnapshot, Action::DeleteHere];

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;
    use crate::Base;
    use crate::compare::State;
    use crate::context::tests::{Fixture, chmod, file};
    use crate::git::tests::{git, git_with_config, write_script};

    const MANIFEST: &str = r#"version = 1

[profiles.base]

[[entry]]
profile = "base"
target = "~/.config/app"
"#;

    fn setup() -> Fixture {
        Fixture::new(MANIFEST, &["base"])
    }

    fn pick(name: &str, action: Action) -> Pick {
        Pick {
            repo_path: format!("base/.config/app/{name}"),
            action,
        }
    }

    fn ctx(f: &Fixture) -> Context {
        Context::load(f.env.clone()).unwrap()
    }

    fn restore(f: &Fixture, picks: &[Pick]) -> RestoreOutcome {
        let mut ctx = ctx(f);
        let plan = ctx.plan_restore(picks).unwrap();
        ctx.apply_restore(plan).unwrap()
    }

    fn commit_snapshot(f: &Fixture, name: &str, contents: &str) {
        f.snapshot_uncommitted(&format!("base/.config/app/{name}"), contents);
        git(&f.repo, &["add", "-f", "-A"]);
        git(&f.repo, &["commit", "-q", "-m", "snapshot"]);
    }

    fn live(f: &Fixture, name: &str) -> Option<String> {
        fs::read_to_string(f.env.home.join(".config/app").join(name)).ok()
    }

    fn live_mode(f: &Fixture, name: &str) -> u32 {
        let path = f.env.home.join(".config/app").join(name);
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn state_of(f: &Fixture, name: &str) -> State {
        f.status()[&format!(".config/app/{name}")]
    }

    #[test]
    fn a_missing_file_is_restored_and_recorded() {
        let f = setup();
        commit_snapshot(&f, "a", "theirs");
        assert_eq!(state_of(&f, "a"), State::MissingHere);

        let outcome = restore(&f, &[pick("a", Action::Restore)]);

        assert_eq!(live(&f, "a").as_deref(), Some("theirs"));
        assert_eq!(outcome.restored, ["base/.config/app/a"]);
        assert!(
            outcome.backup.is_some(),
            "every write is backed up, even a new file"
        );
        let record = &ctx(&f).state.entries["base/.config/app/a"];
        assert_eq!(record.op, Op::Restore);
        assert_eq!(state_of(&f, "a"), State::Clean { record_base: false });
    }

    #[test]
    fn a_change_there_is_restored_after_a_backup_of_the_live_file() {
        let f = setup();
        commit_snapshot(&f, "a", "new");
        f.base("base/.config/app/a", Some("old"))
            .live(".config/app/a", "old");

        let outcome = restore(&f, &[pick("a", Action::Restore)]);

        assert_eq!(live(&f, "a").as_deref(), Some("new"));
        let backups = ctx(&f).backups().unwrap();
        assert_eq!(backups[0].id, outcome.backup.unwrap());
        let entry = &backups[0].entries[0];
        assert_eq!(entry.before, Some(file("old", 0o644)));
        assert_eq!(entry.after, Some(file("new", 0o644)));
    }

    #[test]
    fn restore_writes_the_stored_mode() {
        let manifest = format!("{MANIFEST}\n[modes]\n\"base/.config/app/key\" = \"0600\"\n");
        let f = Fixture::new(&manifest, &["base"]);
        commit_snapshot(&f, "key", "k");
        commit_snapshot(&f, "run.sh", "#!/bin/sh");
        chmod(&f.repo.join("base/.config/app/run.sh"), 0o755);
        git(&f.repo, &["commit", "-q", "-am", "exec"]);

        restore(
            &f,
            &[
                pick("key", Action::Restore),
                pick("run.sh", Action::Restore),
            ],
        );

        assert_eq!(live_mode(&f, "key"), 0o600);
        assert_eq!(live_mode(&f, "run.sh"), 0o755);
        assert_eq!(state_of(&f, "key"), State::Clean { record_base: false });
    }

    #[test]
    fn a_link_is_restored_as_a_link() {
        let f = setup();
        fs::create_dir_all(f.repo.join("base/.config/app")).unwrap();
        symlink(
            "../shared/theme.json",
            f.repo.join("base/.config/app/theme.json"),
        )
        .unwrap();
        git(&f.repo, &["add", "-A"]);
        git(&f.repo, &["commit", "-q", "-m", "link"]);

        restore(&f, &[pick("theme.json", Action::Restore)]);

        let link = fs::read_link(f.env.home.join(".config/app/theme.json")).unwrap();
        assert_eq!(link.to_str(), Some("../shared/theme.json"));
    }

    #[test]
    fn a_deletion_there_deletes_here_after_a_backup() {
        let f = setup();
        f.base("base/.config/app/a", Some("old"))
            .live(".config/app/a", "old");
        assert_eq!(state_of(&f, "a"), State::DeletedThere);

        let outcome = restore(&f, &[pick("a", Action::DeleteHere)]);

        assert_eq!(live(&f, "a"), None);
        assert_eq!(ctx(&f).state.base("base/.config/app/a"), Base::Missing);
        let backup = &ctx(&f).backups().unwrap()[0];
        assert_eq!(Some(&backup.id), outcome.backup.as_ref());
        assert_eq!(backup.entries[0].after, None);
    }

    #[test]
    fn conflicts_and_first_sync_differences_need_an_explicit_choice() {
        let f = setup();
        commit_snapshot(&f, "first", "theirs");
        f.live(".config/app/first", "mine");
        commit_snapshot(&f, "both", "theirs");
        f.base("base/.config/app/both", Some("base"))
            .live(".config/app/both", "mine");
        let ctx = ctx(&f);

        for name in ["first", "both"] {
            let err = ctx
                .plan_restore(&[pick(name, Action::Restore)])
                .unwrap_err();
            assert!(matches!(err, Error::NotOffered { .. }), "{name}: {err:?}");
        }
        let err = ctx
            .plan_restore(&[pick("both", Action::KeepLive)])
            .unwrap_err();
        assert!(matches!(err, Error::NotARestoreAction { .. }), "{err:?}");

        let mut ctx = ctx;
        let plan = ctx
            .plan_restore(&[pick("first", Action::TakeSnapshot)])
            .unwrap();
        ctx.apply_restore(plan).unwrap();
        assert_eq!(live(&f, "first").as_deref(), Some("theirs"));
        assert_eq!(live(&f, "both").as_deref(), Some("mine"));
    }

    #[test]
    fn apply_refuses_when_a_side_changed_after_the_plan() {
        let f = setup();
        commit_snapshot(&f, "a", "new");
        f.base("base/.config/app/a", Some("old"))
            .live(".config/app/a", "old");
        let mut ctx = ctx(&f);
        let plan = ctx.plan_restore(&[pick("a", Action::Restore)]).unwrap();
        f.live(".config/app/a", "edited during review");

        let err = ctx.apply_restore(plan).unwrap_err();

        assert!(matches!(err, Error::ChangedSincePlan(_)), "{err:?}");
        assert_eq!(live(&f, "a").as_deref(), Some("edited during review"));
        assert!(
            ctx.backups().unwrap().is_empty(),
            "nothing backed up or written"
        );
    }

    // After a conflicted pull the snapshot holds conflict markers; they must never reach live
    // config.
    #[test]
    fn restore_refuses_a_snapshot_with_uncommitted_changes() {
        let f = setup();
        commit_snapshot(&f, "a", "new");
        f.base("base/.config/app/a", Some("old"))
            .live(".config/app/a", "old");
        f.snapshot_uncommitted(
            "base/.config/app/a",
            "<<<<<<< ours\nnew\n=======\nother\n>>>>>>> theirs\n",
        );

        let err = ctx(&f)
            .plan_restore(&[pick("a", Action::Restore)])
            .unwrap_err();

        assert!(
            matches!(&err, Error::RepoDirty(paths) if paths == &["base/.config/app/a"]),
            "{err:?}"
        );
        assert_eq!(live(&f, "a").as_deref(), Some("old"));
    }

    #[test]
    fn restore_refuses_while_the_repo_is_mid_merge() {
        let f = setup();
        commit_snapshot(&f, "a", "new");
        let merge_head = f.repo.join(".git/MERGE_HEAD");
        fs::write(merge_head, "0000000000000000000000000000000000000000\n").unwrap();

        let err = ctx(&f)
            .plan_restore(&[pick("a", Action::Restore)])
            .unwrap_err();

        assert!(
            matches!(err, Error::RepoBusy(crate::RepoState::Merging)),
            "{err:?}"
        );
    }

    #[test]
    fn a_write_or_a_deletion_the_folder_refuses_is_an_error_and_isnt_recorded() {
        for (name, action) in [("changed", Action::Restore), ("gone", Action::DeleteHere)] {
            let f = setup();
            commit_snapshot(&f, "changed", "new");
            f.base("base/.config/app/changed", Some("old"))
                .live(".config/app/changed", "old");
            f.base("base/.config/app/gone", Some("old"))
                .live(".config/app/gone", "old");
            let before = f.status();
            let folder = f.env.home.join(".config/app");
            let mut ctx = ctx(&f);
            let plan = ctx.plan_restore(&[pick(name, action)]).unwrap();

            chmod(&folder, 0o555);
            let refused = ctx.apply_restore(plan);
            chmod(&folder, 0o755);

            assert!(matches!(refused, Err(Error::Write { .. })), "{refused:?}");
            assert_eq!(live(&f, name).as_deref(), Some("old"));
            assert_eq!(f.status(), before);
            restore(&f, &[pick(name, action)]);
            let expected = (action == Action::Restore).then_some("new");
            assert_eq!(live(&f, name).as_deref(), expected);
        }
    }

    // A folder that can't be opened says nothing about what's in it.
    #[test]
    fn a_file_that_cant_be_reached_since_the_plan_isnt_a_missing_one() {
        let f = setup();
        commit_snapshot(&f, "sub/new", "theirs");
        f.live(".config/app/sub/mine", "mine");
        let mut ctx = ctx(&f);
        let plan = ctx
            .plan_restore(&[pick("sub/new", Action::Restore)])
            .unwrap();
        let folder = f.env.home.join(".config/app/sub");

        chmod(&folder, 0o000);
        let refused = ctx.apply_restore(plan);
        chmod(&folder, 0o755);

        assert!(matches!(refused, Err(Error::Read { .. })), "{refused:?}");
        assert!(ctx.backups().unwrap().is_empty());
    }

    #[test]
    fn apply_refuses_when_a_merge_started_in_the_repo_since_the_plan() {
        let f = setup();
        commit_snapshot(&f, "a", "new");
        let mut ctx = ctx(&f);
        let plan = ctx.plan_restore(&[pick("a", Action::Restore)]).unwrap();
        let merge_head = f.repo.join(".git/MERGE_HEAD");
        fs::write(merge_head, "0000000000000000000000000000000000000000\n").unwrap();

        let err = ctx.apply_restore(plan).unwrap_err();

        assert!(
            matches!(err, Error::RepoBusy(crate::RepoState::Merging)),
            "{err:?}"
        );
        assert_eq!(live(&f, "a"), None);
    }

    #[test]
    fn undo_puts_the_backup_and_the_old_record_back() {
        let f = setup();
        commit_snapshot(&f, "changed", "new");
        commit_snapshot(&f, "missing", "created");
        f.base("base/.config/app/changed", Some("old"))
            .live(".config/app/changed", "old");
        let before = f.status();
        let outcome = restore(
            &f,
            &[
                pick("changed", Action::Restore),
                pick("missing", Action::Restore),
            ],
        );

        let mut ctx = ctx(&f);
        let undone = ctx.undo_restore(&outcome.backup.unwrap()).unwrap();

        assert_eq!(undone.len(), 2);
        assert_eq!(live(&f, "changed").as_deref(), Some("old"));
        assert_eq!(
            live(&f, "missing"),
            None,
            "a file the restore created is removed"
        );
        assert_eq!(
            f.status(),
            before,
            "status reads as it did before the restore"
        );
    }

    #[test]
    fn undo_refuses_a_file_changed_since_the_restore() {
        let f = setup();
        commit_snapshot(&f, "a", "new");
        f.base("base/.config/app/a", Some("old"))
            .live(".config/app/a", "old");
        let outcome = restore(&f, &[pick("a", Action::Restore)]);
        f.live(".config/app/a", "edited after restore");

        let err = ctx(&f).undo_restore(&outcome.backup.unwrap()).unwrap_err();

        assert!(
            matches!(&err, Error::ChangedSinceRestore(paths) if paths == &["~/.config/app/a"]),
            "{err:?}"
        );
        assert_eq!(live(&f, "a").as_deref(), Some("edited after restore"));
    }

    #[test]
    fn a_crash_after_the_backup_leaves_a_usable_backup() {
        let f = setup();
        commit_snapshot(&f, "a", "new-a");
        commit_snapshot(&f, "b", "new-b");
        f.base("base/.config/app/a", Some("old-a"))
            .live(".config/app/a", "old-a");
        f.base("base/.config/app/b", Some("old-b"))
            .live(".config/app/b", "old-b");
        let mut ctx = ctx(&f);
        let plan = ctx
            .plan_restore(&[pick("a", Action::Restore), pick("b", Action::Restore)])
            .unwrap();

        // Dies after writing the first file.
        let crash = |stage| match stage {
            Stage::AfterWrite(0) => Err(Error::HomeNotSet),
            _ => Ok(()),
        };
        assert!(ctx.apply_restore_with(plan, &crash).is_err());
        assert_eq!(live(&f, "a").as_deref(), Some("new-a"));
        assert_eq!(live(&f, "b").as_deref(), Some("old-b"));

        let mut ctx = Context::load(f.env.clone()).unwrap();
        let backup = ctx.backups().unwrap().remove(0);
        let undone = ctx.undo_restore(&backup.id).unwrap();

        assert_eq!(
            undone,
            ["base/.config/app/a"],
            "only what was written is put back"
        );
        assert_eq!(live(&f, "a").as_deref(), Some("old-a"));
        assert_eq!(live(&f, "b").as_deref(), Some("old-b"));
    }

    #[test]
    fn a_crash_before_any_write_changes_nothing() {
        let f = setup();
        commit_snapshot(&f, "a", "new");
        f.base("base/.config/app/a", Some("old"))
            .live(".config/app/a", "old");
        let mut ctx = ctx(&f);
        let plan = ctx.plan_restore(&[pick("a", Action::Restore)]).unwrap();

        let crash = |stage| match stage {
            Stage::AfterBackup => Err(Error::HomeNotSet),
            _ => Ok(()),
        };
        assert!(ctx.apply_restore_with(plan, &crash).is_err());

        assert_eq!(live(&f, "a").as_deref(), Some("old"));
        assert_eq!(ctx.backups().unwrap().len(), 1, "the backup is kept");
    }

    #[test]
    fn git_merges_on_its_own_when_it_can() {
        let f = setup();
        record_base_at_commit(&f, "a", "one\ntwo\nthree\n");
        f.live(".config/app/a", "one-mine\ntwo\nthree\n");
        commit_snapshot(&f, "a", "one\ntwo\nthree-theirs\n");

        let ctx = ctx(&f);
        let tool = MergeTool::Command("exit 1".into());
        let merged = ctx.merge("base/.config/app/a", &tool).unwrap().unwrap();

        assert_eq!(
            String::from_utf8(merged.content).unwrap(),
            "one-mine\ntwo\nthree-theirs\n"
        );
    }

    #[test]
    fn the_merge_tool_gets_base_live_and_snapshot() {
        let f = setup();
        record_base_at_commit(&f, "a", "base\n");
        f.live(".config/app/a", "mine\n");
        commit_snapshot(&f, "a", "theirs\n");
        assert!(matches!(
            state_of(&f, "a"),
            State::Conflict {
                mergeable: true,
                ..
            }
        ));

        let tool = MergeTool::Command(r#"cat "$BASE" "$LOCAL" "$REMOTE" > "$MERGED""#.into());
        let merged = ctx(&f).merge("base/.config/app/a", &tool).unwrap().unwrap();

        assert_eq!(merged.content, b"base\nmine\ntheirs\n");
        assert_eq!(
            live(&f, "a").as_deref(),
            Some("mine\n"),
            "merging writes nothing"
        );
    }

    #[test]
    fn a_merge_tool_that_gives_up_resolves_nothing() {
        let f = setup();
        record_base_at_commit(&f, "a", "base\n");
        f.live(".config/app/a", "mine\n");
        commit_snapshot(&f, "a", "theirs\n");

        let tool = MergeTool::Command("exit 1".into());

        assert_eq!(ctx(&f).merge("base/.config/app/a", &tool).unwrap(), None);
        assert_eq!(live(&f, "a").as_deref(), Some("mine\n"));
    }

    #[test]
    fn restore_never_merges_on_its_own() {
        let f = setup();
        record_base_at_commit(&f, "a", "base\n");
        f.live(".config/app/a", "mine\n");
        commit_snapshot(&f, "a", "theirs\n");

        let err = ctx(&f)
            .plan_restore(&[pick("a", Action::Merge)])
            .unwrap_err();

        assert!(matches!(err, Error::NotARestoreAction { .. }), "{err:?}");
    }

    #[test]
    fn a_merge_whose_base_is_gone_says_so_and_merges_two_way() {
        let f = setup();
        record_base_at_commit(&f, "a", "one\ntwo\nthree\n");
        let lost = recorded_commit(&f, "a");
        rewrite_last_commit(&f);
        forget_unreachable(&f);
        f.live(".config/app/a", "one-mine\ntwo\nthree\n");
        commit_snapshot(&f, "a", "one\ntwo\nthree-theirs\n");

        let ctx = ctx(&f);
        assert_eq!(ctx.lost_base("base/.config/app/a").unwrap(), Some(lost));
        let tool = MergeTool::Command(r#"cat "$BASE" "$LOCAL" > "$MERGED""#.into());
        let merged = ctx.merge("base/.config/app/a", &tool).unwrap().unwrap();
        assert_eq!(merged.content, b"one-mine\ntwo\nthree\n", "an empty base");
    }

    #[test]
    fn a_base_git_still_has_or_no_base_at_all_is_not_lost() {
        let f = setup();
        record_base_at_commit(&f, "a", "one\n");
        commit_snapshot(&f, "b", "first sync\n");

        assert_eq!(ctx(&f).lost_base("base/.config/app/a").unwrap(), None);
        assert_eq!(ctx(&f).lost_base("base/.config/app/b").unwrap(), None);
    }

    #[test]
    fn a_base_on_a_rewritten_commit_is_re_pointed_at_the_rewrite() {
        let f = setup();
        record_base_at_commit(&f, "a", "base\n");
        let old = recorded_commit(&f, "a");
        rewrite_last_commit(&f);
        let rewritten = git(&f.repo, &["rev-parse", "HEAD"]).trim().to_string();
        assert_ne!(old, rewritten);

        // Any write heals bases before it starts.
        let mut ctx = ctx(&f);
        let txn = ctx.begin(None).unwrap();
        ctx.finish(txn).unwrap();

        assert_eq!(recorded_commit(&f, "a"), rewritten);
        forget_unreachable(&f);
        f.live(".config/app/a", "mine\n");
        commit_snapshot(&f, "a", "theirs\n");
        let tool = MergeTool::Command(r#"cat "$BASE" > "$MERGED""#.into());
        let merged = ctx.merge("base/.config/app/a", &tool).unwrap().unwrap();
        assert_eq!(merged.content, b"base\n");
    }

    #[test]
    fn a_base_whose_content_is_nowhere_on_the_branch_is_left_alone() {
        let f = setup();
        record_base_at_commit(&f, "a", "base\n");
        let old = recorded_commit(&f, "a");
        // The rewrite changed the snapshot too, as resolving a rebase conflict can.
        f.snapshot_uncommitted("base/.config/app/a", "resolved\n");
        git(
            &f.repo,
            &["commit", "-q", "-a", "--amend", "-m", "rewritten"],
        );

        let mut ctx = ctx(&f);
        let txn = ctx.begin(None).unwrap();
        ctx.finish(txn).unwrap();

        assert_eq!(recorded_commit(&f, "a"), old);
    }

    fn recorded_commit(f: &Fixture, name: &str) -> String {
        ctx(f).state.entries[&format!("base/.config/app/{name}")]
            .commit
            .clone()
    }

    /// Gives HEAD a new id with the same tree, as `git pull --rebase` does to local commits.
    fn rewrite_last_commit(f: &Fixture) {
        git(&f.repo, &["commit", "-q", "--amend", "-m", "rewritten"]);
    }

    /// Lets git collect commits no branch reaches, as it eventually does on its own.
    fn forget_unreachable(f: &Fixture) {
        git(&f.repo, &["reflog", "expire", "--expire=now", "--all"]);
        git(&f.repo, &["gc", "-q", "--prune=now"]);
    }

    #[test]
    fn merge_tool_follows_git_config() {
        let f = setup();
        // An empty value overrides whatever the developer running the tests has set globally.
        git(&f.repo, &["config", "merge.tool", ""]);
        assert_eq!(ctx(&f).merge_tool().unwrap(), None);

        git(&f.repo, &["config", "merge.tool", "vimdiff"]);
        assert_eq!(ctx(&f).merge_tool().unwrap().as_deref(), Some("vimdiff"));
    }

    #[test]
    fn git_only_merges_what_git_can_merge_on_its_own() {
        let f = setup();
        record_base_at_commit(&f, "a", "one\ntwo\nthree\n");
        f.live(".config/app/a", "one-mine\ntwo\nthree\n");
        commit_snapshot(&f, "a", "one\ntwo\nthree-theirs\n");

        let merged = ctx(&f)
            .merge("base/.config/app/a", &MergeTool::GitOnly)
            .unwrap()
            .unwrap();

        assert_eq!(merged.content, b"one-mine\ntwo\nthree-theirs\n");
    }

    #[test]
    fn git_only_opens_no_tool_when_git_cant_merge() {
        let f = setup();
        record_base_at_commit(&f, "a", "base\n");
        f.live(".config/app/a", "mine\n");
        commit_snapshot(&f, "a", "theirs\n");
        // A configured tool that would leave a trace if it ran. The merge runs in a repo of its
        // own, so the setting has to be the user's, not the data repo's.
        let trace = f.dir.path().join("tool-ran");
        let wrapper = git_with_config(
            f.dir.path(),
            &format!(
                "[merge]\n\ttool = trace\n[mergetool \"trace\"]\n\tcmd = \"touch '{}'; false\"\n\ttrustExitCode = true\n",
                trace.display()
            ),
        );
        let env = crate::Env {
            git: wrapper,
            ..f.env.clone()
        };
        let ctx = Context::load(env).unwrap();
        ctx.merge("base/.config/app/a", &MergeTool::Configured)
            .unwrap();
        assert!(trace.exists(), "the tool runs when it's asked for");
        fs::remove_file(&trace).unwrap();

        assert_eq!(
            ctx.merge("base/.config/app/a", &MergeTool::GitOnly)
                .unwrap(),
            None
        );
        assert!(!trace.exists(), "no tool ran");
        assert_eq!(live(&f, "a").as_deref(), Some("mine\n"));
    }

    /// `ctx` with `text` as the person's own git config.
    fn ctx_with_git_config(f: &Fixture, text: &str) -> Context {
        let env = crate::Env {
            git: git_with_config(f.dir.path(), text),
            ..f.env.clone()
        };
        Context::load(env).unwrap()
    }

    // Each of these stops `git merge`, or changes what it writes. A merge that never ran would
    // give back this machine's version, and capturing it would drop the other machine's edits.
    #[test]
    fn the_persons_git_settings_dont_change_a_merge() {
        for settings in [
            "[merge]\n\tff = only\n",
            "[merge]\n\tverifySignatures = true\n",
            "[core]\n\tautocrlf = true\n",
            "[core]\n\tautocrlf = input\n",
        ] {
            let f = setup();
            record_base_at_commit(&f, "a", "1\r\n2\n3\n4\n5\n");
            f.live(".config/app/a", "1\r\nmine\n3\n4\n5\n");
            commit_snapshot(&f, "a", "1\r\n2\n3\n4\ntheirs\n");
            // A tool that says it's done, as git's mergetool does with nothing to merge.
            let tool = MergeTool::Command("true".into());

            let ctx = ctx_with_git_config(&f, settings);
            let merged = ctx.merge("base/.config/app/a", &tool).unwrap().unwrap();

            assert_eq!(
                String::from_utf8(merged.content).unwrap(),
                "1\r\nmine\n3\n4\ntheirs\n",
                "{settings}"
            );
        }
    }

    #[test]
    fn a_merge_git_refuses_for_another_reason_is_an_error_and_opens_no_tool() {
        let f = setup();
        record_base_at_commit(&f, "a", "base\n");
        f.live(".config/app/a", "mine\n");
        commit_snapshot(&f, "a", "theirs\n");
        let trace = f.dir.path().join("tool-ran");
        // A git whose merge fails before it starts.
        let wrapper = f.dir.path().join("failing-git");
        let script = "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = merge ] && { echo no merge today >&2; exit 1; }; done\nexec git \"$@\"\n";
        write_script(&wrapper, script);
        let env = crate::Env {
            git: wrapper,
            ..f.env.clone()
        };
        let ctx = Context::load(env).unwrap();

        for tool in [
            MergeTool::Command(format!("touch '{}'", trace.display())),
            MergeTool::GitOnly,
        ] {
            let err = ctx.merge("base/.config/app/a", &tool).unwrap_err();

            assert!(
                matches!(&err, Error::Git { stderr, .. } if stderr.contains("no merge today")),
                "{err:?}"
            );
        }
        assert!(!trace.exists(), "no tool ran");
    }

    #[test]
    fn an_empty_file_here_merges_on_first_sync() {
        let f = setup();
        f.live(".config/app/a", "");
        commit_snapshot(&f, "a", "theirs\n");

        let merged = ctx(&f)
            .merge("base/.config/app/a", &MergeTool::GitOnly)
            .unwrap()
            .unwrap();

        assert_eq!(merged.content, b"theirs\n");
    }

    // Git leaves out what the file itself ignores, and reads the other name as an option.
    #[test]
    fn a_gitignore_that_ignores_itself_and_a_name_with_a_dash_merge() {
        for name in [".gitignore", "-x"] {
            let f = setup();
            record_base_at_commit(&f, name, "*\n1\n2\n3\n");
            f.live(&format!(".config/app/{name}"), "*\nmine\n2\n3\n");
            commit_snapshot(&f, name, "*\n1\n2\ntheirs\n");

            let merged = ctx(&f)
                .merge(&format!("base/.config/app/{name}"), &MergeTool::GitOnly)
                .unwrap()
                .unwrap();

            let merged = String::from_utf8(merged.content).unwrap();
            assert_eq!(merged, "*\nmine\n2\ntheirs\n", "{name}");
        }
    }

    /// Commits `contents` as the snapshot and records it as this machine's base at that commit,
    /// as a real sync would.
    fn record_base_at_commit(f: &Fixture, name: &str, contents: &str) {
        commit_snapshot(f, name, contents);
        let commit = git(&f.repo, &["rev-parse", "HEAD"]).trim().to_string();
        let mut ctx = ctx(f);
        let repo_path = format!("base/.config/app/{name}");
        ctx.state.record(
            &repo_path,
            Some(file(contents, 0o644)),
            &commit,
            Op::Capture,
            f.env.clock.now(),
        );
        let lock = crate::StateLock::acquire(&f.env, &ctx.state.repo.root_commit).unwrap();
        ctx.state.save(&f.env, &lock).unwrap();
    }

    /// Something at `tool`, as one side has it.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Shape {
        File,
        Folder,
        Link,
    }

    const SHAPES: [Shape; 3] = [Shape::File, Shape::Folder, Shape::Link];

    /// Every change from one shape to another.
    fn changes_of_shape() -> impl Iterator<Item = (Shape, Shape)> {
        SHAPES
            .into_iter()
            .flat_map(|old| SHAPES.into_iter().map(move |new| (old, new)))
            .filter(|(old, new)| old != new)
    }

    fn put_tool(app: &Path, shape: Shape) {
        let tool = app.join("tool");
        if tool.is_dir() && !tool.is_symlink() {
            fs::remove_dir_all(&tool).unwrap();
        } else {
            fs::remove_file(&tool).ok();
        }
        fs::create_dir_all(app).unwrap();
        match shape {
            Shape::File => fs::write(&tool, "a file").unwrap(),
            Shape::Link => symlink("elsewhere", &tool).unwrap(),
            Shape::Folder => {
                fs::create_dir_all(tool.join("deep")).unwrap();
                fs::write(tool.join("a"), "a").unwrap();
                fs::write(tool.join("deep/b"), "b").unwrap();
            }
        }
    }

    fn has_tool(app: &Path, shape: Shape) -> bool {
        let tool = app.join("tool");
        match shape {
            Shape::File => fs::read_to_string(&tool).is_ok_and(|text| text == "a file"),
            Shape::Link => fs::read_link(&tool).is_ok_and(|to| to == Path::new("elsewhere")),
            Shape::Folder => {
                !tool.is_symlink()
                    && fs::read_to_string(tool.join("a")).is_ok_and(|text| text == "a")
                    && fs::read_to_string(tool.join("deep/b")).is_ok_and(|text| text == "b")
            }
        }
    }

    /// A fixture whose `tool` is synced as `shape`, with the folder of each side.
    fn synced_tool(shape: Shape) -> (Fixture, std::path::PathBuf, std::path::PathBuf) {
        let f = setup();
        let here = f.env.home.join(".config/app");
        let there = f.repo.join("base/.config/app");
        put_tool(&here, shape);
        capture_all(&f);
        assert!(has_tool(&there, shape));
        (f, here, there)
    }

    /// Captures everything waiting here: changes, deletions and new files.
    fn capture_all(f: &Fixture) {
        let mut ctx = ctx(f);
        let status = ctx.status().unwrap();
        assert!(status.issues.is_empty(), "{:?}", status.issues);
        let picks: Vec<Pick> = status
            .files
            .iter()
            .filter(|file| !matches!(file.state, State::Clean { .. }))
            .map(|file| Pick {
                repo_path: file.repo_path.clone(),
                action: file.state.actions()[0],
            })
            .collect();
        let plan = ctx.plan_capture(&picks).unwrap();
        ctx.apply_capture(plan).unwrap();
    }

    fn all_clean(f: &Fixture) -> bool {
        let status = f.status();
        !status.is_empty()
            && status
                .values()
                .all(|state| *state == State::Clean { record_base: false })
    }

    #[test]
    fn a_path_that_became_something_else_here_is_captured() {
        for (old, new) in changes_of_shape() {
            // A folder that's a link here is reported instead.
            if (old, new) == (Shape::Folder, Shape::Link) {
                continue;
            }
            let (f, here, there) = synced_tool(old);
            put_tool(&here, new);

            capture_all(&f);

            assert!(has_tool(&there, new), "{old:?} to {new:?}");
            assert!(all_clean(&f), "{old:?} to {new:?}: {:?}", f.status());
            assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
        }
    }

    #[test]
    fn a_path_that_became_something_else_there_is_applied_and_undone() {
        for (old, new) in changes_of_shape() {
            let (f, here, there) = synced_tool(old);
            put_tool(&there, new);
            git(&f.repo, &["add", "-A"]);
            git(&f.repo, &["commit", "-qm", "changed there"]);
            let status = ctx(&f).status().unwrap();
            assert!(status.issues.is_empty(), "{:?}", status.issues);
            let picks: Vec<Pick> = status
                .files
                .iter()
                .map(|file| Pick {
                    repo_path: file.repo_path.clone(),
                    action: file.state.actions()[0],
                })
                .collect();

            let outcome = restore(&f, &picks);

            assert!(has_tool(&here, new), "{old:?} to {new:?}");
            assert!(all_clean(&f), "{old:?} to {new:?}: {:?}", f.status());

            ctx(&f).undo_restore(&outcome.backup.unwrap()).unwrap();

            assert!(has_tool(&here, old), "{new:?} back to {old:?}");
            assert_eq!(f.status().len(), picks.len());
        }
    }

    // An emptied folder stays behind in the repo folder: git doesn't keep it, nor does a clone.
    #[test]
    fn a_file_takes_the_place_of_a_folder_captured_as_deleted_before() {
        let (f, here, there) = synced_tool(Shape::Folder);
        fs::remove_dir_all(here.join("tool")).unwrap();
        capture_all(&f);

        put_tool(&here, Shape::File);
        capture_all(&f);

        assert!(has_tool(&there, Shape::File));
    }

    #[test]
    fn a_file_dotlens_doesnt_track_stops_the_apply_before_anything_changes() {
        let (f, here, there) = synced_tool(Shape::Folder);
        fs::write(here.join("tool/mine"), "not shared").unwrap();
        put_tool(&there, Shape::File);
        commit_snapshot(&f, "other", "new");
        let before = f.status();
        let picks: Vec<Pick> = ["tool", "tool/a", "tool/deep/b", "other"]
            .map(|name| {
                let state = before[&format!(".config/app/{name}")];
                pick(name, state.actions()[0])
            })
            .to_vec();
        let mut ctx = ctx(&f);
        let plan = ctx.plan_restore(&picks).unwrap();

        let err = ctx.apply_restore(plan).unwrap_err();

        let said = err.to_string();
        assert!(said.contains("app/tool/mine"), "{said}");
        assert!(ctx.backups().unwrap().is_empty());
        assert_eq!(f.status(), before);
        assert!(has_tool(&here, Shape::Folder));
        assert_eq!(live(&f, "other"), None);
    }

    // Writing it alone would land where the link goes.
    #[test]
    fn a_file_below_a_link_replaced_there_needs_the_link_deleted_with_it() {
        let (f, here, there) = synced_tool(Shape::Link);
        fs::create_dir_all(here.join("elsewhere")).unwrap();
        put_tool(&there, Shape::Folder);
        git(&f.repo, &["add", "-A"]);
        git(&f.repo, &["commit", "-qm", "changed there"]);
        let mut ctx = ctx(&f);
        let plan = ctx
            .plan_restore(&[pick("tool/a", Action::Restore)])
            .unwrap();

        let err = ctx.apply_restore(plan).unwrap_err();

        assert!(matches!(err, Error::LinkedFolder(_)), "{err:?}");
        assert!(has_tool(&here, Shape::Link));
        assert!(!here.join("elsewhere/a").exists());
    }
}
