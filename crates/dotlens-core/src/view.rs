//! What a frontend shows, as plain data: the main screen's header and panels, with each row's
//! offered actions and what a capture or restore run does with it by default. No display
//! strings; the CLI, the TUI and the desktop app word it themselves.
//!
//! Sorting a status into panels reads nothing more. What costs git calls or scans (the commits
//! to push and pull, recipe suggestions) are separate calls, made by the frontends that show
//! them, so a command that doesn't can't fail on them.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::compare::{Action, State};
use crate::context::{Context, FileStatus, Status};
use crate::machine::MachineName;
use crate::paths::{HomePath, ProfileName};
use crate::scan::scan;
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
    /// Changed or deleted here, and new files a capture takes without asking.
    pub capture: Vec<Row>,
    /// Changed, deleted or new on another machine.
    pub restore: Vec<Row>,
    /// Changed on both sides; the user always chooses.
    pub conflicts: Vec<Row>,
    /// New files waiting for a track or ignore decision, in path order. Folders a recipe
    /// suggests come from [`suggested`].
    pub undecided: Vec<NewFiles>,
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
    /// What a capture of everything does with the row; `None` leaves it out.
    pub capture: Option<Action>,
    /// What a restore of everything does with the row; `None` leaves it out.
    pub restore: Option<Action>,
}

/// New files under one first folder below their tracked folder, or one file directly in it.
/// Groups are in path order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewFiles {
    /// `None` for a file directly in the tracked folder: each is a group of its own.
    pub folder: Option<HomePath>,
    pub files: Vec<Row>,
}

/// A folder the entry's recipe offers, here and not tracked or ignored yet, with the files
/// tracking it would take.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Suggested {
    pub profile: ProfileName,
    /// The tracked folder the suggestion belongs to.
    pub entry: HomePath,
    pub folder: HomePath,
    pub recipe: String,
    pub files: Vec<HomePath>,
}

/// A decision on one file, not saved yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Track,
    Ignore,
}

/// Unsaved choices by path. Choosing a folder is choosing each file in it.
pub type Choices = BTreeMap<HomePath, Choice>;

/// What's chosen among a folder's files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ChoiceSummary {
    pub track: usize,
    pub ignore: usize,
    pub open: usize,
}

/// How a folder row is marked: nothing chosen, all chosen to track, all chosen to ignore, or
/// anything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    None,
    Track,
    Ignore,
    Mixed,
}

impl ChoiceSummary {
    pub fn of<'a>(files: impl IntoIterator<Item = &'a HomePath>, choices: &Choices) -> Self {
        let mut summary = ChoiceSummary::default();
        for file in files {
            match choices.get(file) {
                Some(Choice::Track) => summary.track += 1,
                Some(Choice::Ignore) => summary.ignore += 1,
                None => summary.open += 1,
            }
        }
        summary
    }

    pub fn mark(&self) -> Mark {
        match (self.track, self.ignore, self.open) {
            (0, 0, _) => Mark::None,
            (_, 0, 0) => Mark::Track,
            (0, _, 0) => Mark::Ignore,
            _ => Mark::Mixed,
        }
    }
}

impl NewFiles {
    pub fn summary(&self, choices: &Choices) -> ChoiceSummary {
        ChoiceSummary::of(self.files.iter().map(|row| &row.file.path), choices)
    }
}

