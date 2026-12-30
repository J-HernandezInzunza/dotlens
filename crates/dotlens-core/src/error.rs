use std::io;
use std::path::PathBuf;

use crate::compare::{Action, State};
use crate::git::RepoState;
use crate::paths::{HomePath, ProfileName};

/// Every failure the engine reports. Frontends decide how to show them.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("HOME is not set; dotlens needs it to find the files it tracks")]
    HomeNotSet,

    #[error("HOME must be an absolute path, got `{0}`")]
    HomeNotAbsolute(PathBuf),

    #[error("can't read `{path}`")]
    Read { path: PathBuf, source: io::Error },

    #[error("can't write `{path}`")]
    Write { path: PathBuf, source: io::Error },

    #[error("`{path}` isn't valid: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },

    #[error("can't serialize `{path}`: {source}")]
    Serialize {
        path: PathBuf,
        source: toml::ser::Error,
    },

    #[error("`{path}` is version {found}; this dotlens reads version {supported}. Upgrade dotlens")]
    UnsupportedVersion {
        path: PathBuf,
        found: u32,
        supported: u32,
    },

    #[error("`{path}` has problems:{}", bullets(problems))]
    InvalidManifest {
        path: PathBuf,
        problems: Vec<Problem>,
    },

    #[error("`{path}` isn't a valid sync state: {source}")]
    ParseState {
        path: PathBuf,
        source: serde_json::Error,
    },

    #[error("can't run git at `{path}`; dotlens needs git installed")]
    GitNotFound { path: PathBuf, source: io::Error },

    #[error("can't run git at `{path}`")]
    GitNotStarted { path: PathBuf, source: io::Error },

    #[error("`git {args}` failed: {stderr}")]
    Git { args: String, stderr: String },

    #[error("git printed something dotlens can't read: `{0}`")]
    GitOutput(String),

    #[error("the data repo `{0}` has no commits yet")]
    RepoHasNoCommits(PathBuf),

    #[error("can't edit `{path}`: {message}")]
    EditManifest { path: PathBuf, message: String },

    #[error("`{0}` is on a built-in deny list (secrets, caches, state), so it can't be tracked")]
    TargetDenied(HomePath),

    #[error("`{path}` can't be tracked: dotlens keeps its data repo at `{}`", repo.display())]
    HoldsDataRepo { path: HomePath, repo: PathBuf },

    #[error("`{0}` doesn't exist on this machine")]
    TargetMissing(HomePath),

    #[error("this machine doesn't use profile `{0}`; `dotlens profile use {0}` switches to it")]
    ProfileNotChosen(ProfileName),

    #[error("dotlens.toml has no profile `{profile}`; it has {}", names(.known))]
    NoSuchProfile {
        profile: ProfileName,
        known: Vec<ProfileName>,
    },

    #[error("there's already a profile `{0}`")]
    ProfileExists(ProfileName),

    #[error(
        "`{name}` differs from profile `{existing}` only in case, and on a Mac the two would be one folder; choose another name"
    )]
    ProfileNameTooClose {
        name: ProfileName,
        existing: ProfileName,
    },

    #[error("this machine already uses profile `{0}`")]
    ProfileAlreadyUsed(ProfileName),

    #[error(
        "this machine uses profile `{0}`; switch to another one first, with `dotlens profile use <name>`"
    )]
    ProfileInUse(ProfileName),

    #[error(
        "the data repo already has files in `{0}/`; delete that folder with git, or choose another name"
    )]
    ProfileFolderTaken(ProfileName),

    #[error("this machine's profiles changed since dotlens read them (now {}); try again", names(.0))]
    ProfilesChanged(Vec<ProfileName>),

    #[error("`{0}` is already tracked")]
    AlreadyTracked(HomePath),

    #[error(
        "`{path}` is still left out by an ignore pattern in `{entry}`'s entry; edit its `ignore` list in dotlens.toml"
    )]
    StillIgnored { path: HomePath, entry: HomePath },

    #[error("`{0}` isn't inside a folder this machine tracks")]
    NotInTrackedFolder(HomePath),

    #[error("`{0}` isn't tracked on this machine")]
    NotAnEntry(HomePath),

    #[error("`{path}` is inside `{entry}`, which stays tracked; ignore it to leave it out")]
    InsideEntry { path: HomePath, entry: HomePath },

    #[error("`{}` changed since dotlens read it; try again", .0.display())]
    ManifestChanged(PathBuf),

    #[error(
        "`{path}` is a link into `{repo}`, another git repo; `dotlens track {path}` replaces the link with a real copy"
    )]
    RepoLink { path: HomePath, repo: String },

    #[error("can't copy `{}`: it isn't a file, a folder or a link, or its name isn't UTF-8", .0.display())]
    NotCopied(PathBuf),

    #[error("can't write `{}` while `{}` is there", path.display(), by.display())]
    InTheWay { path: PathBuf, by: PathBuf },

    #[error("`{0}` is a link here; dotlens doesn't write inside a linked folder")]
    LinkedFolder(HomePath),

    #[error("`{0}` isn't in this machine's status")]
    NotInStatus(String),

    #[error("`{0}` is both picked to capture and inside a path to ignore; choose one")]
    PickedAndIgnored(String),

    #[error("`{repo_path}` is {}, which doesn't offer {}", .state.name(), .action.name())]
    NotOffered {
        repo_path: String,
        action: Action,
        state: State,
    },

    #[error("{} isn't something capture does (`{repo_path}`)", .action.name())]
    NotACaptureAction { repo_path: String, action: Action },

    #[error("{} isn't something apply does (`{repo_path}`)", .action.name())]
    NotARestoreAction { repo_path: String, action: Action },

    #[error("no complete backup named `{0}`")]
    BackupNotFound(String),

    #[error("`{0}` in the backup doesn't match what was recorded; not putting it back")]
    BackupCorrupt(PathBuf),

    #[error("changed since the apply or merge, so undo won't overwrite: {}", .0.join(", "))]
    ChangedSinceRestore(Vec<String>),

    #[error("changed since the plan was made; review again: {}", .0.join(", "))]
    ChangedSincePlan(Vec<String>),

    #[error(
        "the data repo moved from {} to {} since the plan was made; review again",
        short(planned),
        short(now)
    )]
    RepoMovedSincePlan { planned: String, now: String },

    #[error("the data repo is {}; {}", .0.doing(), .0.way_out())]
    RepoBusy(RepoState),

    #[error("the data repo has uncommitted changes in {}; commit or discard them first", .0.join(", "))]
    RepoDirty(Vec<String>),

    #[error("`{0}` isn't a commit hash")]
    BadRootCommit(String),

    #[error("another dotlens ({}) is working on this repo; try again when it finishes (lock: `{path}`)",
        pid.map_or("PID unknown".to_string(), |pid| format!("PID {pid}")))]
    Locked { path: PathBuf, pid: Option<u32> },

    #[error("`{pattern}` isn't a valid pattern: {source}")]
    BadPattern {
        pattern: String,
        source: ignore::Error,
    },

    #[error("this machine is already set up for dotlens (`{}`)", .0.display())]
    AlreadySetUp(PathBuf),

    #[error("`{}` already exists and isn't empty; choose another folder", .0.display())]
    FolderNotEmpty(PathBuf),

    #[error("`{}` is a git repo already, and dotlens starts one of its own. Keep yours, and name a new folder: `dotlens init ~/dotlens-data`. Then track your files where they are in home; \"Already have a dotfiles repo?\" in the README says how", .0.display())]
    RepoAlready(PathBuf),

    #[error("`{0}` has no dotlens.toml at its root, so it isn't a dotlens data repo")]
    NotADataRepo(String),

    #[error("the data repo has no remote to push to; add one with `git -C {} remote add origin <url>`", .0.display())]
    NoRemote(PathBuf),

    #[error("the data repo has several remotes ({}) and none is `origin`; push once with git to choose", .0.join(", "))]
    ChooseRemote(Vec<String>),

    #[error("`{0}` has no upstream to pull from yet; push it once first")]
    NoUpstream(String),

    #[error(
        "the data repo and its remote have both moved on ({ahead} new here, {behind} new there), and a plain pull only fast-forwards. `dotlens pull --rebase` puts this machine's commits after the remote's"
    )]
    Diverged { ahead: usize, behind: usize },

    // `-X` and not `-c merge.renames=false`: git forgets that one at `git rebase --continue`.
    // `-s recursive` for git 2.34 to 2.49, whose default strategy ignores `no-renames`.
    #[error(
        "both machines changed {} since they last shared, so git can't put this machine's commits after the remote's on its own; nothing changed. In the data repo, run `git pull --rebase -s recursive -X no-renames` and resolve the conflict with git",
        .0.join(", ")
    )]
    RebaseConflict(Vec<String>),

    #[error("the remote has commits this machine doesn't ({behind}); pull them first")]
    RemoteAhead { behind: usize },

    #[error("the outgoing commits add secrets ({0} found); nothing was pushed")]
    SecretsInOutgoing(usize),

    #[error("`{path}` has problems:{}", bullets(problems))]
    InvalidMachineConfig {
        path: PathBuf,
        problems: Vec<Problem>,
    },

    /// The config as saved: no command but the ones for profiles runs until it's repaired.
    #[error(
        "`{path}` has problems:{}\nChoose this machine's profile with `dotlens profile use <name>`; `dotlens profile` lists them.",
        bullets(problems)
    )]
    ProfilesUnusable {
        path: PathBuf,
        problems: Vec<Problem>,
    },
}

