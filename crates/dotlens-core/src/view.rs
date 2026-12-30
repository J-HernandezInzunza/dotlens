//! What a frontend shows, as plain data: the main screen's header and panels, with each row's
//! offered actions and what a capture or restore run does with it by default. No display
//! strings; the CLI, the TUI and the desktop app word it themselves.
//!
//! Sorting a status into panels reads nothing more: the status already says which new files another
//! profile has a copy of. The commits to push and pull, and the list of every file other profiles
//! hold, take git calls of their own. Only the frontends that show them ask for them, so a command
//! that doesn't can't fail on them.

use std::path::PathBuf;

use jiff::Timestamp;
use serde::Serialize;

use crate::compare::{Action, State};
use crate::context::{Context, FileStatus, Status};
use crate::machine::MachineName;
use crate::manifest::Manifest;
use crate::paths::{HomePath, ProfileName};
use crate::recipes::recipes;
use crate::rules::names_file;
use crate::{Error, Issue, Result, git};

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
    /// Changed on both sides, or different with nothing to say which side is newer; the user always
    /// chooses.
    pub conflicts: Vec<Row>,
    pub in_sync: Vec<Row>,
    /// Paths that are in no panel because nothing can be said about them, in path order.
    pub cant_compare: Vec<CantCompare>,
}

