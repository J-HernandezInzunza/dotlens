//! What a write will do, as plain data a frontend shows before asking: each file with its diff,
//! what's left out and how to let it in, the commit message. Built next to the engine's plan,
//! which stays opaque so what's applied is what was checked.

use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::Serialize;
use similar::{ChangeTag, TextDiff};

use crate::backup::{BackupKind, Since, UndoPlan};
use crate::capture::{CapturePlan, IgnoreItem, LeftOut, LeftOutReason, Warning};
use crate::compare::Action;
use crate::context::{Context, FileStatus, Status};
use crate::diff::{Direction, FileDiff, manifest_diff};
use crate::manifest::AllowedSecret;
use crate::merge::MergePlan;
use crate::paths::HomePath;
use crate::restore::RestorePlan;
use crate::secrets::mask_lines;
use crate::sync::{CommitInfo, PushFinding, PushPlan};
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaptureView {
    pub items: Vec<CaptureEntry>,
    pub left_out: Vec<LeftOutEntry>,
    /// Paths ignored from now on, on every machine, in the same commit.
    pub ignores: Vec<IgnoreItem>,
    /// Entries no longer tracked, in the same commit; `removed` are their snapshots.
    pub untracks: Vec<IgnoreItem>,
    /// The change to `dotlens.toml` (ignores, `[modes]`); `None` when it doesn't change.
    pub manifest: Option<FileDiff>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaptureEntry {
    pub file: FileStatus,
    pub action: Action,
    /// The file leaves the data repo: deleted here, or declined after another machine added it.
    pub deletes: bool,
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
    /// Chosen files that won't be written.
    pub left_out: Vec<LeftOutEntry>,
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

/// A merge: written here after a backup and captured in one commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergeView {
    pub items: Vec<MergeEntry>,
    /// Results written here but kept out of the commit; they wait in Capture.
    pub left_out: Vec<LeftOutEntry>,
    /// The change to `dotlens.toml` (`[modes]`); `None` when it doesn't change.
    pub manifest: Option<FileDiff>,
    /// `None` when nothing is committed: every result is left out, or already the data repo's.
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergeEntry {
    pub file: FileStatus,
    pub warnings: Vec<Warning>,
    /// From this machine's file to the result: what lands here.
    pub here: FileDiff,
    /// From the data repo's version to the result: what the other machines get.
    pub there: FileDiff,
    /// Lines this machine added since the last sync that the result doesn't keep, secrets
    /// masked.
    pub dropped_here: Vec<String>,
    /// Lines the data repo's version added since the last sync that the result doesn't keep.
    pub dropped_there: Vec<String>,
}

/// Undoing a restore or a merge: what goes back at each path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UndoView {
    pub id: String,
    pub kind: BackupKind,
    pub at: Timestamp,
    pub items: Vec<UndoEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UndoEntry {
    pub path: HomePath,
    pub repo_path: String,
    /// The restore created the file; undoing removes it.
    pub deletes: bool,
    /// For a link to a folder, whose copy is here now: how many files of the copy go.
    pub copies: usize,
    /// From what's here to what goes back.
    pub diff: FileDiff,
    /// The data repo's version moved since: putting this back makes this machine differ from it.
    pub since: Option<Since>,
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
                deletes: item.live.is_none(),
                warnings: item.warnings.clone(),
            });
        }
        let left_out = plan
            .left_out()
            .iter()
            .map(|left_out| left_out_entry(status, left_out))
            .collect::<Result<_>>()?;
        // Choices can leave it as it was: new files its lists take already.
        let manifest = match ctx.capture_manifest(plan)? {
            Some(text) => {
                Some(manifest_diff(ctx.repo(), &text)?).filter(|diff| !diff.hunks.is_empty())
            }
            None => None,
        };
        Ok(CaptureView {
            items,
            left_out,
            ignores: plan.ignores().to_vec(),
            untracks: plan.untracks().to_vec(),
            manifest,
            message: plan.message().to_string(),
        })
    }
}

impl RestoreView {
    /// `status` is the one the plan's picks came from.
    pub fn new(ctx: &Context, plan: &RestorePlan, status: &Status) -> Result<RestoreView> {
        let mut items = Vec::new();
        for item in plan.items() {
            let file = planned(status, &item.repo_path)?;
            items.push(RestoreEntry {
                file: file.clone(),
                action: item.action,
                deletes: item.write.is_none(),
                diff: ctx.diff(file, Direction::ToHome)?,
            });
        }
        let left_out = plan
            .left_out()
            .iter()
            .map(|left_out| left_out_entry(status, left_out))
            .collect::<Result<_>>()?;
        Ok(RestoreView { items, left_out })
    }
}

