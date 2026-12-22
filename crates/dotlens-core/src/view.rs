//! What a frontend shows, as plain data: the main screen's header and panels, with each row's
//! offered actions and what a capture or restore run does with it by default. No display
//! strings; the CLI, the TUI and the desktop app word it themselves.
//!
//! Sorting a status into panels reads nothing more. What costs git calls (the commits to push
//! and pull) is a separate call, made by the frontends that show it, so a command that doesn't
//! can't fail on it.

use serde::Serialize;

use crate::compare::{Action, State};
use crate::context::{Context, FileStatus, Status};
use crate::machine::MachineName;
use crate::paths::{HomePath, ProfileName};
use crate::rules::names_file;
use crate::{Error, Result, git};

mod plans;

pub use plans::{
    CaptureEntry, CaptureView, LeftOutEntry, MergeEntry, MergeView, PushView, RestoreEntry,
    RestoreView, UndoEntry, UndoView,
};

/// The main screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Overview {
    pub header: Header,
    /// Changed, deleted or new here.
    pub capture: Vec<Row>,
    /// Changed, deleted or new on another machine.
    pub restore: Vec<Row>,
    /// Changed on both sides; the user always chooses.
    pub conflicts: Vec<Row>,
    pub in_sync: Vec<Row>,
}

/// The header's names; the commit counts come from [`upstream`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Header {
    pub machine: MachineName,
    pub profiles: Vec<ProfileName>,
}

/// Commits between HEAD and its upstream, as of the last fetch: reading it never touches the
/// network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Upstream {
    pub ahead: usize,
    pub behind: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    pub file: FileStatus,
    /// What the frontend offers for the row, in order.
    pub actions: Vec<Action>,
    /// What a capture of everything does with the row; `None` leaves it out, as a new file that
    /// only came with its folder: a tool may have written it, so it's chosen by itself.
    pub capture: Option<Action>,
    /// What a restore of everything does with the row; `None` leaves it out.
    pub restore: Option<Action>,
    /// For a new file that only came with a tracked folder: the first folder below that one, to
    /// show many as one. `None` for a file directly in it.
    pub folder: Option<HomePath>,
}

impl Overview {
    /// Sorts `status` into panels, from what's already loaded: no git, no scans.
    pub fn new(ctx: &Context, status: &Status) -> Overview {
        let mut view = Overview {
            header: Header {
                machine: ctx.config().machine.clone(),
                profiles: ctx.config().profiles.clone(),
            },
            capture: Vec::new(),
            restore: Vec::new(),
            conflicts: Vec::new(),
            in_sync: Vec::new(),
        };
        for file in &status.files {
            let capture = default_capture(ctx, file);
            let came_along = file.state == State::Untracked && capture.is_none();
            let row = Row {
                file: file.clone(),
                actions: file.state.actions().to_vec(),
                capture,
                restore: default_restore(file),
                folder: came_along.then(|| first_folder(ctx, &file.path)).flatten(),
            };
            let panel = match file.state {
                State::Clean { .. } => &mut view.in_sync,
                State::ChangedHere { .. } | State::DeletedHere | State::Untracked => {
                    &mut view.capture
                }
                State::ChangedThere { .. } | State::DeletedThere | State::MissingHere => {
                    &mut view.restore
                }
                State::Conflict { .. } => &mut view.conflicts,
            };
            panel.push(row);
        }
        view
    }

    /// Every row once, from every panel, in path order (the status's order).
    pub fn rows(&self) -> Vec<&Row> {
        let mut rows: Vec<&Row> = self
            .capture
            .iter()
            .chain(&self.restore)
            .chain(&self.conflicts)
            .chain(&self.in_sync)
            .collect();
        rows.sort_by(|a, b| a.file.path.relative().cmp(b.file.path.relative()));
        rows
    }
}

/// The first folder below the tracked folder holding `path`; `None` for a file directly in it.
fn first_folder(ctx: &Context, path: &HomePath) -> Option<HomePath> {
    let entry = ctx.entry_containing(path)?;
    let inside = &path.relative()[entry.target.relative().len() + 1..];
    let (first, _) = inside.split_once('/')?;
    HomePath::try_from(format!("{}/{first}", entry.target)).ok()
}

