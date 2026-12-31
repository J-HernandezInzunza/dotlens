//! The dotlens engine. No UI code: the CLI, TUI and desktop app all call into this crate.

pub mod backup;
pub mod capture;
mod commit;
pub mod compare;
mod content;
pub mod context;
pub mod diff;
pub mod env;
pub mod error;
mod fs_util;
pub mod git;
mod history;
mod links;
pub mod listing;
pub mod machine;
pub mod manifest;
pub mod merge;
mod outcomes;
pub mod paths;
mod profiles;
pub mod recipes;
pub mod restore;
pub mod rules;
pub mod scan;
mod scripts;
pub mod secrets;
pub mod setup;
pub mod state;
mod switch;
pub mod sync;
pub mod track;
pub mod view;
pub mod watch;

pub use backup::{BackupEntry, BackupInfo, BackupKind, Since, UndoItem, UndoPlan};
pub use capture::{
    Adopt, CaptureItem, CaptureOutcome, CapturePlan, IgnoreItem, LeftOut, LeftOutReason, Pick,
    Warning,
};
pub use compare::{Action, Base, FileState, State, classify};
pub use context::{Context, FileStatus, Status};
pub use diff::{BaseKind, ConflictDiff, Direction, FileDiff, Hunk, Line, LineKind, Side};
pub use env::{Clock, Env, FixedClock, SystemClock};
pub use error::{Error, Problem, Result};
pub use git::RepoState;
pub use links::{LinkOutcome, LinkPlan, RepoLink};
pub use listing::{
    Found, Inside, Lister, Listing, Membership, Node, NodeKind, NodeStatus, Preview, SEARCH_CAP,
    SearchEnd, Takes, TooLarge,
};
pub use machine::{MachineConfig, MachineName, RepoPath, Theme};
pub use manifest::{AllowedSecret, Entry, Manifest, Profile, RecipePin, Secrets};
pub use merge::{MergeItem, MergeOutcome, MergePlan};
pub use outcomes::{Outcome, PathChoices};
pub use paths::{HomePath, Mode, ProfileName};
pub use profiles::RemoveProfilePlan;
pub use recipes::{
    MixedFile, Recipe, SUGGESTED_FILES, SUGGESTED_FOLDERS, mixed_files, recipe_for, recipes,
};
pub use restore::{MergeTool, Merged, RestoreItem, RestoreOutcome, RestorePlan};
pub use scan::{Issue, Item, ItemKind, Scan, scan};
pub use setup::{check_new_repo, clone_repo, init, set_up_machine};
pub use state::{MachineId, Op, Record, RepoId, StateLock, SyncState};
pub use switch::UseProfilePlan;
pub use sync::{CommitInfo, Fetcher, PullOutcome, PushFinding, PushPlan};
pub use track::{
    ChoicesPlan, IgnoreOutcome, RecipeOffer, Track, TrackOutcome, TrackPlan, TrackWarning,
    UntrackPlan,
};
pub use view::{
    CaptureEntry, CaptureView, Elsewhere, Header, Inventory, LastCapture, LeftOutEntry, MergeEntry,
    MergeView, NotTaken, Overview, ProfileList, ProfileRow, PushView, RemoveProfileView,
    RestoreEntry, RestoreView, Row, UndoEntry, UndoView, Upstream, UseProfileView,
};
pub use watch::{WatchPlan, WatchRoot};