impl MergeView {
    /// `status` is the one the plan's results came from.
    pub fn new(ctx: &Context, plan: &MergePlan, status: &Status) -> Result<MergeView> {
        let mut items = Vec::new();
        for item in plan.items() {
            let file = planned(status, &item.repo_path)?;
            let (here, there) = ctx.diff_merge(item)?;
            let (base, _) = ctx.base_content(&item.repo_path)?;
            let live = fs_read(&item.path.under(&ctx.env().home))?;
            let snapshot = fs_read(&ctx.repo().join(&item.repo_path))?;
            items.push(MergeEntry {
                file: file.clone(),
                warnings: item.warnings.clone(),
                here,
                there,
                dropped_here: dropped(&base, &live, &item.content),
                dropped_there: dropped(&base, &snapshot, &item.content),
            });
        }
        let left_out = plan
            .left_out()
            .iter()
            .map(|left_out| left_out_entry(status, left_out))
            .collect::<Result<_>>()?;
        let manifest = match ctx.merge_manifest(plan)? {
            Some(text) => Some(manifest_diff(ctx.repo(), &text)?),
            None => None,
        };
        Ok(MergeView {
            items,
            left_out,
            manifest,
            message: plan.commits().then(|| plan.message().to_string()),
        })
    }
}

/// A left-out file with the `[[secrets.allow]]` entries that let each finding in.
fn left_out_entry(status: &Status, left_out: &LeftOut) -> Result<LeftOutEntry> {
    let allow = match &left_out.reason {
        LeftOutReason::Secrets { findings } => findings
            .iter()
            .map(|finding| AllowedSecret {
                file: left_out.repo_path.clone(),
                rule: finding.rule.to_string(),
                fingerprint: finding.fingerprint.clone(),
            })
            .collect(),
        _ => Vec::new(),
    };
    Ok(LeftOutEntry {
        file: planned(status, &left_out.repo_path)?.clone(),
        reason: left_out.reason.clone(),
        allow,
    })
}

/// Lines `side` added to `base` that `result` doesn't have, each counted once per time it was
/// added. Masked as the diffs are. Every text is split by `str::lines`, as the masking is, so
/// the indexes agree (a lone carriage return stays inside its line). An added line that equals
/// one the result keeps from elsewhere (`fi`, `}`) isn't caught.
fn dropped(base: &[u8], side: &[u8], result: &[u8]) -> Vec<String> {
    let (base, side, result) = (
        String::from_utf8_lossy(base),
        String::from_utf8_lossy(side),
        String::from_utf8_lossy(result),
    );
    let mut kept: BTreeMap<&str, usize> = BTreeMap::new();
    for line in result.lines() {
        *kept.entry(line).or_default() += 1;
    }
    let masked = mask_lines(&side);
    let base_lines: Vec<&str> = base.lines().collect();
    let side_lines: Vec<&str> = side.lines().collect();
    let mut dropped = Vec::new();
    for change in TextDiff::from_slices(&base_lines, &side_lines).iter_all_changes() {
        let (ChangeTag::Insert, Some(index)) = (change.tag(), change.new_index()) else {
            continue;
        };
        match kept.get_mut(change.value()) {
            Some(count) if *count > 0 => *count -= 1,
            _ => dropped.push(masked[index].clone()),
        }
    }
    dropped
}

fn fs_read(path: &std::path::Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|source| Error::Read {
        path: path.to_path_buf(),
        source,
    })
}

