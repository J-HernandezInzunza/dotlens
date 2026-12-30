//! Diffs between a live file and its snapshot, for frontends to render. Secrets are masked here,
//! so no frontend ever holds a secret value it could show.

use serde::Serialize;

use std::path::Path;

use crate::compare::FileState;
use crate::content::{Content, read_live};
use crate::context::{Context, FileStatus};
use crate::manifest::{MANIFEST_FILE, Manifest};
use crate::merge::MergeItem;
use crate::paths::Mode;
use crate::secrets::mask_lines;
use crate::{Result, fs_util};
use similar::{ChangeTag, TextDiff};

/// Lines of unchanged text shown around each change.
const CONTEXT_LINES: usize = 3;
/// Git's binary check: a NUL byte in the first 8,000 bytes.
pub(crate) const BINARY_CHECK_BYTES: usize = 8000;

/// Which way the change goes, so removed and added lines read the right way round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Capture: from the snapshot to what's live.
    ToRepo,
    /// Restore: from what's live to the snapshot.
    ToHome,
}

/// One side of a diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Side {
    Absent,
    Text {
        mode: Mode,
    },
    /// Not valid UTF-8, or a NUL byte near the start: no lines are shown.
    Binary {
        mode: Mode,
        bytes: u64,
    },
    /// A link and its target, masked like a line of text.
    Link {
        target: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileDiff {
    pub repo_path: String,
    pub old: Side,
    pub new: Side,
    /// Empty unless both sides are text or absent and the text differs.
    pub hunks: Vec<Hunk>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hunk {
    /// 1-based, as in a unified diff; 0 when the side has no lines.
    pub old_start: usize,
    pub old_len: usize,
    pub new_start: usize,
    pub new_len: usize,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Line {
    pub kind: LineKind,
    /// Without its line ending, secrets masked.
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Context,
    Removed,
    Added,
}

/// A conflict's two sides since the last sync, each from the base.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConflictDiff {
    /// The base to this machine's file.
    pub here: FileDiff,
    /// The base to the data repo's version.
    pub there: FileDiff,
    pub base: BaseKind,
}

/// Where a conflict's diffs start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BaseKind {
    /// The version both machines last agreed on.
    Recorded,
    /// This machine never synced the file: each side shows whole.
    FirstSync,
    /// The last sync's commit is gone from git (a rewritten history): each side shows whole.
    Lost { commit: String },
}

impl Context {
    /// The difference between `file`'s live copy and its snapshot, read now. The snapshot side
    /// shows the mode the repo stores, not the repo copy's own.
    pub fn diff(&self, file: &FileStatus, direction: Direction) -> Result<FileDiff> {
        let (live, snapshot) = self.read_sides(file)?;
        let (old, new) = match direction {
            Direction::ToRepo => (&snapshot, &live),
            Direction::ToHome => (&live, &snapshot),
        };
        Ok(diff_contents(&file.repo_path, old, new))
    }

    /// What each side of a conflict changed since the last sync: the base to this machine's
    /// file, and the base to the data repo's version.
    pub fn diff_conflict(&self, file: &FileStatus) -> Result<ConflictDiff> {
        let (live, snapshot) = self.read_sides(file)?;
        let (base, kind) = match self.state.entries.get(&file.repo_path) {
            None => (Content::Absent, BaseKind::FirstSync),
            Some(record) => match &record.state {
                None => (Content::Absent, BaseKind::Recorded),
                Some(state) => match self.base_content(&file.repo_path)? {
                    (_, Some(commit)) => (Content::Absent, BaseKind::Lost { commit }),
                    (None, None) => (Content::Absent, BaseKind::FirstSync),
                    (Some(bytes), None) => match state {
                        FileState::File { mode, .. } => {
                            (Content::File(bytes, *mode), BaseKind::Recorded)
                        }
                        FileState::Symlink { .. } => (
                            Content::Link(String::from_utf8_lossy(&bytes).into_owned()),
                            BaseKind::Recorded,
                        ),
                    },
                },
            },
        };
        Ok(ConflictDiff {
            here: diff_contents(&file.repo_path, &base, &live),
            there: diff_contents(&file.repo_path, &base, &snapshot),
            base: kind,
        })
    }

    /// `file`'s live copy and its snapshot, the snapshot with the mode the repo stores.
    fn read_sides(&self, file: &FileStatus) -> Result<(Content, Content)> {
        let live = read_live(&file.path.under(&self.env.home))?;
        let mut snapshot = self.read_snapshot(&file.repo_path)?;
        if let (Content::File(_, mode), Some(FileState::File { mode: stored, .. })) =
            (&mut snapshot, &file.snapshot)
        {
            *mode = *stored;
        }
        Ok((live, snapshot))
    }

    /// What a merge changes on each side: this machine's file to the result (what lands here),
    /// and the data repo's version to the result (what the other machines get).
    pub fn diff_merge(&self, item: &MergeItem) -> Result<(FileDiff, FileDiff)> {
        let live = read_live(&item.path.under(&self.env.home))?;
        let mut snapshot = self.read_snapshot(&item.repo_path)?;
        if let (Content::File(_, mode), FileState::File { mode: stored, .. }) =
            (&mut snapshot, &item.snapshot)
        {
            *mode = *stored;
        }
        let result = Content::File(item.content.clone(), item.write_mode());
        Ok((
            diff_contents(&item.repo_path, &live, &result),
            diff_contents(&item.repo_path, &snapshot, &result),
        ))
    }
}

/// The change to `dotlens.toml`: its text in the repo now to `new`.
pub(crate) fn manifest_diff(repo: &Path, new: &str) -> Result<FileDiff> {
    let old = fs_util::read(&Manifest::path(repo))?;
    let text = |text: &str| Content::File(text.as_bytes().to_vec(), Mode::from_bits(0o644));
    Ok(diff_contents(MANIFEST_FILE, &text(&old), &text(new)))
}

pub(crate) fn diff_contents(repo_path: &str, old: &Content, new: &Content) -> FileDiff {
    let (old_side, old_text) = side(old);
    let (new_side, new_text) = side(new);
    let hunks = match (old_text, new_text) {
        (Some(old_text), Some(new_text)) => hunks(old_text, new_text),
        _ => Vec::new(),
    };
    FileDiff {
        repo_path: repo_path.to_string(),
        old: old_side,
        new: new_side,
        hunks,
    }
}

/// What a side shows, and its text when lines can be compared (empty for an absent side).
fn side(content: &Content) -> (Side, Option<&str>) {
    match content {
        Content::Absent => (Side::Absent, Some("")),
        Content::Link(target) => {
            let shown = mask_lines(target).concat();
            (Side::Link { target: shown }, None)
        }
        Content::File(bytes, mode) => {
            let head = &bytes[..bytes.len().min(BINARY_CHECK_BYTES)];
            match std::str::from_utf8(bytes) {
                Ok(text) if !head.contains(&0) => (Side::Text { mode: *mode }, Some(text)),
                _ => (
                    Side::Binary {
                        mode: *mode,
                        bytes: bytes.len() as u64,
                    },
                    None,
                ),
            }
        }
    }
}

fn hunks(old: &str, new: &str) -> Vec<Hunk> {
    let diff = TextDiff::from_lines(old, new);
    // Masked per whole side, so a private key's body lines are hidden too.
    let old_masked = mask_lines(old);
    let new_masked = mask_lines(new);
    diff.grouped_ops(CONTEXT_LINES)
        .iter()
        .map(|group| {
            let lines = group
                .iter()
                .flat_map(|op| diff.iter_changes(op))
                .map(|change| match change.tag() {
                    ChangeTag::Equal => Line {
                        kind: LineKind::Context,
                        text: masked_at(&old_masked, change.old_index()),
                    },
                    ChangeTag::Delete => Line {
                        kind: LineKind::Removed,
                        text: masked_at(&old_masked, change.old_index()),
                    },
                    ChangeTag::Insert => Line {
                        kind: LineKind::Added,
                        text: masked_at(&new_masked, change.new_index()),
                    },
                })
                .collect();
            let (first, last) = (&group[0], &group[group.len() - 1]);
            let old_range = first.old_range().start..last.old_range().end;
            let new_range = first.new_range().start..last.new_range().end;
            Hunk {
                old_start: start(&old_range),
                old_len: old_range.len(),
                new_start: start(&new_range),
                new_len: new_range.len(),
                lines,
            }
        })
        .collect()
}

fn masked_at(masked: &[String], index: Option<usize>) -> String {
    index
        .and_then(|i| masked.get(i))
        .cloned()
        .unwrap_or_default()
}

/// Unified diffs number lines from 1, and use 0 for a side with no lines.
fn start(range: &std::ops::Range<usize>) -> usize {
    if range.is_empty() {
        range.start
    } else {
        range.start + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merge::tests::{A, both_changed};

    fn conflict(f: &crate::context::tests::Fixture) -> ConflictDiff {
        let ctx = Context::load(f.env.clone()).unwrap();
        let status = ctx.status().unwrap();
        let file = status
            .files
            .iter()
            .find(|file| file.repo_path == A)
            .unwrap();
        ctx.diff_conflict(file).unwrap()
    }

    #[test]
    fn a_conflict_shows_each_side_since_the_last_sync() {
        let f = both_changed("one\ntwo\n", "ONE\ntwo\n", "one\nTWO\n");

        let diff = conflict(&f);

        assert_eq!(lines(&diff.here), ["-one", "+ONE", " two"]);
        assert_eq!(lines(&diff.there), [" one", "-two", "+TWO"]);
        assert_eq!(diff.base, BaseKind::Recorded);
    }

    #[test]
    fn a_conflict_with_no_base_shows_both_sides_whole() {
        let f = crate::context::tests::Fixture::new(
            "version = 1\n\n[profiles.base]\n\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.config/app\"\n",
            &["base"],
        );
        f.snapshot(A, "theirs\n");
        f.live(".config/app/a", "mine\n");

        let diff = conflict(&f);

        assert_eq!(diff.here.old, Side::Absent);
        assert_eq!(lines(&diff.here), ["+mine"]);
        assert_eq!(lines(&diff.there), ["+theirs"]);
        assert_eq!(diff.base, BaseKind::FirstSync);
    }

    fn file(text: &str) -> Content {
        Content::File(text.as_bytes().to_vec(), Mode::from_bits(0o644))
    }

    fn lines(diff: &FileDiff) -> Vec<String> {
        diff.hunks
            .iter()
            .flat_map(|hunk| &hunk.lines)
            .map(|line| {
                let mark = match line.kind {
                    LineKind::Context => ' ',
                    LineKind::Removed => '-',
                    LineKind::Added => '+',
                };
                format!("{mark}{}", line.text)
            })
            .collect()
    }

    #[test]
    fn a_changed_line_shows_with_context_in_one_hunk() {
        let old = file("1\n2\n3\n4\n5\n6\n7\n8\n9\n");
        let new = file("1\n2\n3\n4\nfive\n6\n7\n8\n9\n");

        let diff = diff_contents("base/.zshrc", &old, &new);

        assert_eq!(
            diff.old,
            Side::Text {
                mode: Mode::from_bits(0o644)
            }
        );
        assert_eq!(diff.hunks.len(), 1);
        let hunk = &diff.hunks[0];
        assert_eq!((hunk.old_start, hunk.old_len), (2, 7));
        assert_eq!((hunk.new_start, hunk.new_len), (2, 7));
        assert_eq!(
            lines(&diff),
            [" 2", " 3", " 4", "-5", "+five", " 6", " 7", " 8"]
        );
    }

    #[test]
    fn far_apart_changes_get_separate_hunks() {
        let old: String = (1..=20).map(|n| format!("{n}\n")).collect();
        let new = old.replace("2\n", "two\n").replace("19\n", "nineteen\n");

        let diff = diff_contents("base/x", &file(&old), &file(&new));

        assert_eq!(diff.hunks.len(), 2);
    }

    #[test]
    fn a_new_file_is_all_added_lines() {
        let diff = diff_contents("base/x", &Content::Absent, &file("a\nb\n"));

        assert_eq!(diff.old, Side::Absent);
        assert_eq!(lines(&diff), ["+a", "+b"]);
        assert_eq!((diff.hunks[0].old_start, diff.hunks[0].old_len), (0, 0));
        assert_eq!((diff.hunks[0].new_start, diff.hunks[0].new_len), (1, 2));
    }

    #[test]
    fn a_deleted_file_is_all_removed_lines() {
        let diff = diff_contents("base/x", &file("a\n"), &Content::Absent);

        assert_eq!(diff.new, Side::Absent);
        assert_eq!(lines(&diff), ["-a"]);
    }

    #[test]
    fn secrets_are_masked_on_both_sides_and_a_changed_secret_still_shows() {
        let old_value = "a1B2".repeat(6);
        let new_value = "c3D4".repeat(6);
        let old = file(&format!("name = x\npassword = \"{old_value}\"\n"));
        let new = file(&format!("name = x\npassword = \"{new_value}\"\n"));

        let diff = diff_contents("base/x", &old, &new);

        assert_eq!(
            lines(&diff),
            [" name = x", "-password = \"****\"", "+password = \"****\""]
        );
        let shown = format!("{diff:?}");
        assert!(!shown.contains(&old_value) && !shown.contains(&new_value));
    }

    #[test]
    fn binary_files_show_no_lines() {
        let old = Content::File(b"\0\x01\x02".to_vec(), Mode::from_bits(0o644));
        let new = Content::File(vec![0xff, 0xfe, b'a'], Mode::from_bits(0o644));

        let diff = diff_contents("base/x", &old, &new);

        assert_eq!(
            diff.old,
            Side::Binary {
                mode: Mode::from_bits(0o644),
                bytes: 3
            }
        );
        assert!(matches!(diff.new, Side::Binary { .. }));
        assert!(diff.hunks.is_empty());
    }

    #[test]
    fn links_show_their_targets_and_no_lines() {
        let diff = diff_contents(
            "base/x",
            &Content::Link("old/target".into()),
            &file("now a file\n"),
        );

        assert_eq!(
            diff.old,
            Side::Link {
                target: "old/target".into()
            }
        );
        assert!(matches!(diff.new, Side::Text { .. }));
        assert!(diff.hunks.is_empty());
    }

    #[test]
    fn a_mode_change_alone_has_no_hunks() {
        let old = file("same\n");
        let new = Content::File(b"same\n".to_vec(), Mode::from_bits(0o600));

        let diff = diff_contents("base/x", &old, &new);

        assert!(diff.hunks.is_empty());
        assert_eq!(
            diff.new,
            Side::Text {
                mode: Mode::from_bits(0o600)
            }
        );
    }

    #[test]
    fn context_diff_reads_live_and_snapshot_with_the_stored_mode() {
        use crate::context::tests::Fixture;
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let fx = Fixture::new(
            "version = 1\n[profiles.base]\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.zshrc\"\n",
            &["base"],
        );
        fx.snapshot("base/.zshrc", "old\n").live(".zshrc", "new\n");
        // The repo copy's own mode doesn't count; git stores 0644.
        fs::set_permissions(
            fx.repo.join("base/.zshrc"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let ctx = Context::load(fx.env.clone()).unwrap();
        let file = ctx.status().unwrap().files.remove(0);

        let to_repo = ctx.diff(&file, Direction::ToRepo).unwrap();
        let to_home = ctx.diff(&file, Direction::ToHome).unwrap();

        assert_eq!(lines(&to_repo), ["-old", "+new"]);
        assert_eq!(lines(&to_home), ["-new", "+old"]);
        assert_eq!(
            to_repo.old,
            Side::Text {
                mode: Mode::from_bits(0o644)
            }
        );
    }

    #[test]
    fn a_merge_diffs_both_sides_against_the_result() {
        use crate::context::tests::Fixture;
        use crate::restore::Merged;

        let fx = Fixture::new(
            "version = 1\n[profiles.base]\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.zshrc\"\n",
            &["base"],
        );
        fx.snapshot("base/.zshrc", "a\nB\n")
            .live(".zshrc", "A\nb\n");
        let ctx = Context::load(fx.env.clone()).unwrap();
        let file = ctx.status().unwrap().files.remove(0);
        let merged = Merged {
            repo_path: "base/.zshrc".into(),
            live: file.live.clone().unwrap(),
            snapshot: file.snapshot.clone().unwrap(),
            content: b"A\nB\n".to_vec(),
        };
        let plan = ctx.plan_merge(&[merged]).unwrap();

        let (here, there) = ctx.diff_merge(&plan.items()[0]).unwrap();

        assert_eq!(lines(&here), [" A", "-b", "+B"]);
        assert_eq!(lines(&there), ["-a", "+A", " B"]);
    }
}