/// A path status gives no state, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CantCompare {
    /// To show, `~/` for home. A name that isn't UTF-8 has `?` where it can't be read.
    pub path: String,
    pub folder: bool,
    pub why: WhyNot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WhyNot {
    /// `reason` is the system's: "permission denied". `in_repo` when it's the data repo's copy.
    Unreadable {
        reason: String,
        in_repo: bool,
    },
    /// The data repo has changes to it that aren't committed.
    Uncommitted,
    /// A link here, and a folder in the data repo.
    LinkedFolder,
    NameNotUtf8,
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
    /// What a capture of everything does with the row; `None` leaves it out. That includes two
    /// kinds of new file the person chooses one by one: a file that only came with its folder,
    /// which a tool may have written, and a file another profile has a copy of.
    pub capture: Option<Action>,
    /// What a restore of everything does with the row; `None` leaves it out.
    pub restore: Option<Action>,
    /// For a new file that `capture` leaves out: the first folder below the tracked one it's in,
    /// to show many as one. `None` for a file directly in the tracked folder.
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
            cant_compare: cant_compare(ctx, &status.issues),
        };
        for file in &status.files {
            let capture = default_capture(ctx, file);
            let left_to_choose = file.state == State::Untracked && capture.is_none();
            let row = Row {
                file: file.clone(),
                actions: file.state.actions().to_vec(),
                capture,
                restore: default_restore(file),
                folder: left_to_choose
                    .then(|| first_folder(ctx, &file.path))
                    .flatten(),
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

/// Each path once, with the first reason found. Sockets and the like aren't here: they're never
/// config, so there's nothing to say or do.
fn cant_compare(ctx: &Context, issues: &[Issue]) -> Vec<CantCompare> {
    let mut listed: Vec<CantCompare> = Vec::new();
    for issue in issues {
        let path = issue.path();
        // Below the repo comes the profile, then the path in home.
        let in_repo = path.strip_prefix(ctx.repo()).ok();
        let relative = match in_repo {
            Some(inside) => inside.components().skip(1).collect::<PathBuf>(),
            None => path.strip_prefix(&ctx.env().home).unwrap_or(path).into(),
        };
        let shown = format!("~/{}", relative.to_string_lossy().replace('\u{fffd}', "?"));
        let (folder, why) = match issue {
            Issue::Unreadable { path, source } => {
                let reason = source.kind().to_string();
                let in_repo = in_repo.is_some();
                (path.is_dir(), WhyNot::Unreadable { reason, in_repo })
            }
            Issue::UncommittedInRepo(_) => (false, WhyNot::Uncommitted),
            Issue::LinkedFolder(_) => (true, WhyNot::LinkedFolder),
            Issue::NonUtf8Name(path) => (path.is_dir(), WhyNot::NameNotUtf8),
            Issue::NotAFile(_) => continue,
        };
        if !listed.iter().any(|other| other.path == shown) {
            listed.push(CantCompare {
                path: shown,
                folder,
                why,
            });
        }
    }
    listed.sort_by(|a, b| a.path.cmp(&b.path));
    listed
}

/// The first folder below the tracked folder holding `path`; `None` for a file directly in it.
fn first_folder(ctx: &Context, path: &HomePath) -> Option<HomePath> {
    let entry = ctx.entry_containing(path)?;
    let inside = &path.relative()[entry.target.relative().len() + 1..];
    let (first, _) = inside.split_once('/')?;
    HomePath::try_from(format!("{}/{first}", entry.target)).ok()
}

/// A new file is captured with everything else when it was named itself: it's its entry's whole
/// target, or its entry's list names it (a recipe's, or a pick), not only a folder it's in. But a
/// file another profile has a copy of is left out: it may be here only because this machine used
/// that profile.
fn default_capture(ctx: &Context, file: &FileStatus) -> Option<Action> {
    match file.state {
        State::ChangedHere { .. } => Some(Action::Capture),
        State::DeletedHere => Some(Action::CaptureDeletion),
        State::Untracked if file.also_in.is_none() && named_itself(ctx, file) => {
            Some(Action::Track)
        }
        _ => None,
    }
}

pub(crate) fn default_restore(file: &FileStatus) -> Option<Action> {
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

/// What frames a list of everything tracked: which folders are, what else could be, and what the
/// data repo holds for other machines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Inventory {
    /// This machine's tracked folders, to list their files together.
    pub folders: Vec<HomePath>,
    /// App folders here dotlens has a recipe for, with nothing in them tracked, and the recipe.
    pub recipes: Vec<(HomePath, String)>,
    /// Files of the profiles this machine doesn't use.
    pub elsewhere: Vec<Elsewhere>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Elsewhere {
    pub profile: ProfileName,
    pub files: Vec<HomePath>,
}

pub fn inventory(ctx: &Context) -> Result<Inventory> {
    let home = &ctx.env().home;
    let mine = |profile: &ProfileName| ctx.config().profiles.contains(profile);
    let entries: Vec<&HomePath> = ctx
        .manifest()
        .entries
        .iter()
        .filter(|entry| mine(&entry.profile))
        .map(|entry| &entry.target)
        .collect();
    let recipes = recipes()
        .iter()
        .flat_map(|recipe| {
            std::iter::once(&recipe.target)
                .chain(&recipe.target_linux)
                .filter_map(|target| HomePath::try_from(format!("~/{target}")).ok())
                .map(|target| (target, recipe.name.clone()))
        })
        .filter(|(target, _)| target.under(home).is_dir())
        .filter(|(target, _)| {
            !entries
                .iter()
                .any(|entry| *entry == target || entry.contains(target) || target.contains(entry))
        })
        .collect();
    let mut elsewhere = Vec::new();
    for profile in ctx.manifest().profiles.keys().filter(|p| !mine(p)) {
        let prefix = format!("{profile}/");
        let files: Vec<HomePath> = ctx
            .committed_under(&prefix)?
            .iter()
            .filter_map(|repo_path| repo_path.strip_prefix(&prefix))
            .filter_map(|relative| HomePath::try_from(format!("~/{relative}")).ok())
            .collect();
        if !files.is_empty() {
            elsewhere.push(Elsewhere {
                profile: profile.clone(),
                files,
            });
        }
    }
    Ok(Inventory {
        folders: entries
            .into_iter()
            .filter(|target| target.under(home).is_dir())
            .cloned()
            .collect(),
        recipes,
        elsewhere,
    })
}

/// The data repo's profiles, and which this machine uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProfileList {
    /// In name order.
    pub profiles: Vec<ProfileRow>,
    /// Profiles this machine's config names that `dotlens.toml` doesn't have: every command but
    /// the ones for profiles refuses to run until it uses another.
    pub missing: Vec<ProfileName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProfileRow {
    pub name: ProfileName,
    /// This machine uses it.
    pub used: bool,
    /// The files and folders it tracks, in `dotlens.toml`'s order.
    pub targets: Vec<HomePath>,
}

/// Reads nothing more than what's loaded, so it works on a [`Context::load_unchecked`] one.
pub fn profiles(ctx: &Context) -> ProfileList {
    let used = &ctx.config().profiles;
    let known = &ctx.manifest().profiles;
    ProfileList {
        profiles: profile_rows(ctx.manifest(), used),
        missing: used
            .iter()
            .filter(|name| !known.contains_key(name))
            .cloned()
            .collect(),
    }
}

/// The profiles of a data repo, for a machine that uses `used`: none yet, right after a clone.
pub fn profile_rows(manifest: &Manifest, used: &[ProfileName]) -> Vec<ProfileRow> {
    let row = |name: &ProfileName| ProfileRow {
        name: name.clone(),
        used: used.contains(name),
        targets: manifest.targets(name),
    };
    manifest.profiles.keys().map(row).collect()
}

/// What switching this machine to a profile changes. Nothing in home does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UseProfileView {
    pub profile: ProfileName,
    /// The profiles this machine stops using: "the old profiles" below.
    pub stops: Vec<ProfileName>,

    // Before the switch: what the old profiles have here.
    /// What the old profiles track and the new one doesn't. The files stay as they are.
    pub no_longer_synced: Vec<NotTaken>,
    /// Files with a change here that isn't captured in the old profile.
    pub uncaptured: Vec<FileStatus>,
    /// Why some files, or all, couldn't be checked for a change that isn't captured.
    pub unchecked: Vec<String>,

    // After the switch: what status will say.
    /// What an apply of everything will replace, add or delete here.
    pub to_apply: Vec<FileStatus>,
    /// The files status will ask the person to choose for.
    pub to_choose: Vec<HomePath>,
    /// Files the old profile had a copy of and the new one takes without having one. Status will
    /// call them new here.
    pub left_behind: Vec<HomePath>,
    /// Why the plan can't tell what status will say. `to_apply`, `to_choose` and `left_behind` are
    /// empty then.
    pub to_apply_unknown: Option<String>,
}

/// A file or folder the old profile tracks, and the new one doesn't, or not all of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotTaken {
    pub target: HomePath,
    /// The files in the folder that the new profile doesn't take; empty when it takes none of the
    /// folder.
    pub files: Vec<HomePath>,
}

/// What removing a profile takes out of the data repo, in one commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemoveProfileView {
    pub profile: ProfileName,
    /// The files and folders it tracks.
    pub targets: Vec<HomePath>,
    /// How many files leave the data repo.
    pub files: usize,
    /// Files in the profile's folder that no entry takes, by repo path. Someone put them there by
    /// hand, so they stay.
    pub left: Vec<String>,
}