impl UndoView {
    pub fn new(ctx: &Context, plan: &UndoPlan) -> Result<UndoView> {
        // A folder's copies are counted on the link that takes their place.
        let paths: Vec<&HomePath> = plan.items.iter().map(|item| &item.entry.path).collect();
        let below = |path: &HomePath| paths.iter().filter(|p| path.contains(p)).count();
        let copied = |path: &HomePath| {
            plan.kind == BackupKind::Track && paths.iter().any(|link| link.contains(path))
        };
        let items = plan
            .items
            .iter()
            .filter(|item| !copied(&item.entry.path))
            .map(|item| -> Result<UndoEntry> {
                Ok(UndoEntry {
                    path: item.entry.path.clone(),
                    repo_path: item.entry.repo_path.clone(),
                    deletes: item.entry.before.is_none(),
                    copies: below(&item.entry.path),
                    diff: ctx.diff_undo(plan, item)?,
                    since: item.since.clone(),
                })
            })
            .collect::<Result<_>>()?;
        Ok(UndoView {
            id: plan.id.clone(),
            kind: plan.kind,
            at: plan.at,
            items,
        })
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
    use crate::context::tests::{Fixture, chmod};
    use crate::diff::{LineKind, Side};
    use crate::git::tests::git;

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
            .plan_restore(&[pick("base/.config/app/gone", Action::DeleteHere)])
            .unwrap();

        assert!(matches!(
            CaptureView::new(&ctx, &capture, &stale),
            Err(Error::NotInStatus(path)) if path == "base/.config/app/rc"
        ));
        assert!(matches!(
            RestoreView::new(&ctx, &restore, &stale),
            Err(Error::NotInStatus(path)) if path == "base/.config/app/gone"
        ));
    }

    #[test]
    fn a_restore_view_flags_deletions() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.live(".config/app/rc", "a = 1\n")
            .snapshot("base/.config/app/rc", "a = 2\n")
            .base("base/.config/app/rc", Some("a = 1\n"));
        fx.live(".config/app/gone", "old\n")
            .base("base/.config/app/gone", Some("old\n"));
        let ctx = Context::load(fx.env.clone()).unwrap();
        let status = ctx.status().unwrap();
        let plan = ctx
            .plan_restore(&[
                pick("base/.config/app/rc", Action::Restore),
                pick("base/.config/app/gone", Action::DeleteHere),
            ])
            .unwrap();