impl Suggested {
    pub fn summary(&self, choices: &Choices) -> ChoiceSummary {
        ChoiceSummary::of(&self.files, choices)
    }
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
                State::Untracked if row.capture.is_none() => {
                    let folder = first_folder(ctx, &row.file.path);
                    match view
                        .undecided
                        .iter_mut()
                        .find(|g| folder.is_some() && g.folder == folder)
                    {
                        Some(group) => group.files.push(row),
                        None => view.undecided.push(NewFiles {
                            folder,
                            files: vec![row],
                        }),
                    }
                    continue;
                }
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
            .chain(self.undecided.iter().flat_map(|group| &group.files))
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

/// Each entry's recipe folders that exist here, aren't tracked, and hold files a scan would
/// take once the folder is opted in.
pub fn suggested(ctx: &Context) -> Result<Vec<Suggested>> {
    let mut suggested = Vec::new();
    let entries = ctx
        .manifest()
        .entries
        .iter()
        .filter(|entry| ctx.config().profiles.contains(&entry.profile));
    for entry in entries {
        let Some(pin) = &entry.recipe else { continue };
        // Files the entry tracks already (opted in one by one) are decided: they leave the
        // suggestion.
        let tracked: Vec<HomePath> = scan(entry, &ctx.env().home)?
            .items
            .into_iter()
            .map(|item| item.path)
            .collect();
        for folder in ctx.available(entry) {
            let inside = &folder.relative()[entry.target.relative().len() + 1..];
            // The entry's ignore list still applies: ignored files leave the suggestion, and a
            // folder with nothing left isn't suggested.
            let mut opted_in = entry.clone();
            opted_in.added.push(format!("{inside}/"));
            let files: Vec<HomePath> = scan(&opted_in, &ctx.env().home)?
                .items
                .into_iter()
                .map(|item| item.path)
                .filter(|path| folder.contains(path) && !tracked.contains(path))
                .collect();
            if !files.is_empty() {
                suggested.push(Suggested {
                    profile: entry.profile.clone(),
                    entry: entry.target.clone(),
                    folder,
                    recipe: pin.name.to_string(),
                    files,
                });
            }
        }
    }
    Ok(suggested)
}

/// A new file is captured without asking when it's its entry's whole target (chosen when it was
/// tracked) or its entry has an allowlist (a recipe's list, or the paths picked when it was
/// tracked, chose it); a new file in a folder taken whole waits for a decision.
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
                || (entry.recipe.is_some() || !entry.include.is_empty())
                    && entry.target.contains(&file.path))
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

    fn suggestions(fx: &Fixture) -> Vec<Suggested> {
        suggested(&Context::load(fx.env.clone()).unwrap()).unwrap()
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
        assert_eq!(view.undecided.len(), 1);
        assert_eq!(view.undecided[0].folder, None);
        assert_eq!(
            rows(&view.undecided[0].files),
            expect(vec![(".config/app/new", vec![Track, Ignore], None, None)])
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

    fn home(path: &str) -> HomePath {
        HomePath::try_from(path.to_string()).unwrap()
    }

    #[test]
    fn a_new_file_a_plain_allowlist_names_is_captured_without_asking() {
        // Tracking one file in an untracked folder writes the folder with an allowlist: the
        // files it names were chosen then, like a recipe's list.
        let manifest = format!(
            "{MANIFEST}[[entry]]\nprofile = \"base\"\ntarget = \"~/.config/gh\"\n\
             include = [\"config.yml\", \"extensions/\"]\nignore = []\n"
        );
        let fx = Fixture::new(&manifest, &["base"]);
        fx.live(".config/gh/config.yml", "git_protocol: ssh\n");
        fx.live(".config/gh/extensions/dash/manifest.yml", "x");

        let view = overview(&fx);

        assert_eq!(
            rows(&view.capture),
            expect(vec![
                (
                    ".config/gh/config.yml",
                    vec![Track, Ignore],
                    Some(Track),
                    None
                ),
                (
                    ".config/gh/extensions/dash/manifest.yml",
                    vec![Track, Ignore],
                    Some(Track),
                    None
                ),
            ])
        );
        assert!(view.undecided.is_empty());
    }

    #[test]
    fn new_files_group_by_their_first_folder_below_the_tracked_one() {
        let manifest =
            format!("{MANIFEST}[[entry]]\nprofile = \"base\"\ntarget = \"~/.config/other\"\n");
        let fx = Fixture::new(&manifest, &["base"]);
        for path in [
            ".config/app/top.toml",
            ".config/app/themes/dark.toml",
            ".config/app/themes/deep/night.toml",
            ".config/app/keys/main.toml",
            ".config/app/zz.toml",
            ".config/other/themes/light.toml",
        ] {
            fx.live(path, "x");
        }

        let groups: Vec<(Option<String>, Vec<String>)> = overview(&fx)
            .undecided
            .iter()
            .map(|group| {
                (
                    group.folder.as_ref().map(|f| f.to_string()),
                    group
                        .files
                        .iter()
                        .map(|row| row.file.path.to_string())
                        .collect(),
                )
            })
            .collect();

        let group = |folder: Option<&str>, files: &[&str]| {
            (
                folder.map(String::from),
                files.iter().map(|f| f.to_string()).collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            groups,
            [
                group(
                    Some("~/.config/app/keys"),
                    &["~/.config/app/keys/main.toml"]
                ),
                group(
                    Some("~/.config/app/themes"),
                    &[
                        "~/.config/app/themes/dark.toml",
                        "~/.config/app/themes/deep/night.toml"
                    ]
                ),
                group(None, &["~/.config/app/top.toml"]),
                group(None, &["~/.config/app/zz.toml"]),
                group(
                    Some("~/.config/other/themes"),
                    &["~/.config/other/themes/light.toml"]
                ),
            ]
        );
    }

    #[test]
    fn a_recipe_suggests_its_folders_that_exist_here_with_their_files() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.live(".pi/agent/prompts/review.md", "x");
        fx.live(".pi/agent/prompts/deep/draft.md", "x");
        // Left out by the built-in lists, so not part of what tracking the folder takes.
        fx.live(".pi/agent/prompts/.DS_Store", "x");

        let suggested = suggestions(&fx);

        assert_eq!(
            suggested,
            [Suggested {
                profile: ProfileName::try_from("base".to_string()).unwrap(),
                entry: home("~/.pi/agent"),
                folder: home("~/.pi/agent/prompts"),
                recipe: "pi".into(),
                files: vec![
                    home("~/.pi/agent/prompts/deep/draft.md"),
                    home("~/.pi/agent/prompts/review.md"),
                ],
            }]
        );
    }

    #[test]
    fn folders_opted_in_ignored_missing_or_empty_are_not_suggested() {
        let manifest = MANIFEST.replace(
            "include = [\"settings.json\"]\nignore = []",
            "include = [\"settings.json\"]\nadded = [\"prompts/\"]\nignore = [\"/themes/\"]",
        );
        let fx = Fixture::new(&manifest, &["base"]);
        fx.live(".pi/agent/prompts/review.md", "x");
        fx.live(".pi/agent/themes/dark.json", "x");
        assert!(suggestions(&fx).is_empty());

        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.live(".pi/agent/themes/.DS_Store", "x");
        assert!(suggestions(&fx).is_empty(), "nothing to take");
    }

    #[test]
    fn ignored_files_leave_a_suggested_folder() {
        let manifest = MANIFEST.replace("ignore = []", "ignore = [\"/prompts/review.md\"]");
        let fx = Fixture::new(&manifest, &["base"]);
        fx.live(".pi/agent/prompts/review.md", "x");
        fx.live(".pi/agent/prompts/draft.md", "x");

        let suggested = suggestions(&fx);

        assert_eq!(suggested.len(), 1);
        assert_eq!(suggested[0].files, [home("~/.pi/agent/prompts/draft.md")]);
    }

    #[test]
    fn files_already_tracked_leave_a_suggested_folder() {
        let manifest = MANIFEST.replace(
            "include = [\"settings.json\"]\nignore = []",
            "include = [\"settings.json\"]\nadded = [\"prompts/review.md\"]\nignore = []",
        );
        let fx = Fixture::new(&manifest, &["base"]);
        fx.live(".pi/agent/prompts/review.md", "x");
        fx.live(".pi/agent/prompts/draft.md", "x");

        let suggested = suggestions(&fx);

        assert_eq!(suggested.len(), 1);
        assert_eq!(suggested[0].files, [home("~/.pi/agent/prompts/draft.md")]);

        fx.live(".pi/agent/prompts/draft.md", "x");
        let manifest = MANIFEST.replace(
            "include = [\"settings.json\"]\nignore = []",
            "include = [\"settings.json\"]\nadded = [\"prompts/review.md\", \"prompts/draft.md\"]\nignore = []",
        );
        let fx = Fixture::new(&manifest, &["base"]);
        fx.live(".pi/agent/prompts/review.md", "x");
        fx.live(".pi/agent/prompts/draft.md", "x");
        assert!(
            suggestions(&fx).is_empty(),
            "every file decided: no suggestion"
        );
    }

    #[test]
    fn a_summary_counts_choices_and_marks_the_folder() {
        let files = [home("~/a/1"), home("~/a/2"), home("~/a/3")];
        let summary = |choices: &[(usize, Choice)]| {
            let choices: Choices = choices
                .iter()
                .map(|(i, choice)| (files[*i].clone(), *choice))
                .collect();
            let summary = ChoiceSummary::of(&files, &choices);
            (summary.track, summary.ignore, summary.open, summary.mark())
        };
        use Choice as C;

        assert_eq!(summary(&[]), (0, 0, 3, Mark::None));
        let all = [(0, C::Track), (1, C::Track), (2, C::Track)];
        assert_eq!(summary(&all), (3, 0, 0, Mark::Track));
        let all = [(0, C::Ignore), (1, C::Ignore), (2, C::Ignore)];
        assert_eq!(summary(&all), (0, 3, 0, Mark::Ignore));
        assert_eq!(summary(&[(1, C::Track)]), (1, 0, 2, Mark::Mixed));
        assert_eq!(summary(&[(1, C::Ignore)]), (0, 1, 2, Mark::Mixed));
        let both = [(0, C::Track), (1, C::Ignore), (2, C::Track)];
        assert_eq!(summary(&both), (2, 1, 0, Mark::Mixed));
        // A choice for a path outside the folder doesn't count.
        let outside: Choices = [(home("~/b"), C::Track)].into();
        assert_eq!(ChoiceSummary::of(&files, &outside).mark(), Mark::None);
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
        insta::assert_json_snapshot!("suggested_as_json", suggestions(&fx));
    }
}
