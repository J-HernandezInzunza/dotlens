//! What a frontend shows, as plain data: the main screen's header and panels, with each row's
//! offered actions and what a capture or restore run does with it by default. No display
//! strings; the CLI, the TUI and the desktop app word it themselves.

use serde::Serialize;

use crate::compare::{Action, State};
use crate::context::{Context, FileStatus, Status};
use crate::machine::MachineName;
use crate::paths::ProfileName;
use crate::{Error, Result, git};

/// The main screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Overview {
    pub header: Header,
    /// Changed or deleted here, and new files a capture takes without asking.
    pub capture: Vec<Row>,
    /// Changed, deleted or new on another machine.
    pub restore: Vec<Row>,
    /// Changed on both sides; the user always chooses.
    pub conflicts: Vec<Row>,
    /// New files waiting for a track or ignore decision.
    pub undecided: Vec<Row>,
    pub in_sync: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Header {
    pub machine: MachineName,
    pub profiles: Vec<ProfileName>,
    /// `None` when the branch has no upstream (never pushed) or the repo isn't on a branch.
    pub upstream: Option<Upstream>,
    pub in_sync: usize,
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
    #[serde(flatten)]
    pub file: FileStatus,
    /// What the frontend offers for the row, in order.
    pub actions: Vec<Action>,
    /// What a capture of everything does with the row; `None` leaves it out.
    pub capture: Option<Action>,
    /// What a restore of everything does with the row; `None` leaves it out.
    pub restore: Option<Action>,
}

impl Overview {
    /// Sorts `status` into panels. Reads git for the header's upstream counts, nothing else.
    pub fn new(ctx: &Context, status: &Status) -> Result<Overview> {
        let mut view = Overview {
            header: Header {
                machine: ctx.config().machine.clone(),
                profiles: ctx.config().profiles.clone(),
                upstream: upstream(ctx)?,
                in_sync: 0,
            },
            capture: Vec::new(),
            restore: Vec::new(),
            conflicts: Vec::new(),
            undecided: Vec::new(),
            in_sync: Vec::new(),
        };
        for file in &status.files {
            let row = Row {
                file: file.clone(),
                actions: file.state.actions().to_vec(),
                capture: default_capture(ctx, file),
                restore: default_restore(file),
            };
            let panel = match file.state {
                State::Clean { .. } => &mut view.in_sync,
                State::Untracked if row.capture.is_none() => &mut view.undecided,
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
        view.header.in_sync = view.in_sync.len();
        Ok(view)
    }
}

/// A new file is captured without asking when it's its entry's whole target (chosen when it was
/// tracked) or its entry follows a recipe (the recipe's list chose it); a new file in a plain
/// folder waits for a decision.
fn default_capture(ctx: &Context, file: &FileStatus) -> Option<Action> {
    match file.state {
        State::ChangedHere { .. } => Some(Action::Capture),
        State::DeletedHere => Some(Action::CaptureDeletion),
        State::Untracked if chosen_by_entry(ctx, file) => Some(Action::Track),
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

fn chosen_by_entry(ctx: &Context, file: &FileStatus) -> bool {
    ctx.manifest().entries.iter().any(|entry| {
        entry.profile == file.profile
            && (entry.target == file.path
                || entry.recipe.is_some() && entry.target.contains(&file.path))
    })
}

fn upstream(ctx: &Context) -> Result<Option<Upstream>> {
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
    let mut counts = counts.split_whitespace().map(|n| n.parse().unwrap_or(0));
    Ok(Some(Upstream {
        ahead: counts.next().unwrap_or(0),
        behind: counts.next().unwrap_or(0),
    }))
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
    type Summary = (String, Vec<Action>, Option<Action>, Option<Action>);
    type Expected = (&'static str, Vec<Action>, Option<Action>, Option<Action>);

    fn rows(rows: &[Row]) -> Vec<Summary> {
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

    fn expect(expected: Vec<Expected>) -> Vec<Summary> {
        expected
            .into_iter()
            .map(|(path, actions, capture, restore)| (path.to_string(), actions, capture, restore))
            .collect()
    }

    fn overview(fx: &Fixture) -> Overview {
        let ctx = Context::load(fx.env.clone()).unwrap();
        let status = ctx.status().unwrap();
        Overview::new(&ctx, &status).unwrap()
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
        // A single-file entry before its first capture, and a new file in a recipe's folder:
        // both were chosen when they were tracked.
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
                (
                    ".config/app/changed-there",
                    vec![Restore],
                    None,
                    Some(Restore)
                ),
                (
                    ".config/app/deleted-there",
                    vec![DeleteHere, Recapture],
                    None,
                    Some(DeleteHere)
                ),
                (
                    ".config/app/missing-here",
                    vec![Restore],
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
            rows(&view.undecided),
            expect(vec![(".config/app/new", vec![Track, Ignore], None, None)])
        );
        assert_eq!(
            rows(&view.in_sync),
            expect(vec![(".config/app/clean", vec![], None, None)])
        );
        assert_eq!(view.header.in_sync, 1);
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
        assert_eq!(header.in_sync, 0);
    }

    #[test]
    fn the_header_counts_commits_against_the_upstream_from_the_last_fetch() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        assert_eq!(overview(&fx).header.upstream, None, "no remote yet");

        let hub = fx.dir.path().join("hub.git");
        let hub = hub.to_str().unwrap();
        git(fx.dir.path(), &["init", "-q", "--bare", "-b", "main", hub]);
        git(&fx.repo, &["remote", "add", "origin", hub]);
        assert_eq!(overview(&fx).header.upstream, None, "never pushed");

        git(&fx.repo, &["push", "-q", "-u", "origin", "main"]);
        git(&fx.repo, &["commit", "-q", "--allow-empty", "-m", "local"]);
        assert_eq!(
            overview(&fx).header.upstream,
            Some(Upstream {
                ahead: 1,
                behind: 0
            })
        );

        git(&fx.repo, &["push", "-q"]);
        git(&fx.repo, &["reset", "-q", "--hard", "HEAD~1"]);
        assert_eq!(
            overview(&fx).header.upstream,
            Some(Upstream {
                ahead: 0,
                behind: 1
            })
        );
    }
}