        let view = RestoreView::new(&ctx, &plan, &status).unwrap();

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
    fn a_merge_view_shows_both_sides_and_the_lines_that_dont_survive() {
        use crate::merge::tests::{A, both_changed, merged};

        let fx = both_changed("one\ntwo\n", "one\ntwo\nmine\n", "one\ntwo\ntheirs\n");
        // Both added a last line; the tool keeps this machine's.
        let result = merged(&fx, r#"cp "$LOCAL" "$MERGED""#);
        let ctx = Context::load(fx.env.clone()).unwrap();
        let status = ctx.status().unwrap();
        let plan = ctx.plan_merge(&[result]).unwrap();

        let view = MergeView::new(&ctx, &plan, &status).unwrap();

        let item = &view.items[0];
        assert_eq!(item.file.repo_path, A);
        assert!(item.here.hunks.is_empty(), "nothing changes here");
        assert_eq!(changes(&item.there), ["-theirs", "+mine"]);
        assert!(item.dropped_here.is_empty());
        assert_eq!(item.dropped_there, ["theirs"]);
        assert!(view.left_out.is_empty());
        assert!(
            view.message
                .as_deref()
                .is_some_and(|m| m.starts_with("Merge `~/.config/app/a` on test-mac"))
        );
        insta::assert_json_snapshot!("merge_view", view);
    }

    #[test]
    fn a_merge_view_masks_dropped_secrets_and_lists_what_is_left_out() {
        use crate::merge::tests::{both_changed, merged};

        let fx = both_changed(
            "one\n",
            &format!("one\nTOKEN={}\n", token()),
            "one\ntheirs\n",
        );
        // The tool drops this machine's new line and keeps the other side.
        let result = merged(&fx, r#"cp "$REMOTE" "$MERGED""#);
        let ctx = Context::load(fx.env.clone()).unwrap();
        let status = ctx.status().unwrap();
        let plan = ctx.plan_merge(&[result]).unwrap();

        let view = MergeView::new(&ctx, &plan, &status).unwrap();

        let dropped = &view.items[0].dropped_here;
        assert_eq!(dropped.len(), 1);
        assert!(dropped[0].starts_with("TOKEN="), "{dropped:?}");
        assert!(!dropped[0].contains(&token()), "{dropped:?}");
        assert_eq!(view.message, None, "the result is the data repo's version");
    }

    #[test]
    fn an_undo_view_diffs_what_is_here_against_what_goes_back() {
        use crate::merge::tests::{A, both_changed, merged};

        let fx = both_changed(
            "one\ntwo\nthree\n",
            "ONE\ntwo\nthree\n",
            "one\ntwo\nTHREE\n",
        );
        let result = merged(&fx, "exit 1");
        let mut ctx = Context::load(fx.env.clone()).unwrap();
        let plan = ctx.plan_merge(&[result]).unwrap();
        let id = ctx.apply_merge(plan).unwrap().backup;
        let plan = ctx.plan_undo(&id).unwrap();

        let view = UndoView::new(&ctx, &plan).unwrap();

        assert_eq!(view.kind, crate::backup::BackupKind::Merge);
        let item = &view.items[0];
        assert_eq!(item.repo_path, A);
        assert!(!item.deletes);
        assert_eq!(changes(&item.diff), ["-THREE", "+three"]);
        assert!(item.since.as_ref().is_some_and(|since| !since.pushed));
        insta::assert_json_snapshot!(
            "undo_view",
            view,
            { ".id" => "[id]", ".items[].since.commit" => "[commit]" }
        );
    }

    #[test]
    fn dropped_lines_split_every_side_the_same_way() {
        // A lone carriage return isn't a line end for the masking; it mustn't be for the diff.
        let dropped = dropped(b"x\n", b"x\na\rb\nc\n", b"x\n");

        assert_eq!(dropped, ["a\rb", "c"]);
    }

    #[test]
    fn a_capture_view_flags_deletions_and_shows_the_dotlens_toml_lines() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.live(".config/app/rc", "a = 2\n")
            .snapshot("base/.config/app/rc", "a = 1\n")
            .base("base/.config/app/rc", Some("a = 1\n"));
        chmod(&fx.env.home.join(".config/app/rc"), 0o600);
        fx.snapshot("base/.config/app/gone", "old\n")
            .base("base/.config/app/gone", Some("old\n"));
        fx.live(".config/app/cache/x", "x\n");
        let ctx = Context::load(fx.env.clone()).unwrap();
        let status = ctx.status().unwrap();
        let cache = HomePath::try_from("~/.config/app/cache".to_string()).unwrap();
        let plan = ctx
            .plan_capture_and_ignore(
                &[
                    pick("base/.config/app/rc", Action::Capture),
                    pick("base/.config/app/gone", Action::CaptureDeletion),
                ],
                &[cache],
            )
            .unwrap();

        let view = CaptureView::new(&ctx, &plan, &status).unwrap();

        let deletes: Vec<(&str, bool)> = view
            .items
            .iter()
            .map(|item| (item.file.repo_path.as_str(), item.deletes))
            .collect();
        assert_eq!(
            deletes,
            [
                ("base/.config/app/gone", true),
                ("base/.config/app/rc", false)
            ]
        );
        let lines = changes(view.manifest.as_ref().expect("dotlens.toml changes"));
        assert!(
            lines.contains(&"+ignore = [\"/cache/\"]".to_string()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"+\"base/.config/app/rc\" = \"0600\"".to_string()),
            "{lines:?}"
        );

        let plan = ctx
            .plan_capture(&[pick("base/.config/app/gone", Action::CaptureDeletion)])
            .unwrap();
        let view = CaptureView::new(&ctx, &plan, &status).unwrap();
        assert_eq!(view.manifest, None, "nothing in dotlens.toml changes");
    }

    #[test]
    fn a_merge_view_shows_the_dotlens_toml_line_for_this_machines_mode() {
        use crate::merge::tests::{A, both_changed, merged};

        let fx = both_changed(
            "one\ntwo\nthree\n",
            "ONE\ntwo\nthree\n",
            "one\ntwo\nTHREE\n",
        );
        chmod(&fx.env.home.join(".config/app/a"), 0o600);
        let result = merged(&fx, "exit 1");
        let ctx = Context::load(fx.env.clone()).unwrap();
        let status = ctx.status().unwrap();
        let plan = ctx.plan_merge(&[result]).unwrap();

        let view = MergeView::new(&ctx, &plan, &status).unwrap();

        let lines = changes(view.manifest.as_ref().expect("dotlens.toml changes"));
        assert!(lines.contains(&format!("+\"{A}\" = \"0600\"")), "{lines:?}");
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
            .plan_restore(&[pick("base/.config/app/gone", Action::DeleteHere)])
            .unwrap();
        insta::assert_json_snapshot!(
            "restore_view",
            RestoreView::new(&ctx, &plan, &status).unwrap()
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