/// When a file was last captured, and from which machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LastCapture {
    pub time: Timestamp,
    /// `None` for a commit dotlens didn't make.
    pub machine: Option<String>,
}

/// The last commit that touched the snapshot at `repo_path`; `None` when none has.
pub fn last_capture(ctx: &Context, repo_path: &str) -> Result<Option<LastCapture>> {
    // As written, never as a pattern: a path may hold `[` or `*`.
    let path = format!(":(literal){repo_path}");
    let args = ["log", "-1", "--format=%H %ct", "--", &path];
    let said = git::run(ctx.env(), ctx.repo(), &args)?;
    let Some((commit, seconds)) = said.trim().split_once(' ') else {
        return Ok(None);
    };
    let time = seconds
        .parse()
        .ok()
        .and_then(|seconds| Timestamp::from_second(seconds).ok())
        .ok_or_else(|| Error::GitOutput(said.trim().to_string()))?;
    let machine = ctx.makers(&[commit])?.pop().and_then(|maker| maker.name);
    Ok(Some(LastCapture { time, machine }))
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

    // It may be here only because this machine used that profile.
    #[test]
    fn a_new_file_another_profile_has_a_copy_of_isnt_captured_by_default() {
        let entry = "[[entry]]\nprofile = \"work\"\ntarget = \"~/.pi/agent\"\n";
        for (entry, has, expected) in [
            (entry, None, [Some(Track); 2]),
            (entry, Some(".pi/agent/settings.json"), [None, Some(Track)]),
            // It stopped tracking the file, and still has it.
            ("", Some(".pi/agent/settings.json"), [None, Some(Track)]),
            // Git on a Mac stores the accent as one character.
            ("", Some(".pi/agent/cafe\u{301}"), [Some(Track), None]),
        ] {
            let manifest = format!("{MANIFEST}[profiles.work]\n{entry}").replace(
                "include = [\"settings.json\"]",
                "include = [\"settings.json\", \"cafe\u{301}\"]",
            );
            let fx = Fixture::new(&manifest, &["base"]);
            fx.live(".pi/agent/settings.json", "{}\n")
                .live(".pi/agent/cafe\u{301}", "x\n");
            if let Some(path) = has {
                fx.snapshot(&format!("work/{path}"), "other\n");
            }

            let mut capture = overview(&fx).capture;

            capture.sort_by_key(|row| !row.file.path.relative().ends_with("json"));
            let taken: Vec<_> = capture.iter().map(|row| row.capture).collect();
            assert_eq!(taken, expected, "{has:?}");
        }
    }

    // The listing is one git call, and only when something new could be another profile's.
    #[test]
    fn the_other_profiles_files_are_listed_once_and_only_for_new_files() {
        let two = format!("{MANIFEST}[profiles.work]\n");
        for (manifest, new, expected) in [
            (&two, &["a", "b", "c"][..], 1),
            (&two, &[], 0),
            (&MANIFEST.to_string(), &["a"], 0),
        ] {
            let mut fx = Fixture::new(manifest, &["base"]);
            for name in new {
                fx.live(&format!(".config/app/{name}"), "x\n");
            }
            let log = fx.dir.path().join("git.log");
            fx.env.git = crate::git::tests::logging_git(fx.dir.path(), &log);

            overview(&fx);

            let log = std::fs::read_to_string(&log).unwrap();
            assert_eq!(log.matches("ls-tree").count(), expected, "{log}");
        }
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
    fn the_inventory_names_folders_recipes_not_used_and_other_profiles_files() {
        let manifest = format!(
            "{MANIFEST}[profiles.work]\n[profiles.empty]\n\
             [[entry]]\nprofile = \"work\"\ntarget = \"~/.config/vpn\"\n"
        );
        let fx = Fixture::new(&manifest, &["base"]);
        fx.live(".config/app/a", "x")
            .live(".pi/agent/settings.json", "{}")
            .live(".claude/settings.json", "{}")
            .snapshot("work/.config/vpn/one.conf", "1")
            .snapshot("work/.config/vpn/two.conf", "2");
        let inventory = |fx: &Fixture| inventory(&Context::load(fx.env.clone()).unwrap()).unwrap();

        let found = inventory(&fx);

        let paths = |list: &[HomePath]| {
            let paths = list.iter().map(|path| path.to_string());
            paths.collect::<Vec<_>>()
        };
        assert_eq!(paths(&found.folders), ["~/.config/app", "~/.pi/agent"]);
        let recipes: Vec<(String, &str)> = found
            .recipes
            .iter()
            .map(|(path, name)| (path.to_string(), name.as_str()))
            .collect();
        assert_eq!(recipes, [("~/.claude".to_string(), "claude")]);
        assert_eq!(found.elsewhere.len(), 1, "a profile with no files isn't");
        assert_eq!(found.elsewhere[0].profile.as_str(), "work");
        assert_eq!(
            paths(&found.elsewhere[0].files),
            ["~/.config/vpn/one.conf", "~/.config/vpn/two.conf"]
        );

        // A folder in it tracked by itself: something of the app's is.
        let manifest =
            format!("{MANIFEST}[[entry]]\nprofile = \"base\"\ntarget = \"~/.claude/skills\"\n");
        let fx = Fixture::new(&manifest, &["base"]);
        fx.live(".claude/skills/s.md", "x");
        assert!(inventory(&fx).recipes.is_empty());
    }

    #[test]
    fn the_last_capture_says_when_and_from_which_machine() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.live(".config/app/a", "1");
        let last = |path: &str| {
            let ctx = Context::load(fx.env.clone()).unwrap();
            last_capture(&ctx, path).unwrap()
        };
        assert_eq!(last("base/.config/app/a"), None);

        let mut ctx = Context::load(fx.env.clone()).unwrap();
        let pick = crate::Pick {
            repo_path: "base/.config/app/a".into(),
            action: Track,
        };
        let plan = ctx.plan_capture(&[pick]).unwrap();
        ctx.apply_capture(plan).unwrap();

        let found = last("base/.config/app/a").unwrap();
        assert_eq!(found.machine.as_deref(), Some(&*ctx.config().machine));
        assert_eq!(last("base/.config/app/[a]"), None, "never a pattern");
        // One git made by hand has no machine.
        fx.snapshot("base/.config/app/b", "2");
        assert_eq!(last("base/.config/app/b").unwrap().machine, None);
    }

    #[test]
    fn the_last_capture_is_from_the_machine_as_its_called_now() {
        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.base("base/other", None);
        fx.captured_on(
            "old-name",
            Some(&fx.saved_id()),
            ("base/.config/app/a", "1"),
        );
        fx.captured_on("mini", Some("ID1"), ("base/.config/app/b", "2"));
        fx.captured_on("studio", Some("ID1"), ("base/.config/app/c", "3"));
        fx.rename("new-name");
        let ctx = Context::load(fx.env.clone()).unwrap();
        let from = |path: &str| last_capture(&ctx, path).unwrap().unwrap().machine;

        // This machine hasn't committed under its new name yet.
        assert_eq!(from("base/.config/app/a").as_deref(), Some("new-name"));
        assert_eq!(from("base/.config/app/b").as_deref(), Some("studio"));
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
        fx.snapshot_uncommitted("base/.gitconfig", "[user]\n");

        insta::assert_json_snapshot!(overview(&fx));
    }

    #[test]
    fn the_profiles_as_json() {
        let manifest = format!(
            "{MANIFEST}[profiles.empty]\n[profiles.work]\n[[entry]]\nprofile = \"work\"\ntarget = \"~/.npmrc\"\n"
        );
        let fx = Fixture::new(&manifest, &["base", "old"]);
        let ctx = Context::load_unchecked(fx.env.clone()).unwrap();

        insta::assert_json_snapshot!(profiles(&ctx));
    }

    #[test]
    fn what_cant_be_compared_is_listed_once_by_path_with_why() {
        use crate::Issue;
        use std::os::unix::ffi::OsStrExt;
        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.live(".config/app/private/a", "x");
        let ctx = Context::load(fx.env.clone()).unwrap();
        let (home, repo) = (&fx.env.home, &fx.repo);
        let denied = |path| Issue::Unreadable {
            path,
            source: std::io::Error::from_raw_os_error(13),
        };
        let odd = std::ffi::OsStr::from_bytes(b"caf\xe9.txt");
        let status = Status {
            issues: vec![
                Issue::UncommittedInRepo(repo.join("base/.gitconfig")),
                denied(home.join(".config/app/token")),
                denied(repo.join("base/.config/app/token")),
                denied(home.join(".config/app/private")),
                denied(repo.join("base/.config/app/there")),
                Issue::LinkedFolder(home.join(".config/app/themes")),
                Issue::NonUtf8Name(home.join(".config/app").join(odd)),
                Issue::NotAFile(home.join(".config/app/socket")),
            ],
            ..Status::default()
        };

        let listed = Overview::new(&ctx, &status).cant_compare;

        let unreadable = |in_repo| WhyNot::Unreadable {
            reason: "permission denied".into(),
            in_repo,
        };
        let expected = [
            ("~/.config/app/caf?.txt", false, WhyNot::NameNotUtf8),
            ("~/.config/app/private", true, unreadable(false)),
            ("~/.config/app/themes", true, WhyNot::LinkedFolder),
            ("~/.config/app/there", false, unreadable(true)),
            ("~/.config/app/token", false, unreadable(false)),
            ("~/.gitconfig", false, WhyNot::Uncommitted),
        ]
        .map(|(path, folder, why)| CantCompare {
            path: path.into(),
            folder,
            why,
        });
        assert_eq!(listed, expected);
    }
}