/// One thing wrong in an otherwise parseable manifest or machine config.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Problem {
    #[error("`{target}` uses profile `{profile}`, which isn't under [profiles]")]
    UndeclaredProfile {
        profile: ProfileName,
        target: HomePath,
    },

    #[error("`{profile}` tracks `{target}` twice")]
    DuplicateEntry {
        profile: ProfileName,
        target: HomePath,
    },

    #[error("`{profile}` tracks `{inner}` inside `{outer}`; track one or the other")]
    NestedEntries {
        profile: ProfileName,
        outer: HomePath,
        inner: HomePath,
    },

    #[error("profile `{0}` isn't in dotlens.toml")]
    UnknownProfile(ProfileName),

    #[error("profile `{0}` is listed twice")]
    ProfileListedTwice(ProfileName),

    #[error("`{first}` and `{second}` both hold `{target}`")]
    SameTarget {
        first: ProfileName,
        second: ProfileName,
        target: HomePath,
    },

    #[error("`{outer_profile}` holds `{outer}`, which contains `{inner_profile}`'s `{inner}`")]
    TargetInside {
        outer_profile: ProfileName,
        outer: HomePath,
        inner_profile: ProfileName,
        inner: HomePath,
    },
}

/// A commit id as git shortens it.
fn short(id: &str) -> &str {
    &id[..id.len().min(7)]
}