/// A new file is captured with everything else when it was named itself: it's its entry's whole
/// target, or its entry's list names it (a recipe's, or a pick), not only a folder it's in.
fn default_capture(ctx: &Context, file: &FileStatus) -> Option<Action> {
    match file.state {
        State::ChangedHere { .. } => Some(Action::Capture),
        State::DeletedHere => Some(Action::CaptureDeletion),
        State::Untracked if named_itself(ctx, file) => Some(Action::Track),
        _ => None,
    }
}

fn default_restore(file: &FileStatus) -> Option<Action> {
    match file.state {
        State::ChangedThere { .. } | State::MissingHere => Some(Action::Restore),
        State::DeletedThere => Some(Action::DeleteHere),
        _ => None,
    }
}

fn named_itself(ctx: &Context, file: &FileStatus) -> bool {
    ctx.manifest().entries.iter().any(|entry| {
        entry.profile == file.profile
            && (entry.target == file.path
                || entry.target.contains(&file.path)
                    && names_file(entry, &ctx.env().home, &file.path))
    })
}

/// `None` when the branch has no upstream (never pushed) or the repo isn't on a branch.
pub fn upstream(ctx: &Context) -> Result<Option<Upstream>> {
    let (env, repo) = (ctx.env(), ctx.repo());
    // Fails (exit 128) with no upstream, or with HEAD not on a branch.
    match git::run(env, repo, &["rev-parse", "--verify", "-q", "@{u}"]) {
        Ok(_) => {}
        Err(Error::Git { .. }) => return Ok(None),
        Err(err) => return Err(err),
    }
    let counts = git::run(
        env,
        repo,
        &["rev-list", "--left-right", "--count", "HEAD...@{u}"],
    )?;
    let unreadable = || Error::GitOutput(counts.trim().to_string());
    let parsed: Vec<usize> = counts
        .split_whitespace()
        .map(|n| n.parse().map_err(|_| unreadable()))
        .collect::<Result<_>>()?;
    let [ahead, behind] = parsed[..] else {
        return Err(unreadable());
    };
    Ok(Some(Upstream { ahead, behind }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::tests::Fixture;
    use crate::git::tests::git;
    use Action::*;

    const MANIFEST: &str = r#"version = 1
[profiles.base]
[[entry]]
profile = "base"
target = "~/.config/app"
[[entry]]
profile = "base"
target = "~/.gitconfig"
[[entry]]
profile = "base"
target = "~/.pi/agent"
recipe = { name = "pi", version = 1 }
include = ["settings.json"]
ignore = []
"#;

    /// A row as the tests compare it: path, offered actions, capture default, restore default.
    type Brief = (String, Vec<Action>, Option<Action>, Option<Action>);
    type Expected = (&'static str, Vec<Action>, Option<Action>, Option<Action>);

    fn rows(rows: &[Row]) -> Vec<Brief> {
        rows.iter()
            .map(|row| {
                (
                    row.file.path.relative().to_string(),
                    row.actions.clone(),
                    row.capture,
                    row.restore,
                )
            })
            .collect()
    }

    fn expect(expected: Vec<Expected>) -> Vec<Brief> {
        expected
            .into_iter()
            .map(|(path, actions, capture, restore)| (path.to_string(), actions, capture, restore))
            .collect()
    }

    fn overview(fx: &Fixture) -> Overview {
        let ctx = Context::load(fx.env.clone()).unwrap();
        let status = ctx.status().unwrap();
        Overview::new(&ctx, &status)
    }

    fn upstream_of(fx: &Fixture) -> Option<Upstream> {
        upstream(&Context::load(fx.env.clone()).unwrap()).unwrap()
    }

    #[test]
    fn every_state_lands_in_its_panel_with_its_offers_and_defaults() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        let app = |name: &str| format!(".config/app/{name}");
        let snap = |name: &str| format!("base/.config/app/{name}");
        for (name, live, snapshot, base) in [
            ("clean", Some("A"), Some("A"), Some(Some("A"))),
            ("missing-here", None, Some("A"), None),
            ("new", Some("A"), None, None),
            ("first-conflict", Some("A"), Some("B"), None),
            ("changed-here", Some("B"), Some("A"), Some(Some("A"))),
            ("deleted-here", None, Some("A"), Some(Some("A"))),
            ("changed-there", Some("A"), Some("B"), Some(Some("A"))),
            ("deleted-there", Some("A"), None, Some(Some("A"))),
            ("conflict", Some("B"), Some("C"), Some(Some("A"))),
        ] {
            if let Some(contents) = live {
                fx.live(&app(name), contents);
            }
            if let Some(contents) = snapshot {
                fx.snapshot(&snap(name), contents);
            }
            if let Some(base) = base {
                fx.base(&snap(name), base);
            }
        }
        // A single-file entry before its first capture, and a file on a recipe's list: both were
        // named when they were tracked.
        fx.live(".gitconfig", "[user]\n");
        fx.live(".pi/agent/settings.json", "{}\n");

        let view = overview(&fx);

        assert_eq!(
            rows(&view.capture),
            expect(vec![
                (
                    ".config/app/changed-here",
                    vec![Capture],
                    Some(Capture),
                    None
                ),
                (
                    ".config/app/deleted-here",
                    vec![CaptureDeletion, Restore],
                    Some(CaptureDeletion),
                    None
                ),
                // Came with its folder: captured only when it's chosen.
                (".config/app/new", vec![Track, Ignore], None, None),
                (".gitconfig", vec![Track, Ignore], Some(Track), None),
                (
                    ".pi/agent/settings.json",
                    vec![Track, Ignore],
                    Some(Track),
                    None
                ),
            ])
        );
        assert_eq!(
            rows(&view.restore),
            expect(vec![
                // Keep mine is offered, never a default: a capture run doesn't decline
                // incoming changes.
                (
                    ".config/app/changed-there",
                    vec![Restore, KeepLive],
                    None,
                    Some(Restore)
                ),
                (
                    ".config/app/deleted-there",
                    vec![DeleteHere, KeepLive],
                    None,
                    Some(DeleteHere)
                ),
                (
                    ".config/app/missing-here",
                    vec![Restore, KeepLive],
                    None,
                    Some(Restore)
                ),
            ])
        );
        assert_eq!(
            rows(&view.conflicts),
            expect(vec![
                (
                    ".config/app/conflict",
                    vec![KeepLive, TakeSnapshot, Merge],
                    None,
                    None
                ),
                (
                    ".config/app/first-conflict",
                    vec![KeepLive, TakeSnapshot, Merge],
                    None,
                    None
                ),
            ])
        );
        assert_eq!(
            rows(&view.in_sync),
            expect(vec![(".config/app/clean", vec![], None, None)])
        );
    }

    #[test]
    fn rows_lists_every_row_once_in_path_order() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.live(".config/app/a-new", "x");
        fx.live(".config/app/b-changed", "B")
            .snapshot("base/.config/app/b-changed", "A")
            .base("base/.config/app/b-changed", Some("A"));
        fx.live(".config/app/c-clean", "A")
            .snapshot("base/.config/app/c-clean", "A")
            .base("base/.config/app/c-clean", Some("A"));
        fx.snapshot("base/.config/app/d-incoming", "A");
        fx.live(".config/app/e/new", "x");
        fx.live(".gitconfig", "[user]\n");
        let ctx = Context::load(fx.env.clone()).unwrap();
        let status = ctx.status().unwrap();

        let view = Overview::new(&ctx, &status);

        let paths: Vec<&str> = view
            .rows()
            .iter()
            .map(|r| r.file.repo_path.as_str())
            .collect();
        let expected: Vec<&str> = status.files.iter().map(|f| f.repo_path.as_str()).collect();
        assert_eq!(paths, expected);
        assert_eq!(paths.len(), 6);
    }

    #[test]
    fn a_conflict_without_a_text_merge_offers_no_merge() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.snapshot("base/.config/app/gone-here", "A");

        // Deleted here and changed there, with a base: a conflict with a missing side.
        fx.base("base/.config/app/gone-here", Some("old"));
        let view = overview(&fx);

        assert_eq!(
            rows(&view.conflicts),
            expect(vec![(
                ".config/app/gone-here",
                vec![KeepLive, TakeSnapshot],
                None,
                None
            )])
        );
    }

    #[test]
    fn the_header_names_the_machine_and_profiles() {
        let fx = Fixture::new(MANIFEST, &["base"]);

        let header = overview(&fx).header;

        assert_eq!(&*header.machine, "test-mac");
        assert_eq!(
            header.profiles,
            [ProfileName::try_from("base".to_string()).unwrap()]
        );
    }

    #[test]
    fn the_header_counts_commits_against_the_upstream_from_the_last_fetch() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        assert_eq!(upstream_of(&fx), None, "no remote yet");

        let hub = fx.dir.path().join("hub.git");
        let hub = hub.to_str().unwrap();
        git(fx.dir.path(), &["init", "-q", "--bare", "-b", "main", hub]);
        git(&fx.repo, &["remote", "add", "origin", hub]);
        assert_eq!(upstream_of(&fx), None, "never pushed");

        git(&fx.repo, &["push", "-q", "-u", "origin", "main"]);
        git(&fx.repo, &["commit", "-q", "--allow-empty", "-m", "local"]);
        assert_eq!(
            upstream_of(&fx),
            Some(Upstream {
                ahead: 1,
                behind: 0
            })
        );

        git(&fx.repo, &["push", "-q"]);
        git(&fx.repo, &["reset", "-q", "--hard", "HEAD~1"]);
        assert_eq!(
            upstream_of(&fx),
            Some(Upstream {
                ahead: 0,
                behind: 1
            })
        );
    }

    /// New files, by path: whether choosing everything takes each, and the folder it's shown
    /// under.
    fn new_files(fx: &Fixture) -> Vec<(String, bool, Option<String>)> {
        overview(fx)
            .capture
            .iter()
            .map(|row| {
                (
                    row.file.path.to_string(),
                    row.capture.is_some(),
                    row.folder.as_ref().map(|folder| folder.to_string()),
                )
            })
            .collect()
    }

    fn new_file(path: &str, taken: bool, folder: Option<&str>) -> (String, bool, Option<String>) {
        (path.to_string(), taken, folder.map(String::from))
    }

    #[test]
    fn choosing_everything_takes_new_files_named_themselves_not_ones_that_came_with_a_folder() {
        // Picks: a file at the top, a whole folder, one file deeper.
        let manifest = format!(
            "{MANIFEST}[[entry]]\nprofile = \"base\"\ntarget = \"~/.config/gh\"\n\
             include = [\"config.yml\", \"extensions/\", \"deep/one\"]\nignore = []\n\
             [[entry]]\nprofile = \"base\"\ntarget = \"~/.claude\"\n\
             recipe = {{ name = \"claude\", version = 1 }}\n\
             include = [\"settings.json\", \"keys*.json\"]\nadded = [\"skills/\", \"hooks/one.sh\"]\n"
        );
        let fx = Fixture::new(&manifest, &["base"]);
        for path in [
            ".claude/hooks/one.sh",
            ".claude/keys-mac.json",
            ".claude/settings.json",
            ".claude/skills/s.md",
            ".config/gh/config.yml",
            ".config/gh/deep/one",
            ".config/gh/extensions/dash/manifest.yml",
        ] {
            fx.live(path, "x");
        }

        assert_eq!(
            new_files(&fx),
            [
                new_file("~/.claude/hooks/one.sh", true, None),
                new_file("~/.claude/keys-mac.json", true, None),
                new_file("~/.claude/settings.json", true, None),
                new_file("~/.claude/skills/s.md", false, Some("~/.claude/skills")),
                new_file("~/.config/gh/config.yml", true, None),
                new_file("~/.config/gh/deep/one", true, None),
                new_file(
                    "~/.config/gh/extensions/dash/manifest.yml",
                    false,
                    Some("~/.config/gh/extensions")
                ),
            ]
        );
    }

    #[test]
    fn new_files_say_the_first_folder_below_the_tracked_one() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        for path in [
            ".config/app/themes/dark.toml",
            ".config/app/themes/deep/night.toml",
            ".config/app/top.toml",
        ] {
            fx.live(path, "x");
        }

        let themes = Some("~/.config/app/themes");
        assert_eq!(
            new_files(&fx),
            [
                new_file("~/.config/app/themes/dark.toml", false, themes),
                new_file("~/.config/app/themes/deep/night.toml", false, themes),
                new_file("~/.config/app/top.toml", false, None),
            ]
        );
    }

    #[test]
    fn the_overview_as_json() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.live(".config/app/clean", "A\n")
            .snapshot("base/.config/app/clean", "A\n")
            .base("base/.config/app/clean", Some("A\n"));
        fx.live(".config/app/rc", "a = 2\n")
            .snapshot("base/.config/app/rc", "a = 1\n")
            .base("base/.config/app/rc", Some("a = 1\n"));
        fx.live(".config/app/both", "here\n")
            .snapshot("base/.config/app/both", "there\n")
            .base("base/.config/app/both", Some("before\n"));
        fx.snapshot("base/.config/app/incoming", "new\n");
        fx.live(".config/app/themes/dark.toml", "x\n");
        fx.live(".pi/agent/prompts/review.md", "x\n");

        insta::assert_json_snapshot!(overview(&fx));
    }
}
