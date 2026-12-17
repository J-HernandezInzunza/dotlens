//! What a write will do, as plain data a frontend shows before asking: each file with its diff,
//! what's left out and how to let it in, the commit message. Built next to the engine's plan,
//! which stays opaque so what's applied is what was checked.

use serde::Serialize;

use crate::capture::{CapturePlan, IgnoreItem, LeftOutReason, Warning};
use crate::compare::Action;
use crate::context::{Context, FileStatus, Status};
use crate::diff::{Direction, FileDiff};
use crate::manifest::AllowedSecret;
use crate::restore::{Merged, RestorePlan};
use crate::sync::{CommitInfo, PushFinding, PushPlan};
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaptureView {
    pub items: Vec<CaptureEntry>,
    pub left_out: Vec<LeftOutEntry>,
    /// Paths ignored from now on, on every machine, in the same commit.
    pub ignores: Vec<IgnoreItem>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaptureEntry {
    pub file: FileStatus,
    pub action: Action,
    pub warnings: Vec<Warning>,
    /// From the snapshot to what's live.
    pub diff: FileDiff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftOutEntry {
    pub file: FileStatus,
    pub reason: LeftOutReason,
    /// For each secret finding, in order, the `[[secrets.allow]]` entry that lets it in.
    pub allow: Vec<AllowedSecret>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestoreView {
    pub items: Vec<RestoreEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RestoreEntry {
    pub file: FileStatus,
    pub action: Action,
    /// The live file is deleted (after a backup).
    pub deletes: bool,
    /// From what's live to what gets written: the snapshot, or the merge result.
    pub diff: FileDiff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PushView {
    pub remote: String,
    pub branch: String,
    /// Nothing from this branch has been pushed before.
    pub first: bool,
    /// Commits the remote has that this machine doesn't, as of the plan's fetch.
    pub behind: usize,
    /// Oldest first.
    pub commits: Vec<CommitInfo>,
    pub findings: Vec<PushFinding>,
}

impl CaptureView {
    /// `status` is the one the plan's picks came from.
    pub fn new(ctx: &Context, plan: &CapturePlan, status: &Status) -> Result<CaptureView> {
        let mut items = Vec::new();
        for item in plan.items() {
            let file = planned(status, &item.repo_path)?;
            items.push(CaptureEntry {
                diff: ctx.diff(file, Direction::ToRepo)?,
                file: file.clone(),
                action: item.action,
                warnings: item.warnings.clone(),
            });
        }
        let left_out = plan
            .left_out()
            .iter()
            .map(|left_out| -> Result<LeftOutEntry> {
                let allow = match &left_out.reason {
                    LeftOutReason::Secrets { findings } => findings
                        .iter()
                        .map(|finding| AllowedSecret {
                            file: left_out.repo_path.clone(),
                            rule: finding.rule.to_string(),
                            fingerprint: finding.fingerprint.clone(),
                        })
                        .collect(),
                    LeftOutReason::TooLarge { .. } => Vec::new(),
                };
                Ok(LeftOutEntry {
                    file: planned(status, &left_out.repo_path)?.clone(),
                    reason: left_out.reason.clone(),
                    allow,
                })
            })
            .collect::<Result<_>>()?;
        Ok(CaptureView {
            items,
            left_out,
            ignores: plan.ignores().to_vec(),
            message: plan.message().to_string(),
        })
    }
}

impl RestoreView {
    /// `status` is the one the plan's picks came from; `merged` the merge results it was planned
    /// with.
    pub fn new(
        ctx: &Context,
        plan: &RestorePlan,
        status: &Status,
        merged: &[Merged],
    ) -> Result<RestoreView> {
        let mut items = Vec::new();
        for item in plan.items() {
            let file = planned(status, &item.repo_path)?;
            let diff = match merged.iter().find(|m| m.repo_path == item.repo_path) {
                Some(result) => ctx.diff_merged(file, result)?,
                None => ctx.diff(file, Direction::ToHome)?,
            };
            items.push(RestoreEntry {
                file: file.clone(),
                action: item.action,
                deletes: item.write.is_none(),
                diff,
            });
        }
        Ok(RestoreView { items })
    }
}

impl PushView {
    pub fn new(plan: &PushPlan) -> PushView {
        PushView {
            remote: plan.remote().to_string(),
            branch: plan.branch().to_string(),
            first: plan.is_first(),
            behind: plan.behind(),
            commits: plan.commits().to_vec(),
            findings: plan.findings().to_vec(),
        }
    }
}

/// The status of a planned path. A status from before the plan (a frontend that refreshed in
/// between) may not have it; then the view can't be built and the plan should be made again.
fn planned<'a>(status: &'a Status, repo_path: &str) -> Result<&'a FileStatus> {
    status
        .files
        .iter()
        .find(|file| file.repo_path == repo_path)
        .ok_or_else(|| Error::NotInStatus(repo_path.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Pick;
    use crate::context::tests::Fixture;
    use crate::diff::{LineKind, Side};
    use crate::git::tests::git;
    use crate::restore::MergeTool;

    const MANIFEST: &str = r#"version = 1
[profiles.base]
[[entry]]
profile = "base"
target = "~/.config/app"
"#;

    fn token() -> String {
        format!("ghp_{}", "a1B2".repeat(9))
    }

    fn pick(repo_path: &str, action: Action) -> Pick {
        Pick {
            repo_path: repo_path.into(),
            action,
        }
    }

    /// The diff's changed lines, marked `-` or `+`.
    fn changes(diff: &FileDiff) -> Vec<String> {
        diff.hunks
            .iter()
            .flat_map(|hunk| &hunk.lines)
            .filter_map(|line| match line.kind {
                LineKind::Context => None,
                LineKind::Removed => Some(format!("-{}", line.text)),
                LineKind::Added => Some(format!("+{}", line.text)),
            })
            .collect()
    }

    #[test]
    fn a_capture_view_has_each_file_with_its_diff_what_is_left_out_and_the_message() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.live(".config/app/rc", "a = 2\n")
            .snapshot("base/.config/app/rc", "a = 1\n")
            .base("base/.config/app/rc", Some("a = 1\n"));
        fx.snapshot("base/.config/app/gone", "old\n")
            .base("base/.config/app/gone", Some("old\n"));
        fx.live(".config/app/env", &format!("TOKEN={}\n", token()));
        let ctx = Context::load(fx.env.clone()).unwrap();
        let status = ctx.status().unwrap();
        let plan = ctx
            .plan_capture(&[
                pick("base/.config/app/rc", Action::Capture),
                pick("base/.config/app/gone", Action::CaptureDeletion),
                pick("base/.config/app/env", Action::Track),
            ])
            .unwrap();

        let view = CaptureView::new(&ctx, &plan, &status).unwrap();

        let items: Vec<(&str, Action, Vec<String>)> = view
            .items
            .iter()
            .map(|item| {
                (
                    item.file.repo_path.as_str(),
                    item.action,
                    changes(&item.diff),
                )
            })
            .collect();
        assert_eq!(
            items,
            [
                (
                    "base/.config/app/gone",
                    Action::CaptureDeletion,
                    vec!["-old".to_string()]
                ),
                (
                    "base/.config/app/rc",
                    Action::Capture,
                    vec!["-a = 1".to_string(), "+a = 2".to_string()]
                ),
            ]
        );
        assert_eq!(view.items[0].diff.new, Side::Absent);

        assert_eq!(view.left_out.len(), 1);
        let left_out = &view.left_out[0];
        assert_eq!(left_out.file.repo_path, "base/.config/app/env");
        let LeftOutReason::Secrets { findings } = &left_out.reason else {
            panic!("{:?}", left_out.reason)
        };
        assert_eq!(
            left_out.allow,
            [AllowedSecret {
                file: "base/.config/app/env".into(),
                rule: findings[0].rule.into(),
                fingerprint: findings[0].fingerprint.clone(),
            }]
        );
        assert_eq!(view.message, plan.message());
    }

    #[test]
    fn a_view_built_with_a_status_missing_the_planned_paths_is_an_error() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.live(".config/app/rc", "a = 2\n")
            .snapshot("base/.config/app/rc", "a = 1\n")
            .base("base/.config/app/rc", Some("a = 1\n"));
        fx.live(".config/app/gone", "old\n")
            .base("base/.config/app/gone", Some("old\n"));
        let ctx = Context::load(fx.env.clone()).unwrap();
        let stale = Status::default();

        let capture = ctx
            .plan_capture(&[pick("base/.config/app/rc", Action::Capture)])
            .unwrap();
        let restore = ctx
            .plan_restore(&[pick("base/.config/app/gone", Action::DeleteHere)], &[])
            .unwrap();

        assert!(matches!(
            CaptureView::new(&ctx, &capture, &stale),
            Err(Error::NotInStatus(path)) if path == "base/.config/app/rc"
        ));
        assert!(matches!(
            RestoreView::new(&ctx, &restore, &stale, &[]),
            Err(Error::NotInStatus(path)) if path == "base/.config/app/gone"
        ));
    }

    #[test]
    fn a_restore_view_flags_deletions_and_diffs_merges_against_the_result() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.live(".config/app/rc", "a = 1\n")
            .snapshot("base/.config/app/rc", "a = 2\n")
            .base("base/.config/app/rc", Some("a = 1\n"));
        fx.live(".config/app/gone", "old\n")
            .base("base/.config/app/gone", Some("old\n"));
        fx.live(".config/app/both", "here\n")
            .snapshot("base/.config/app/both", "there\n")
            .base("base/.config/app/both", Some("before\n"));
        let ctx = Context::load(fx.env.clone()).unwrap();
        let status = ctx.status().unwrap();
        let tool = MergeTool::Command(r#"cat "$LOCAL" "$REMOTE" > "$MERGED""#.into());
        let merged = ctx.merge("base/.config/app/both", &tool).unwrap().unwrap();
        let plan = ctx
            .plan_restore(
                &[
                    pick("base/.config/app/rc", Action::Restore),
                    pick("base/.config/app/gone", Action::DeleteHere),
                    pick("base/.config/app/both", Action::Merge),
                ],
                std::slice::from_ref(&merged),
            )
            .unwrap();

        let view = RestoreView::new(&ctx, &plan, &status, &[merged]).unwrap();

        let items: Vec<(&str, Action, bool, Vec<String>)> = view
            .items
            .iter()
            .map(|item| {
                (
                    item.file.repo_path.as_str(),
                    item.action,
                    item.deletes,
                    changes(&item.diff),
                )
            })
            .collect();
        assert_eq!(
            items,
            [
                (
                    "base/.config/app/both",
                    Action::Merge,
                    false,
                    vec!["+there".to_string()]
                ),
                (
                    "base/.config/app/gone",
                    Action::DeleteHere,
                    true,
                    vec!["-old".to_string()]
                ),
                (
                    "base/.config/app/rc",
                    Action::Restore,
                    false,
                    vec!["-a = 1".to_string(), "+a = 2".to_string()]
                ),
            ]
        );
    }

    #[test]
    fn a_push_view_lists_each_commit_with_its_time_and_files_and_the_findings() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        let hub = fx.dir.path().join("hub.git");
        let hub = hub.to_str().unwrap();
        git(fx.dir.path(), &["init", "-q", "--bare", "-b", "main", hub]);
        git(&fx.repo, &["remote", "add", "origin", hub]);
        git(&fx.repo, &["push", "-q", "-u", "origin", "main"]);
        fx.snapshot_uncommitted("base/.config/app/rc", "a = 1\n");
        fx.snapshot_uncommitted("base/.config/app/env", &format!("TOKEN={}\n", token()));
        git(&fx.repo, &["add", "-A"]);
        git(
            &fx.repo,
            &[
                "commit",
                "-q",
                "--date=2026-12-17T14:32:00Z",
                "-m",
                "Capture 2 files from mini\n\nMachine: mini",
            ],
        );
        let ctx = Context::load(fx.env.clone()).unwrap();

        let view = PushView::new(&ctx.plan_push().unwrap());

        assert_eq!(
            (view.remote.as_str(), view.branch.as_str()),
            ("origin", "main")
        );
        assert!(!view.first);
        assert_eq!(view.behind, 0);
        assert_eq!(view.commits.len(), 1);
        let commit = &view.commits[0];
        assert_eq!(commit.subject, "Capture 2 files from mini");
        assert_eq!(commit.machine.as_deref(), Some("mini"));
        assert_eq!(commit.time.to_string(), "2026-12-17T14:32:00Z");
        assert_eq!(
            commit.files,
            ["base/.config/app/env", "base/.config/app/rc"]
        );
        assert_eq!(view.findings.len(), 1);
        assert_eq!(view.findings[0].path, "base/.config/app/env");
    }

    #[test]
    fn the_plan_views_as_json() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.live(".config/app/rc", "a = 2\n")
            .snapshot("base/.config/app/rc", "a = 1\n")
            .base("base/.config/app/rc", Some("a = 1\n"));
        fx.live(".config/app/env", &format!("TOKEN={}\n", token()));
        fx.live(".config/app/gone", "old\n")
            .base("base/.config/app/gone", Some("old\n"));
        let ctx = Context::load(fx.env.clone()).unwrap();
        let status = ctx.status().unwrap();

        let plan = ctx
            .plan_capture(&[
                pick("base/.config/app/rc", Action::Capture),
                pick("base/.config/app/env", Action::Track),
            ])
            .unwrap();
        insta::assert_json_snapshot!(
            "capture_view",
            CaptureView::new(&ctx, &plan, &status).unwrap()
        );

        let plan = ctx
            .plan_restore(&[pick("base/.config/app/gone", Action::DeleteHere)], &[])
            .unwrap();
        insta::assert_json_snapshot!(
            "restore_view",
            RestoreView::new(&ctx, &plan, &status, &[]).unwrap()
        );

        let hub = fx.dir.path().join("hub.git");
        let hub = hub.to_str().unwrap();
        git(fx.dir.path(), &["init", "-q", "--bare", "-b", "main", hub]);
        git(&fx.repo, &["remote", "add", "origin", hub]);
        git(&fx.repo, &["push", "-q", "-u", "origin", "main"]);
        fx.snapshot_uncommitted("base/.config/app/env", &format!("TOKEN={}\n", token()));
        git(&fx.repo, &["add", "-A"]);
        git(
            &fx.repo,
            &[
                "commit",
                "-q",
                "--date=2026-12-17T14:32:00Z",
                "-m",
                "Capture 1 file from mini\n\nMachine: mini",
            ],
        );
        let ctx = Context::load(fx.env.clone()).unwrap();
        insta::assert_json_snapshot!(
            "push_view",
            PushView::new(&ctx.plan_push().unwrap()),
            {
                ".commits[].id" => "[commit]",
                ".findings[].commit" => "[commit]",
            }
        );
    }
}