pub(crate) fn names(profiles: &[ProfileName]) -> String {
    let names: Vec<&str> = profiles.iter().map(ProfileName::as_str).collect();
    names.join(", ")
}

fn bullets(problems: &[Problem]) -> String {
    problems.iter().map(|p| format!("\n  - {p}")).collect()
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_states_and_repo_states_read_as_words() {
        let repo_path = "base/.zshrc".to_string();
        for (err, text) in [
            (
                Error::NotOffered {
                    repo_path: repo_path.clone(),
                    action: Action::Restore,
                    state: State::ChangedHere { mode_only: false },
                },
                "`base/.zshrc` is changed here, which doesn't offer apply",
            ),
            (
                Error::NotOffered {
                    repo_path: repo_path.clone(),
                    action: Action::Merge,
                    state: State::DeletedThere,
                },
                "`base/.zshrc` is deleted in the data repo, which doesn't offer merge",
            ),
            (
                Error::NotACaptureAction {
                    repo_path: repo_path.clone(),
                    action: Action::TakeSnapshot,
                },
                "take the data repo's version isn't something capture does (`base/.zshrc`)",
            ),
            (
                Error::NotARestoreAction {
                    repo_path: repo_path.clone(),
                    action: Action::KeepLive,
                },
                "keep this machine's version isn't something apply does (`base/.zshrc`)",
            ),
            (
                Error::RepoMovedSincePlan {
                    planned: "0e6ccfe3a4b9d2e1f0a7c8b5d4e3f2a1b0c9d8e7".into(),
                    now: "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b".into(),
                },
                "the data repo moved from 0e6ccfe to 1a2b3c4 since the plan was made; review again",
            ),
            (
                Error::RepoBusy(RepoState::Merging),
                "the data repo is in the middle of a merge; finish or abort it with git first",
            ),
            (
                Error::RepoBusy(RepoState::Detached),
                "the data repo is not on a branch (detached HEAD); switch to a branch with git first",
            ),
        ] {
            assert_eq!(err.to_string(), text);
        }
    }
}
