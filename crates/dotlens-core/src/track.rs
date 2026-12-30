//! Track and Ignore: add entries to `dotlens.toml`, grow an entry's ignore list,
//! and offer newer built-in recipes. Each change is edited into the manifest in place and
//! committed with a `Machine:` trailer, like a capture. Tracking is planned first: with
//! `capture_on_track`, the plan also captures the files it adds, in the same commit.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::capture::{
    CaptureItem, CapturePlan, IgnoreItem, Pick, StartFrom, file_count, file_lines,
};
use crate::commit::Change;
use crate::compare::{Action, State};
use crate::content::{Content, read_live};
use crate::context::{Basis, Context};
use crate::diff::{FileDiff, manifest_diff};
use crate::manifest::{
    Entry, MANIFEST_FILE, Manifest, RecipePin, edited, edited_text, entry_table, push_entry,
    remove_entry, set_list, show_lists, with_modes,
};
use crate::paths::Mode;
use crate::paths::{HomePath, ProfileName};
use crate::recipes::{Recipe, mixed_files, recipe_for, recipes};
use crate::rules::{HiddenNames, Rules, literal};
use crate::scan::{ItemKind, scan, takes_any};
use crate::scripts::is_script;
use crate::state::Op;
use crate::view::CaptureView;
use crate::{Error, Result, git};

/// A path to track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    pub path: HomePath,
    pub profile: ProfileName,
    /// All of a folder: not only its recipe's list, nor only what was picked in it. What the
    /// built-in lists and its `ignore` list leave out stays out.
    pub whole: bool,
    /// Track a link into another git repo as a link. Otherwise it's refused here:
    /// [`Context::plan_track_links`] replaces it with a real copy.
    pub keep_links: bool,
}

impl Track {
    pub fn new(path: HomePath, profile: ProfileName) -> Track {
        Track {
            path,
            profile,
            whole: false,
            keep_links: false,
        }
    }

    pub fn whole(path: HomePath, profile: ProfileName) -> Track {
        Track {
            whole: true,
            ..Track::new(path, profile)
        }
    }

    fn subject(&self, profile: &ProfileName) -> String {
        let what = if self.whole { "all of " } else { "" };
        format!("Track {what}{} in {profile}", self.path)
    }
}

/// What [`Context::ignore`] committed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IgnoreOutcome {
    pub commit: String,
    /// Paths whose snapshots the commit removed from the data repo; the live files stay.
    pub removed: Vec<HomePath>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackOutcome {
    /// The entry as it is now: new, or the folder's entry with the path opted in.
    pub entry: Entry,
    pub commit: String,
    pub warnings: Vec<TrackWarning>,
    /// When the path was inside a tracked folder: the pattern opted in to (`skills/`), or `None`
    /// when tracking it only took back an ignore.
    pub added: Option<String>,
    /// The recipe's other folders that exist here and aren't tracked, to offer next.
    pub available: Vec<HomePath>,
    /// Paths in the data repo captured in the same commit.
    pub captured: Vec<String>,
}

/// What tracking a path will do, for the frontend to show before applying: the entry as it
/// will be, and with `capture_on_track` a capture of the files it adds. Read-only outside the
/// engine, so what's applied is what was planned.
#[derive(Debug, Clone)]
pub struct TrackPlan {
    basis: Basis,
    change: ManifestChange,
    capture: Option<(CapturePlan, CaptureView)>,
    manifest: FileDiff,
}

impl TrackPlan {
    /// The entry as it will be: new, or the folder's entry with the path opted in.
    pub fn entry(&self) -> &Entry {
        &self.change.entry
    }

    pub fn warnings(&self) -> &[TrackWarning] {
        &self.change.warnings
    }

    /// See [`TrackOutcome::added`].
    pub fn added(&self) -> Option<&str> {
        self.change.added.as_deref()
    }

    /// See [`TrackOutcome::available`].
    pub fn available(&self) -> &[HomePath] {
        &self.change.available
    }

    /// The files captured, as planned.
    pub(crate) fn capture_items(&self) -> &[CaptureItem] {
        let plan = self.capture.as_ref().map(|(plan, _)| plan);
        plan.map_or(&[], |plan| plan.items())
    }

    /// The plan made in another folder than `home`, as it reads there: an absolute link into home
    /// doesn't leave it.
    pub(crate) fn in_home(mut self, home: &Path) -> TrackPlan {
        self.change.warnings.retain(|warning| {
            !matches!(warning, TrackWarning::LinkOutsideHome { target, .. } if Path::new(target).starts_with(home))
        });
        self
    }

    /// The change to `dotlens.toml`: the entry, and `[modes]` lines for captured files.
    pub fn manifest(&self) -> &FileDiff {
        &self.manifest
    }

    /// The files captured with the change, with their diffs and what's left out; `None` when
    /// `capture_on_track` is off. Its `manifest` is `None`: [`TrackPlan::manifest`] covers it.
    pub fn capture(&self) -> Option<&CaptureView> {
        self.capture.as_ref().map(|(_, view)| view)
    }
}

/// What untracking an entry changes, worked out but not written.
struct UntrackChange {
    entry: Entry,
    /// The manifest without the entry, for planning what follows.
    manifest: Manifest,
    text: String,
    removed: Vec<String>,
    removed_paths: Vec<HomePath>,
}

/// Several track, capture and ignore choices planned as one commit; see
/// [`Context::plan_choices`].
#[derive(Debug, Clone)]
pub struct ChoicesPlan {
    /// Applied with [`Context::apply_capture`].
    pub plan: CapturePlan,
    /// The files, diffs, ignores, `dotlens.toml` change and message, against the manifest as it
    /// will be.
    pub view: CaptureView,
    /// What the tracked paths hold that's worth knowing first: scripts, mixed files.
    pub warnings: Vec<TrackWarning>,
}

/// See [`Context::after`].
pub(crate) struct After {
    /// This machine's context with the new manifest in place.
    pub(crate) ctx: Context,
    pub(crate) text: String,
    subjects: Vec<String>,
    warnings: Vec<TrackWarning>,
    untracked: Vec<IgnoreItem>,
    ignored: Vec<IgnoreItem>,
}

/// What untracking an entry will do, for the frontend to show before applying. Read-only
/// outside the engine, so what's applied is what was planned.
#[derive(Debug, Clone)]
pub struct UntrackPlan {
    basis: Basis,
    entry: Entry,
    /// The manifest without the entry or its files' `[modes]` lines.
    text: String,
    /// Snapshots of the entry in the data repo, removed in the same commit.
    removed: Vec<String>,
    removed_paths: Vec<HomePath>,
    manifest: FileDiff,
}

impl UntrackPlan {
    pub fn entry(&self) -> &Entry {
        &self.entry
    }

    /// The change to `dotlens.toml`: the entry and its files' `[modes]` lines removed.
    pub fn manifest(&self) -> &FileDiff {
        &self.manifest
    }

    /// The files whose snapshots leave the data repo; the files here stay.
    pub fn removed(&self) -> &[HomePath] {
        &self.removed_paths
    }
}

/// What ignoring a path changes, worked out but not written.
pub(crate) struct IgnoreChange {
    pub(crate) manifest: Manifest,
    /// The manifest's new text; `None` when the lists already leave the path out.
    pub(crate) text: Option<String>,
    /// Snapshots committed at or under the path, to remove.
    pub(crate) removed: Vec<String>,
    subject: String,
    profile: ProfileName,
}

/// A change to `dotlens.toml`, worked out but not written.
#[derive(Debug, Clone)]
struct ManifestChange {
    entry: Entry,
    /// The manifest with the change in place, for planning what it adds.
    manifest: Manifest,
    text: String,
    subject: String,
    warnings: Vec<TrackWarning>,
    added: Option<String>,
    available: Vec<HomePath>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackWarning {
    /// A file that holds config and secrets together; the secret scan guards every capture, but
    /// the safe setup keeps the secret out of the file.
    MixedFile {
        path: HomePath,
        holds: &'static str,
        safe_setup: &'static str,
    },
    /// A tracked link that points outside home won't mean the same thing on another machine
    ///.
    LinkOutsideHome { path: HomePath, target: String },
    /// Scripts the change starts tracking: they sync as they are to every machine that uses
    /// the profile. `path` is what was tracked.
    Scripts {
        path: HomePath,
        scripts: Vec<HomePath>,
    },
    /// Files the change starts tracking that are rarely config by intent (backup copies,
    /// macOS's own files), with what each is: they're tracked with the rest unless ignored.
    HiddenNames {
        path: HomePath,
        files: Vec<(HomePath, &'static str)>,
    },
}

/// A built-in recipe newer than the one pinned in an entry. Nothing changes until it's
/// accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeOffer {
    pub profile: ProfileName,
    pub target: HomePath,
    pub recipe: String,
    pub from: u32,
    pub to: u32,
    pub add_include: Vec<String>,
    pub remove_include: Vec<String>,
    pub add_ignore: Vec<String>,
    pub remove_ignore: Vec<String>,
    /// What accepting writes: the newer recipe's lists, with the user's own ignores kept.
    /// Opt-ins live in `added`, which accepting doesn't touch.
    include: Vec<String>,
    ignore: Vec<String>,
}

/// Folders many tools share, and the folders holding them: like home, never tracked as a whole
/// for one path inside.
const SHARED_PLACES: &[&str] = &[
    ".config",
    ".local/share",
    ".local/state",
    "Library/Application Support",
];

impl Context {
    /// Adds `target` to `profile` in the manifest and commits it. A folder with a built-in
    /// recipe gets the recipe's lists pinned. Refuses, changing nothing, when the built-in
    /// lists deny the whole target, it doesn't exist here, this machine doesn't use `profile`,
    /// or the entry would duplicate, nest in, or overlap another.
    ///
    /// A path inside a folder this machine tracks opts in to it instead, in that folder's
    /// profile: see [`Context::opt_in`]. A path in an untracked folder tracks the folder with an
    /// allowlist.
    ///
    /// Commits only the manifest; [`Context::plan_track`] also captures, per the machine config.
    pub fn track(&mut self, target: &HomePath, profile: &ProfileName) -> Result<TrackOutcome> {
        let track = Track::new(target.clone(), profile.clone());
        let plan = self.plan_track_with(&track, false)?;
        self.apply_track(plan)
    }

    /// What [`Context::track`] would change, and with `capture_on_track` the capture of the
    /// files it adds (new files at or under `target`). Reads only; refuses as `track` does.
    pub fn plan_track(&self, target: &HomePath, profile: &ProfileName) -> Result<TrackPlan> {
        let track = Track::new(target.clone(), profile.clone());
        self.plan_track_with(&track, self.config.capture_on_track)
    }

    /// [`Context::plan_track`], taking all of the folder `target`; see [`Track::whole`].
    pub fn plan_track_whole(&self, target: &HomePath, profile: &ProfileName) -> Result<TrackPlan> {
        let track = Track::whole(target.clone(), profile.clone());
        self.plan_track_with(&track, self.config.capture_on_track)
    }

    /// [`Context::plan_track`], with every choice `track` holds.
    pub fn plan_track_as(&self, track: &Track) -> Result<TrackPlan> {
        let capture = self.config.capture_on_track;
        // Nothing else captures such a link, so this has to, in a tracked folder too.
        if track.keep_links && self.repo_link(&track.path.under(&self.env.home)).is_some() {
            return self.plan_track_content(track, capture);
        }
        self.plan_track_with(track, capture)
    }

    /// [`Context::plan_track_as`] for a link into another repo, or what's about to take its place.
    /// In a folder tracked already nothing changes in `dotlens.toml`, so it's captured whatever
    /// `capture` says.
    pub(crate) fn plan_track_content(&self, track: &Track, capture: bool) -> Result<TrackPlan> {
        match self.plan_track_with(track, capture) {
            Err(Error::AlreadyTracked(_)) => {}
            planned => return planned,
        }
        let entry = self.manifest.entries.iter().find(|entry| {
            self.config.profiles.contains(&entry.profile)
                && (entry.target == track.path || entry.target.contains(&track.path))
        });
        let entry = entry.ok_or_else(|| Error::NotInTrackedFolder(track.path.clone()))?;
        let change = ManifestChange {
            entry: entry.clone(),
            manifest: self.manifest.clone(),
            text: self.manifest_text()?,
            subject: track.subject(&entry.profile),
            warnings: Vec::new(),
            added: None,
            available: Vec::new(),
        };
        self.plan_change(change, track, true)
    }

    fn plan_track_with(&self, track: &Track, capture: bool) -> Result<TrackPlan> {
        let text = self.manifest_text()?;
        let change = self.change_for(&text, track, true)?;
        self.plan_change(change, track, capture)
    }

    fn plan_change(
        &self,
        change: ManifestChange,
        track: &Track,
        capture: bool,
    ) -> Result<TrackPlan> {
        let basis = self.basis()?;
        let text = self.manifest_text()?;
        let same_lists = change.text == text;
        let capture = if capture {
            let (plan, mut view) = self.capture_after(&change.manifest, track)?;
            view.manifest = None;
            Some((plan, view))
        } else {
            None
        };
        let items = capture
            .as_ref()
            .map_or(&[] as &[CaptureItem], |(plan, _)| plan.items());
        // Its lists take all of it already; what's left out of the capture is worth showing.
        let left_out = capture
            .as_ref()
            .is_some_and(|(_, view)| !view.left_out.is_empty());
        if track.whole && same_lists && items.is_empty() && !left_out {
            return Err(Error::AlreadyTracked(track.path.clone()));
        }
        let manifest = manifest_diff(&self.repo, &self.track_text(&change, items)?)?;
        Ok(TrackPlan {
            basis,
            change,
            capture,
            manifest,
        })
    }

    /// Several choices in one commit: tracks each of `tracks` as [`Context::track`] would (each
    /// building on the ones before), captures `picks` and, with `capture_on_track`, the new
    /// files the tracks add (a folder tracked whole, or an entry already: its new files either way, since they wait
    /// to be captured already), ignores `ignores` from now on, and stops tracking `untracks`: whole
    /// entries, or paths inside one. Reads only; apply the plan with [`Context::apply_capture`].
    pub fn plan_choices(
        &self,
        tracks: &[Track],
        picks: &[Pick],
        ignores: &[HomePath],
        untracks: &[HomePath],
    ) -> Result<ChoicesPlan> {
        // A pick (`<profile>/<path in home>`) inside a path ignored in the same save.
        for pick in picks {
            let relative = pick.repo_path.split_once('/').map_or("", |(_, rest)| rest);
            let path = HomePath::try_from(format!("~/{relative}")).ok();
            if let Some(path) = path
                && ignores
                    .iter()
                    .chain(untracks)
                    .any(|ignore| *ignore == path || ignore.contains(&path))
            {
                return Err(Error::PickedAndIgnored(path.to_string()));
            }
        }
        let After {
            ctx: after,
            text,
            subjects,
            warnings,
            mut untracked,
            mut ignored,
        } = self.after(tracks, ignores, untracks, true)?;
        let status = after.status()?;
        // An ignore removes the snapshots it leaves out; an exception keeps its own.
        let still_tracked: Vec<&str> = status.files.iter().map(|f| f.repo_path.as_str()).collect();
        for ignore in ignored.iter_mut().chain(&mut untracked) {
            ignore
                .removed
                .retain(|repo_path| !still_tracked.contains(&repo_path.as_str()));
        }
        let mut all = picks.to_vec();
        // Files waiting in Capture before the save.
        let waiting: Vec<String> = if tracks.iter().any(|t| t.whole || self.is_entry(&t.path)) {
            let new = self.status()?.files.into_iter();
            new.filter(|file| file.state == State::Untracked)
                .map(|file| file.repo_path)
                .collect()
        } else {
            Vec::new()
        };
        if self.config.capture_on_track || !waiting.is_empty() {
            let added = status
                .files
                .iter()
                .filter(|file| file.state == State::Untracked)
                .filter(|file| self.config.capture_on_track || waiting.contains(&file.repo_path))
                .filter(|file| {
                    tracks
                        .iter()
                        .any(|track| track.path == file.path || track.path.contains(&file.path))
                })
                .filter(|file| !picks.iter().any(|pick| pick.repo_path == file.repo_path))
                .map(|file| Pick {
                    repo_path: file.repo_path.clone(),
                    action: Action::Track,
                });
            all.extend(added.collect::<Vec<_>>());
        }
        let base = StartFrom {
            text,
            subjects: &subjects,
            untracks: untracked,
            ignored,
            keep_links: tracks.iter().any(|track| track.keep_links),
        };
        let plan = after.plan_capture_on(&status, &all, &[], base)?;
        let view = CaptureView::new(&after, &plan, &status)?;
        Ok(ChoicesPlan {
            plan,
            view,
            warnings,
        })
    }

    /// The manifest once `tracks`, `ignores` and `untracks` are saved together, worked out but
    /// not written; see [`Context::plan_choices`]. `warn` looks through the files tracked for
    /// what's worth knowing first, which reads them.
    pub(crate) fn after(
        &self,
        tracks: &[Track],
        ignores: &[HomePath],
        untracks: &[HomePath],
        warn: bool,
    ) -> Result<After> {
        let mut text = self.manifest_text()?;
        let mut after = self.with_manifest(self.manifest.clone());
        let mut subjects = Vec::new();
        let mut warnings = Vec::new();
        let mut untracked = Vec::new();
        // An entry goes whole; a path inside one stays out of it from now on.
        let (entries, stops): (Vec<&HomePath>, Vec<&HomePath>) = untracks
            .iter()
            .partition(|path| self.entry_containing(path).is_none());
        for path in entries {
            let change = after.untrack_change(&text, path)?;
            subjects.push(format!(
                "Stop tracking {} in {}",
                change.entry.target, change.entry.profile
            ));
            text = change.text;
            after.manifest = change.manifest;
            untracked.push(IgnoreItem {
                path: path.clone(),
                removed: change.removed,
            });
        }
        // A track under a path ignored (or no longer tracked) in the same save is an exception
        // to that: it goes after it. Every other track goes first, so ignores inside a folder
        // tracked in the same save land in its new entry.
        let under_ignore = |target: &HomePath| {
            let mut left_out = ignores.iter().chain(stops.iter().copied());
            left_out.any(|ignore| ignore.contains(target))
        };
        let (exceptions, plain): (Vec<_>, Vec<_>) =
            tracks.iter().partition(|track| under_ignore(&track.path));
        for track in plain {
            // An entry already: its lists stay, and its new files are captured.
            if !track.whole && self.is_entry(&track.path) {
                subjects.push(track.subject(&track.profile));
                continue;
            }
            let covered = tracks.iter().any(|t| t.path.contains(&track.path));
            let change = match after.change_for(&text, track, warn) {
                // A folder tracked in the same save takes it already.
                Err(Error::AlreadyTracked(_)) if covered => continue,
                change => change?,
            };
            text = change.text;
            after.manifest = change.manifest;
            subjects.push(change.subject);
            warnings.extend(change.warnings);
        }
        for path in stops {
            let change = after.ignore_change(&after.manifest, &text, path)?;
            if let Some(new) = change.text {
                text = new;
            }
            after.manifest = change.manifest;
            subjects.push(format!("Stop tracking {path} in {}", change.profile));
            untracked.push(IgnoreItem {
                path: path.clone(),
                removed: change.removed,
            });
        }
        let mut ignored = Vec::new();
        for path in ignores {
            let change = after.ignore_change(&after.manifest, &text, path)?;
            if let Some(new) = change.text {
                text = new;
            }
            after.manifest = change.manifest;
            ignored.push(IgnoreItem {
                path: path.clone(),
                removed: change.removed,
            });
        }
        for track in exceptions {
            let change = after.change_for(&text, track, warn)?;
            text = change.text;
            after.manifest = change.manifest;
            subjects.push(change.subject);
            warnings.extend(change.warnings);
        }
        Ok(After {
            ctx: after,
            text,
            subjects,
            warnings,
            untracked,
            ignored,
        })
    }

    /// `path` is an entry of this machine's.
    fn is_entry(&self, path: &HomePath) -> bool {
        let mut entries = self.manifest.entries.iter();
        entries.any(|entry| entry.target == *path && self.config.profiles.contains(&entry.profile))
    }

    /// The profile a track of `path` goes to when none is named: its own entry's or its tracked
    /// folder's, else this machine's first.
    pub fn profile_for(&self, path: &HomePath) -> ProfileName {
        self.manifest
            .entries
            .iter()
            .filter(|entry| self.config.profiles.contains(&entry.profile))
            .find(|entry| entry.target == *path || entry.target.contains(path))
            .map_or_else(|| self.config.profiles[0].clone(), |e| e.profile.clone())
    }

    /// This machine's context with `manifest` in place of the repo's, for planning against a
    /// manifest not written yet.
    pub(crate) fn with_manifest(&self, manifest: Manifest) -> Context {
        Context {
            env: self.env.clone(),
            config: self.config.clone(),
            manifest,
            repo: self.repo.clone(),
            state: self.state.clone(),
        }
    }

    /// `dotlens.toml` as tracking commits it: the change, and the captured files' `[modes]`
    /// lines on top.
    fn track_text(&self, change: &ManifestChange, items: &[CaptureItem]) -> Result<String> {
        let modes: Vec<(&str, Option<Mode>)> = items
            .iter()
            .filter_map(|item| Some((item.repo_path.as_str(), item.mode_edit?)))
            .collect();
        if modes.is_empty() {
            return Ok(change.text.clone());
        }
        with_modes(&Manifest::path(&self.repo), &change.text, &modes)
    }

    /// A capture of the new files at or under `path`, as status reads them once `manifest` is
    /// in place.
    fn capture_after(
        &self,
        manifest: &Manifest,
        track: &Track,
    ) -> Result<(CapturePlan, CaptureView)> {
        let path = &track.path;
        let after = self.with_manifest(manifest.clone());
        let status = after.status()?;
        let picks: Vec<Pick> = status
            .files
            .iter()
            .filter(|file| file.state == State::Untracked)
            .filter(|file| file.path == *path || path.contains(&file.path))
            .map(|file| Pick {
                repo_path: file.repo_path.clone(),
                action: Action::Track,
            })
            .collect();
        let base = StartFrom {
            text: crate::fs_util::read(&Manifest::path(&self.repo))?,
            subjects: &[],
            untracks: Vec::new(),
            ignored: Vec::new(),
            keep_links: track.keep_links,
        };
        let plan = after.plan_capture_on(&status, &picks, &[], base)?;
        let view = CaptureView::new(&after, &plan, &status)?;
        Ok((plan, view))
    }

    /// Writes the plan's manifest change and its captured files in one commit, then records
    /// their bases. Refuses before writing anything if the repo's HEAD, a captured file, or a
    /// path it writes in the repo changed since the plan.
    pub fn apply_track(&mut self, plan: TrackPlan) -> Result<TrackOutcome> {
        let TrackPlan {
            basis,
            change,
            capture,
            manifest: _,
        } = plan;
        let mut txn = self.begin(Some(basis))?;
        let (items, adopt) = match &capture {
            Some((plan, _)) => (plan.items(), plan.adopt()),
            None => (&[] as &[CaptureItem], &[] as &[_]),
        };
        let mut contents = Vec::new();
        let mut moved = Vec::new();
        for item in items {
            let content = read_live(&item.path.under(&self.env.home))?;
            if content.state() != item.live {
                moved.push(item.repo_path.clone());
            }
            contents.push(content);
        }
        if !moved.is_empty() {
            return Err(Error::ChangedSincePlan(moved));
        }
        let mut paths = vec![MANIFEST_FILE];
        paths.extend(items.iter().map(|item| item.repo_path.as_str()));
        self.check_repo_ready(&paths)?;

        let text = self.track_text(&change, items)?;
        let mut changes = vec![(MANIFEST_FILE, Change::Manifest(&text))];
        changes.extend(
            items
                .iter()
                .zip(&contents)
                .map(|(item, content)| (item.repo_path.as_str(), Change::Snapshot(content))),
        );
        let machine = &*self.config.machine;
        let message = if items.is_empty() {
            format!("{}\n\nMachine: {machine}\n", change.subject)
        } else {
            format!(
                "{} and capture {}\n\n{}\nMachine: {machine}\n",
                change.subject,
                file_count(items.len()),
                file_lines(items)
            )
        };
        let commit = self.commit_changes(&txn, &changes, &message, &|_| Ok(()))?;

        let at = self.env.clock.now();
        for item in items {
            txn.state
                .record(&item.repo_path, item.live.clone(), &commit, Op::Capture, at);
        }
        self.finish_recording(txn, adopt)?;
        Ok(TrackOutcome {
            entry: change.entry,
            commit,
            warnings: change.warnings,
            added: change.added,
            available: change.available,
            captured: items.iter().map(|item| item.repo_path.clone()).collect(),
        })
    }

    /// Refuses the data repo, a folder that holds it, and what's in it: each capture would add a
    /// copy of the repo to the repo. A link to it is only a link.
    pub(crate) fn refuse_data_repo(&self, target: &HomePath) -> Result<()> {
        let live = target.under(&self.env.home);
        let (Ok(at), Ok(repo)) = (live.canonicalize(), self.repo.canonicalize()) else {
            return Ok(());
        };
        if !live.is_symlink() && (repo.starts_with(&at) || at.starts_with(&repo)) {
            return Err(Error::HoldsDataRepo {
                path: target.clone(),
                repo: self.repo.clone(),
            });
        }
        Ok(())
    }

    /// Refuses a link into another git repo: as a link, it leads nowhere on another machine.
    fn refuse_repo_link(&self, target: &HomePath) -> Result<()> {
        match self.repo_link(&target.under(&self.env.home)) {
            Some((_, repo)) => Err(Error::RepoLink {
                path: target.clone(),
                repo,
            }),
            None => Ok(()),
        }
    }

    /// The paths a track plan's entry takes, new and captured before.
    pub(crate) fn paths_taken(&self, plan: &TrackPlan) -> Result<Vec<HomePath>> {
        let status = self.with_manifest(plan.change.manifest.clone()).status()?;
        let here = status.files.into_iter().filter(|file| file.live.is_some());
        Ok(here.map(|file| file.path).collect())
    }

    /// The manifest change tracking `target` makes; see [`Context::track`].
    /// `text` is the manifest's text as `self.manifest` stands; the change edits it. Without
    /// `warn` it carries no warnings, and doesn't read files to look for them.
    fn change_for(&self, text: &str, track: &Track, warn: bool) -> Result<ManifestChange> {
        let Track {
            path: target,
            profile,
            whole,
            keep_links,
        } = track;
        self.manifest.check_has(profile)?;
        self.refuse_data_repo(target)?;
        if !keep_links {
            self.refuse_repo_link(target)?;
        }
        if *whole && let Some(change) = self.widen(text, track, warn)? {
            return Ok(change);
        }
        if let Some(entry) = self.entry_containing(target).cloned() {
            if &entry.profile != profile {
                return Err(Error::InvalidMachineConfig {
                    path: crate::machine::MachineConfig::path(&self.env),
                    problems: vec![crate::Problem::TargetInside {
                        outer_profile: entry.profile.clone(),
                        outer: entry.target.clone(),
                        inner_profile: profile.clone(),
                        inner: target.clone(),
                    }],
                });
            }
            return self.opt_in(text, entry, track, warn);
        }
        if !self.config.profiles.contains(profile) {
            return Err(Error::ProfileNotChosen(profile.clone()));
        }
        let live = target.under(&self.env.home);
        let metadata = match fs::symlink_metadata(&live) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(Error::TargetMissing(target.clone()));
            }
            Err(source) => return Err(Error::Read { path: live, source }),
        };
        let is_dir = metadata.is_dir();
        if let Some(folder) = self.allowlist_folder(target) {
            // A path in a linked folder is only there through the link.
            self.refuse_repo_link(&folder)?;
            return self.folder_change(text, &folder, target, is_dir, profile, warn);
        }
        let recipe = recipe_for(target).filter(|_| is_dir);
        // All of it: the recipe's list doesn't apply, what it ignores still does.
        let listed = recipe.filter(|_| !*whole);
        let entry = Entry {
            profile: profile.clone(),
            target: target.clone(),
            target_linux: recipe
                .and_then(|r| r.target_linux.as_ref())
                .and_then(|linux| HomePath::try_from(format!("~/{linux}")).ok()),
            recipe: listed.map(|r| RecipePin {
                name: r.name.clone(),
                version: r.version,
            }),
            include: listed.map(|r| r.include.clone()).unwrap_or_default(),
            added: Vec::new(),
            ignore: recipe.map(|r| r.ignore.clone()).unwrap_or_default(),
        };

        let rules = Rules::for_entry(&entry, &self.env.home, is_dir)?;
        if rules.excludes(&live, is_dir) {
            return Err(Error::TargetDenied(target.clone()));
        }
        let mut manifest = self.manifest.clone();
        manifest.entries.push(entry.clone());
        let problems = manifest.problems();
        if !problems.is_empty() {
            return Err(Error::InvalidManifest {
                path: Manifest::path(&self.repo),
                problems,
            });
        }
        self.config.check_profiles(&manifest, &self.env)?;

        let warnings = if warn {
            self.track_warnings(&entry, &rules)?
        } else {
            Vec::new()
        };
        let text = edited_text(&Manifest::path(&self.repo), text, |doc| {
            push_entry(doc, &entry, is_dir)
        })?;
        let available = self.available(&entry);
        Ok(ManifestChange {
            entry,
            manifest,
            text,
            subject: track.subject(profile),
            warnings,
            added: None,
            available,
        })
    }

    /// Takes all of a folder that's an entry already: its picks or its recipe's list go, and
    /// the recipe with them; what its `ignore` list leaves out stays out. `None` when `track`
    /// isn't such a folder. The text is unchanged when the lists take all of it already.
    fn widen(&self, text: &str, track: &Track, warn: bool) -> Result<Option<ManifestChange>> {
        let home = &self.env.home;
        let is_entry =
            |entry: &&Entry| entry.target == track.path && entry.profile == track.profile;
        let Some(entry) = self.manifest.entries.iter().find(is_entry) else {
            return Ok(None);
        };
        if !track.path.under(home).is_dir() {
            return Ok(None);
        }
        let updated = Entry {
            recipe: None,
            include: Vec::new(),
            added: Vec::new(),
            ..entry.clone()
        };
        let warnings = if warn {
            let rules = Rules::for_entry(&updated, home, true)?;
            self.new_warnings(self.track_warnings(&updated, &rules)?, &updated)
        } else {
            Vec::new()
        };
        let text = if updated == *entry {
            text.to_string()
        } else {
            edited_text(&Manifest::path(&self.repo), text, |doc| {
                let table = entry_table(doc, &entry.profile, &entry.target)?;
                table.remove("recipe");
                set_list(table, "include", &updated.include);
                set_list(table, "added", &updated.added);
                set_list(table, "ignore", &updated.ignore);
                show_lists(table);
                Ok(())
            })?
        };
        let mut manifest = self.manifest.clone();
        for slot in &mut manifest.entries {
            if slot.profile == entry.profile && slot.target == entry.target {
                *slot = updated.clone();
            }
        }
        Ok(Some(ManifestChange {
            subject: track.subject(&entry.profile),
            entry: updated,
            manifest,
            text,
            warnings,
            added: None,
            available: Vec::new(),
        }))
    }

    /// `warnings` without what `entry` tracks already: it was told then.
    fn new_warnings(&self, warnings: Vec<TrackWarning>, entry: &Entry) -> Vec<TrackWarning> {
        let new = |path: &HomePath| {
            let snapshot = self.repo.join(entry.profile.as_str()).join(path.relative());
            fs::symlink_metadata(snapshot).is_err()
        };
        let mut kept = Vec::new();
        for mut warning in warnings {
            let any = match &mut warning {
                TrackWarning::Scripts { scripts, .. } => {
                    scripts.retain(new);
                    !scripts.is_empty()
                }
                TrackWarning::HiddenNames { files, .. } => {
                    files.retain(|(file, _)| new(file));
                    !files.is_empty()
                }
                TrackWarning::MixedFile { path, .. }
                | TrackWarning::LinkOutsideHome { path, .. } => new(path),
            };
            if any {
                kept.push(warning);
            }
        }
        kept
    }

    /// The folder that becomes an entry when `path`, outside every tracked folder, is tracked:
    /// the first folder below home that isn't a shared config place, holds no entry (of any
    /// profile) and holds no recipe's folder. A recipe's folder is always its own entry. `None`
    /// when there's no such folder above `path`: it gets an entry of its own.
    fn allowlist_folder(&self, path: &HomePath) -> Option<HomePath> {
        let recipe_folders: Vec<&str> = recipes()
            .iter()
            .flat_map(|recipe| std::iter::once(&recipe.target).chain(&recipe.target_linux))
            .map(String::as_str)
            .collect();
        let holds = |folder: &str, inner: &str| inner.starts_with(&format!("{folder}/"));
        let parts: Vec<&str> = path.relative().split('/').collect();
        (1..parts.len())
            .map(|depth| parts[..depth].join("/"))
            .find(|folder| {
                let shared = SHARED_PLACES
                    .iter()
                    .any(|place| place == folder || holds(folder, place));
                let holds_entries = self.manifest.entries.iter().any(|entry| {
                    let target = entry.target.relative();
                    target == folder || holds(folder, target)
                });
                let holds_recipe = recipe_folders.iter().any(|inner| holds(folder, inner));
                !shared && !holds_entries && !holds_recipe
            })
            .and_then(|folder| HomePath::try_from(format!("~/{folder}")).ok())
    }

    /// An entry for `folder` around `path` that takes only `path`: an allowlist, or the folder's
    /// recipe with `path` added when the recipe's list doesn't cover it. Named for `path`.
    fn folder_change(
        &self,
        text: &str,
        folder: &HomePath,
        path: &HomePath,
        is_dir: bool,
        profile: &ProfileName,
        warn: bool,
    ) -> Result<ManifestChange> {
        let home = &self.env.home;
        let live = path.under(home);
        let inside = &path.relative()[folder.relative().len() + 1..];
        let pattern = format!("{}{}", literal(inside), if is_dir { "/" } else { "" });
        let recipe = recipe_for(folder);
        let mut entry = Entry {
            profile: profile.clone(),
            target: folder.clone(),
            target_linux: recipe
                .and_then(|r| r.target_linux.as_ref())
                .and_then(|linux| HomePath::try_from(format!("~/{linux}")).ok()),
            recipe: recipe.map(|r| RecipePin {
                name: r.name.clone(),
                version: r.version,
            }),
            include: recipe
                .map(|r| r.include.clone())
                .unwrap_or_else(|| vec![pattern.clone()]),
            added: Vec::new(),
            ignore: recipe.map(|r| r.ignore.clone()).unwrap_or_default(),
        };
        if Rules::for_entry(&entry, home, true)?.excludes(&live, is_dir) {
            return Err(Error::TargetDenied(path.clone()));
        }
        let mut added = None;
        if !Rules::for_entry(&entry, home, true)?.includes_path(&live, is_dir) {
            entry.added.push(pattern.clone());
            added = Some(pattern);
        }

        let mut manifest = self.manifest.clone();
        manifest.entries.push(entry.clone());
        let problems = manifest.problems();
        if !problems.is_empty() {
            return Err(Error::InvalidManifest {
                path: Manifest::path(&self.repo),
                problems,
            });
        }
        self.config.check_profiles(&manifest, &self.env)?;

        let rules = Rules::for_entry(&entry, home, true)?;
        let warnings = if warn {
            self.track_warnings(&entry, &rules)?
                .into_iter()
                .filter_map(|warning| scoped(warning, path))
                .collect()
        } else {
            Vec::new()
        };
        let text = edited_text(&Manifest::path(&self.repo), text, |doc| {
            push_entry(doc, &entry, true)
        })?;
        let available = self.available(&entry);
        Ok(ManifestChange {
            entry,
            manifest,
            text,
            subject: format!("Track {path} in {profile}"),
            warnings,
            added,
            available,
        })
    }

    /// The entry of this machine's whose folder holds `path`.
    pub fn entry_containing(&self, path: &HomePath) -> Option<&Entry> {
        self.manifest
            .entries
            .iter()
            .filter(|entry| self.config.profiles.contains(&entry.profile))
            .find(|entry| entry.target.contains(path))
    }

    /// Tracks `path` inside `entry`'s folder: takes back an ignore written for exactly it, and
    /// when the entry has an allowlist, adds it to the entry's `added` list. Refuses, changing
    /// nothing, a path that's missing, denied by the built-in lists, already tracked, or still
    /// left out by a broader ignore pattern. All of a folder with some of it tracked isn't
    /// "already tracked"; the text is unchanged when the lists take the rest already.
    fn opt_in(
        &self,
        text: &str,
        entry: Entry,
        track: &Track,
        warn: bool,
    ) -> Result<ManifestChange> {
        let path = &track.path;
        let home = &self.env.home;
        let live = path.under(home);
        let is_dir = match fs::symlink_metadata(&live) {
            Ok(metadata) => metadata.is_dir(),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Err(Error::TargetMissing(path.clone()));
            }
            Err(source) => return Err(Error::Read { path: live, source }),
        };
        let built_in_only = Entry {
            include: Vec::new(),
            added: Vec::new(),
            ignore: Vec::new(),
            ..entry.clone()
        };
        if Rules::for_entry(&built_in_only, home, true)?.excludes(&live, is_dir) {
            return Err(Error::TargetDenied(path.clone()));
        }

        let inside = &path.relative()[entry.target.relative().len() + 1..];
        let pattern = format!("{}{}", literal(inside), if is_dir { "/" } else { "" });
        let rules = Rules::for_entry(&entry, home, true)?;
        let included = rules.includes_path(&live, is_dir) || entry.added.contains(&pattern);
        // Judged by what a scan tracks under the path: a pattern like `skills/**` leaves every
        // file inside out without matching the folder itself.
        if !(track.whole && is_dir) && included && self.tracks_under(&entry, path)? {
            return Err(Error::AlreadyTracked(path.clone()));
        }

        let mut updated = entry.clone();
        let name = literal(inside);
        updated
            .ignore
            .retain(|p| *p != format!("/{name}") && *p != format!("/{name}/"));
        // Inside an ignored folder: an exception after the ignore brings the path back, since
        // the last matching pattern wins.
        if Rules::for_entry(&updated, home, true)?.ignored_by_entry(&live, is_dir) {
            updated.ignore.push(format!("!/{pattern}"));
        }
        // An allowlist takes the path: a recipe's in `added`, beside the recipe's list; a plain
        // allowlist in its own `include`.
        let added = (!entry.include.is_empty() && !included).then(|| pattern.clone());
        if let Some(pattern) = &added {
            if entry.recipe.is_some() {
                updated.added.push(pattern.clone());
            } else {
                updated.include.push(pattern.clone());
            }
        }
        if has_files(&live) && !self.tracks_under(&updated, path)? {
            return Err(Error::StillIgnored {
                path: path.clone(),
                entry: entry.target.clone(),
            });
        }
        let new_rules = Rules::for_entry(&updated, home, true)?;

        let mut warnings: Vec<TrackWarning> = if warn {
            self.track_warnings(&updated, &new_rules)?
                .into_iter()
                .filter_map(|warning| scoped(warning, path))
                .collect()
        } else {
            Vec::new()
        };
        if track.whole {
            warnings = self.new_warnings(warnings, &updated);
        }
        let text = if updated == entry {
            text.to_string()
        } else {
            edited_text(&Manifest::path(&self.repo), text, |doc| {
                let table = entry_table(doc, &entry.profile, &entry.target)?;
                set_list(table, "include", &updated.include);
                set_list(table, "added", &updated.added);
                set_list(table, "ignore", &updated.ignore);
                show_lists(table);
                Ok(())
            })?
        };
        let mut manifest = self.manifest.clone();
        for slot in &mut manifest.entries {
            if slot.profile == entry.profile && slot.target == entry.target {
                *slot = updated.clone();
            }
        }
        let available = self.available(&updated);
        Ok(ManifestChange {
            subject: track.subject(&entry.profile),
            entry: updated,
            manifest,
            text,
            warnings,
            added,
            available,
        })
    }

    /// True when `entry`'s lists track at least one file at or under `path` here.
    fn tracks_under(&self, entry: &Entry, path: &HomePath) -> Result<bool> {
        takes_any(entry, &self.env.home, path)
    }

    /// The entry's recipe folders that exist here, that it doesn't track yet, and that its
    /// ignore list doesn't leave out: ignoring a suggested folder ends the suggestion.
    pub(crate) fn available(&self, entry: &Entry) -> Vec<HomePath> {
        let Some(pin) = &entry.recipe else {
            return Vec::new();
        };
        let Some(recipe) = crate::recipes::recipes()
            .iter()
            .find(|r| r.name == pin.name)
        else {
            return Vec::new();
        };
        recipe
            .optional
            .iter()
            .filter(|folder| !entry.include.contains(folder) && !entry.added.contains(folder))
            .filter_map(|folder| {
                let path = format!("{}/{}", entry.target, folder.trim_end_matches('/'));
                HomePath::try_from(path).ok()
            })
            .filter(|path| path.under(&self.env.home).is_dir())
            .filter(|path| {
                // A pattern that doesn't compile fails every scan already; it hides nothing here.
                Rules::for_entry(entry, &self.env.home, true).map_or(true, |rules| {
                    !rules.ignored_by_entry(&path.under(&self.env.home), true)
                })
            })
            .collect()
    }

    /// Leaves `path` out of the tracked folder it's in, from now on, and commits that, with
    /// any snapshots under it removed from the data repo in the same commit: ignoring means not
    /// sharing. A path the user opted in to or picked is taken out of the entry's list instead.
    pub fn ignore(&mut self, path: &HomePath) -> Result<IgnoreOutcome> {
        let mut txn = self.begin(None)?;
        let text = self.manifest_text()?;
        let IgnoreChange {
            text,
            removed,
            subject,
            profile,
            ..
        } = self.ignore_change(&self.manifest, &text, path)?;
        if text.is_none() && removed.is_empty() {
            return Ok(IgnoreOutcome {
                commit: self.head()?,
                removed: Vec::new(),
            });
        }

        let absent = Content::Absent;
        let mut changes: Vec<(&str, Change)> = removed
            .iter()
            .map(|repo_path| (repo_path.as_str(), Change::Snapshot(&absent)))
            .collect();
        if let Some(text) = &text {
            changes.push((MANIFEST_FILE, Change::Manifest(text)));
        }
        let paths: Vec<&str> = changes.iter().map(|(path, _)| *path).collect();
        self.check_repo_ready(&paths)?;
        let message = format!("{subject}\n\nMachine: {}\n", &*self.config.machine);
        let commit = self.commit_changes(&txn, &changes, &message, &|_| Ok(()))?;
        for repo_path in &removed {
            txn.state.entries.remove(repo_path);
        }
        self.finish(txn)?;

        let profile_prefix = format!("{profile}/");
        let removed = removed
            .iter()
            .map(|repo_path| {
                let relative = repo_path.strip_prefix(&profile_prefix).unwrap_or(repo_path);
                HomePath::try_from(format!("~/{relative}"))
            })
            .collect::<std::result::Result<_, _>>()
            .expect("snapshot paths are home paths under their profile");
        Ok(IgnoreOutcome { commit, removed })
    }

    /// What ignoring `path` changes, starting from `manifest` (whose text is `text`): the
    /// entry's lists, and the snapshots committed at or under the path, which are removed. A
    /// path the user opted in to or picked leaves the entry's `added` or `include` list instead,
    /// and the last pick takes the entry with it.
    pub(crate) fn ignore_change(
        &self,
        manifest: &Manifest,
        text: &str,
        path: &HomePath,
    ) -> Result<IgnoreChange> {
        let entry = manifest
            .entries
            .iter()
            .filter(|entry| self.config.profiles.contains(&entry.profile))
            .find(|entry| entry.target.contains(path))
            .ok_or_else(|| Error::NotInTrackedFolder(path.clone()))?
            .clone();
        let inside = &path.relative()[entry.target.relative().len() + 1..];
        let is_dir = fs::symlink_metadata(path.under(&self.env.home)).is_ok_and(|m| m.is_dir());
        let opted_in = format!("{}{}", literal(inside), if is_dir { "/" } else { "" });
        let snapshot = format!("{}/{}", entry.profile, path.relative());
        let removed = self.committed_under(&snapshot)?;
        let manifest_path = Manifest::path(&self.repo);

        // Files picked one by one stand in `include`; a recipe's list there is the recipe's.
        // A folder takes the ones in it along.
        let at_or_in = |pattern: &str| {
            pattern == opted_in || (is_dir && pattern.starts_with(opted_in.as_str()))
        };
        let picked =
            |pattern: &String| entry.recipe.is_none() && at_or_in(pattern.trim_start_matches('/'));
        let mut updated = entry.clone();
        updated.include.retain(|p| !picked(p));
        updated.added.retain(|p| !at_or_in(p));
        let dropped = updated != entry;
        if dropped && updated.include.is_empty() && !entry.include.is_empty() {
            // An entry with no picks would take the whole folder: the last one takes it along.
            let without = self
                .with_manifest(manifest.clone())
                .untrack_change(text, &entry.target)?;
            return Ok(IgnoreChange {
                manifest: without.manifest,
                text: Some(without.text),
                removed,
                subject: format!("Stop tracking {path}"),
                profile: entry.profile,
            });
        }
        let live = path.under(&self.env.home);
        // An exception for this path, or for one in it, is taken back first; that may be enough.
        updated
            .ignore
            .retain(|p| !p.strip_prefix("!/").is_some_and(at_or_in));
        let rules = Rules::for_entry(&updated, &self.env.home, true)?;
        let pattern = format!("/{opted_in}");
        // A pick dropped is out already, unless another one covers it.
        if !rules.ignored_by_entry(&live, is_dir)
            && (!dropped || rules.includes_path(&live, is_dir))
            && !updated.ignore.contains(&pattern)
        {
            updated.ignore.push(pattern);
        }
        let text = if updated == entry {
            None
        } else {
            Some(edited_text(&manifest_path, text, |doc| {
                let table = entry_table(doc, &entry.profile, &entry.target)?;
                set_list(table, "include", &updated.include);
                set_list(table, "added", &updated.added);
                set_list(table, "ignore", &updated.ignore);
                show_lists(table);
                Ok(())
            })?)
        };
        let subject = if dropped {
            format!("Stop tracking {path}")
        } else {
            format!("Ignore {path}")
        };
        let mut manifest = manifest.clone();
        for slot in &mut manifest.entries {
            if slot.profile == entry.profile && slot.target == entry.target {
                *slot = updated.clone();
            }
        }
        Ok(IgnoreChange {
            manifest,
            text,
            removed,
            subject,
            profile: entry.profile,
        })
    }

    /// What untracking `path`, one of this machine's entries, will do: the entry leaves
    /// `dotlens.toml` and its snapshots leave the data repo, in one commit; the files here stay,
    /// and other machines stop syncing it rather than deleting anything. Reads only. A path
    /// inside an entry is refused (that's [`Context::ignore`]).
    pub fn plan_untrack(&self, path: &HomePath) -> Result<UntrackPlan> {
        let text = self.manifest_text()?;
        let basis = self.basis()?;
        let UntrackChange {
            entry,
            text,
            removed,
            removed_paths,
            ..
        } = self.untrack_change(&text, path)?;
        let manifest = manifest_diff(&self.repo, &text)?;
        Ok(UntrackPlan {
            basis,
            entry,
            text,
            removed,
            removed_paths,
            manifest,
        })
    }

    /// What untracking `path` changes, starting from `text` (the manifest as `self.manifest`
    /// stands): the entry and its files' `[modes]` lines out, its snapshots to remove.
    fn untrack_change(&self, text: &str, path: &HomePath) -> Result<UntrackChange> {
        let entry = self
            .manifest
            .entries
            .iter()
            .filter(|entry| self.config.profiles.contains(&entry.profile))
            .find(|entry| entry.target == *path)
            .cloned();
        let Some(entry) = entry else {
            return Err(match self.entry_containing(path) {
                Some(outer) => Error::InsideEntry {
                    path: path.clone(),
                    entry: outer.target.clone(),
                },
                None => Error::NotAnEntry(path.clone()),
            });
        };
        let removed = self.committed_under(&format!("{}/{}", entry.profile, path.relative()))?;
        let without = edited_text(&Manifest::path(&self.repo), text, |doc| {
            remove_entry(doc, &entry.profile, &entry.target)
        })?;
        let modes: Vec<(&str, Option<Mode>)> = removed
            .iter()
            .filter(|repo_path| self.manifest.modes.contains_key(*repo_path))
            .map(|repo_path| (repo_path.as_str(), None))
            .collect();
        let text = if modes.is_empty() {
            without
        } else {
            with_modes(&Manifest::path(&self.repo), &without, &modes)?
        };
        let profile_prefix = format!("{}/", entry.profile);
        let removed_paths = removed
            .iter()
            .map(|repo_path| {
                let relative = repo_path.strip_prefix(&profile_prefix).unwrap_or(repo_path);
                HomePath::try_from(format!("~/{relative}"))
            })
            .collect::<std::result::Result<_, _>>()
            .expect("snapshot paths are home paths under their profile");
        let mut manifest = self.manifest.clone();
        manifest
            .entries
            .retain(|e| !(e.profile == entry.profile && e.target == entry.target));
        for repo_path in &removed {
            manifest.modes.remove(repo_path);
        }
        Ok(UntrackChange {
            entry,
            manifest,
            text,
            removed,
            removed_paths,
        })
    }

    /// Commits the plan: the manifest without the entry, the snapshots removed, their sync
    /// records dropped. Refuses, writing nothing, if HEAD moved since the plan.
    pub fn apply_untrack(&mut self, plan: UntrackPlan) -> Result<String> {
        let mut txn = self.begin(Some(plan.basis.clone()))?;
        let absent = Content::Absent;
        let mut changes = vec![(MANIFEST_FILE, Change::Manifest(&plan.text))];
        changes.extend(
            plan.removed
                .iter()
                .map(|repo_path| (repo_path.as_str(), Change::Snapshot(&absent))),
        );
        let paths: Vec<&str> = changes.iter().map(|(path, _)| *path).collect();
        self.check_repo_ready(&paths)?;
        let lines: String = plan
            .removed
            .iter()
            .map(|repo_path| format!("- {repo_path} (removed)\n"))
            .collect();
        let body = if lines.is_empty() {
            String::new()
        } else {
            format!("{lines}\n")
        };
        let message = format!(
            "Stop tracking {} in {}\n\n{body}Machine: {}\n",
            plan.entry.target, plan.entry.profile, &*self.config.machine
        );
        let commit = self.commit_changes(&txn, &changes, &message, &|_| Ok(()))?;
        for repo_path in &plan.removed {
            txn.state.entries.remove(repo_path);
        }
        self.finish(txn)?;
        Ok(commit)
    }

    /// Files and links committed at `repo_path` or under it in the data repo.
    pub(crate) fn committed_under(&self, repo_path: &str) -> Result<Vec<String>> {
        self.committed_in(&[repo_path])
    }

    /// [`Context::committed_under`] for several paths, in one git call.
    pub(crate) fn committed_in(&self, repo_paths: &[&str]) -> Result<Vec<String>> {
        let mut args = vec!["ls-tree", "-r", "-z", "--name-only", "HEAD", "--"];
        args.extend(repo_paths);
        let listed = git::run(&self.env, &self.repo, &args)?;
        Ok(listed
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// Entries whose pinned recipe has a newer built-in version.
    pub fn recipe_offers(&self) -> Vec<RecipeOffer> {
        self.recipe_offers_from(crate::recipes::recipes())
    }

    pub(crate) fn recipe_offers_from(&self, recipes: &[Recipe]) -> Vec<RecipeOffer> {
        let mut offers = Vec::new();
        let entries = self
            .manifest
            .entries
            .iter()
            .filter(|entry| self.config.profiles.contains(&entry.profile));
        for entry in entries {
            let Some(pin) = &entry.recipe else { continue };
            let Some(recipe) = recipes.iter().find(|r| r.name == pin.name) else {
                continue;
            };
            if recipe.version <= pin.version {
                continue;
            }
            let include = recipe.include.clone();
            // Patterns `ignore` and `track` wrote start with `/` or `!/`; they're the user's, and
            // stay.
            let (own, from_recipe): (Vec<String>, Vec<String>) = entry
                .ignore
                .iter()
                .cloned()
                .partition(|p| p.starts_with('/') || p.starts_with("!/"));
            let ignore: Vec<String> = recipe.ignore.iter().cloned().chain(own).collect();
            offers.push(RecipeOffer {
                profile: entry.profile.clone(),
                target: entry.target.clone(),
                recipe: recipe.name.clone(),
                from: pin.version,
                to: recipe.version,
                add_include: missing_from(&include, &entry.include),
                remove_include: missing_from(&entry.include, &include),
                add_ignore: missing_from(&recipe.ignore, &from_recipe),
                remove_ignore: missing_from(&from_recipe, &recipe.ignore),
                include,
                ignore,
            });
        }
        offers
    }

    /// Writes the offer's lists and version into its entry and commits that.
    pub fn accept_recipe_offer(&mut self, offer: &RecipeOffer) -> Result<String> {
        self.manifest_text()?;
        let text = edited(&self.repo, |doc| {
            let table = entry_table(doc, &offer.profile, &offer.target)?;
            set_list(table, "include", &offer.include);
            set_list(table, "ignore", &offer.ignore);
            let mut recipe = toml_edit::InlineTable::new();
            recipe.insert("name", offer.recipe.as_str().into());
            recipe.insert("version", i64::from(offer.to).into());
            table["recipe"] = toml_edit::value(recipe);
            show_lists(table);
            Ok(())
        })?;
        let subject = format!(
            "Update the {} recipe to version {} for {}",
            offer.recipe, offer.to, offer.target
        );
        self.commit_manifest(&text, &subject)
    }

    /// Mixed config-and-secret files the entry would track, and links in it that point
    /// outside home.
    fn track_warnings(&self, entry: &Entry, rules: &Rules) -> Result<Vec<TrackWarning>> {
        let home = &self.env.home;
        let mut warnings = Vec::new();
        for mixed in mixed_files() {
            let folder = mixed.path.ends_with('/');
            let Ok(path) = HomePath::try_from(format!("~/{}", mixed.path.trim_end_matches('/')))
            else {
                continue;
            };
            let live = path.under(home);
            let tracked = path == entry.target
                || (folder && path.contains(&entry.target))
                || (entry.target.contains(&path)
                    && live.exists()
                    && !rules.excludes(&live, folder)
                    && (folder || rules.includes(&live)));
            if tracked {
                warnings.push(TrackWarning::MixedFile {
                    path,
                    holds: &mixed.holds,
                    safe_setup: &mixed.safe_setup,
                });
            }
        }
        let items = scan(entry, home)?.items;
        let scripts: Vec<HomePath> = items
            .iter()
            .filter(|item| matches!(item.kind, ItemKind::File { .. }))
            .filter(|item| is_script(&item.path.under(home)))
            .map(|item| item.path.clone())
            .collect();
        if !scripts.is_empty() {
            warnings.push(TrackWarning::Scripts {
                path: entry.target.clone(),
                scripts,
            });
        }
        let hidden = HiddenNames::new(home)?;
        let files: Vec<(HomePath, &'static str)> = items
            .iter()
            .filter(|item| matches!(item.kind, ItemKind::File { .. }))
            .filter_map(|item| Some((item.path.clone(), hidden.why_file(&item.path.under(home))?)))
            .collect();
        if !files.is_empty() {
            warnings.push(TrackWarning::HiddenNames {
                path: entry.target.clone(),
                files,
            });
        }
        for item in items {
            let ItemKind::Symlink { target, .. } = &item.kind else {
                continue;
            };
            let link = item.path.under(home);
            let resolved = link.parent().unwrap_or(home).join(target);
            if !lexically_normal(&resolved).starts_with(home) {
                warnings.push(TrackWarning::LinkOutsideHome {
                    path: item.path,
                    target: target.clone(),
                });
            }
        }
        Ok(warnings)
    }

    /// Commits a manifest change with a `Machine:` trailer, under the state lock. Refuses when
    /// `dotlens.toml` changed since `self.manifest`, which `text` started from: another run's
    /// change would be taken out again.
    pub(crate) fn commit_manifest(&mut self, text: &str, subject: &str) -> Result<String> {
        let txn = self.begin(None)?;
        self.check_repo_ready(&[MANIFEST_FILE])?;
        self.manifest_text()?;
        let message = format!("{subject}\n\nMachine: {}\n", &*self.config.machine);
        let changes = [(MANIFEST_FILE, Change::Manifest(text))];
        let commit = self.commit_changes(&txn, &changes, &message, &|_| Ok(()))?;
        self.finish(txn)?;
        Ok(commit)
    }
}

/// `warning` as it concerns tracking `path` inside a folder: scripts narrowed to those at or
/// under it, other warnings kept when they're about it, inside it or around it.
fn scoped(warning: TrackWarning, path: &HomePath) -> Option<TrackWarning> {
    let near = |at: &HomePath| at == path || path.contains(at) || at.contains(path);
    match warning {
        TrackWarning::Scripts { scripts, .. } => {
            let scripts: Vec<HomePath> = scripts
                .into_iter()
                .filter(|script| script == path || path.contains(script))
                .collect();
            (!scripts.is_empty()).then(|| TrackWarning::Scripts {
                path: path.clone(),
                scripts,
            })
        }
        TrackWarning::HiddenNames { files, .. } => {
            let files: Vec<(HomePath, &'static str)> = files
                .into_iter()
                .filter(|(file, _)| file == path || path.contains(file))
                .collect();
            (!files.is_empty()).then(|| TrackWarning::HiddenNames {
                path: path.clone(),
                files,
            })
        }
        TrackWarning::MixedFile { path: ref at, .. }
        | TrackWarning::LinkOutsideHome { path: ref at, .. }
            if !near(at) =>
        {
            None
        }
        other => Some(other),
    }
}

/// True for a file or link, or a folder holding at least one.
pub(crate) fn has_files(path: &Path) -> bool {
    walkdir::WalkDir::new(path)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .any(|entry| !entry.file_type().is_dir())
}

/// Items of `list` not in `other`, in `list`'s order.
fn missing_from(list: &[String], other: &[String]) -> Vec<String> {
    list.iter()
        .filter(|item| !other.contains(item))
        .cloned()
        .collect()
}

/// `path` with `.` and `..` resolved without touching the file system.
fn lexically_normal(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                normal.pop();
            }
            Component::CurDir => {}
            other => normal.push(other),
        }
    }
    normal
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::compare::State;
    use crate::context::tests::{Fixture, write};
    use crate::git::tests::git;

    const MANIFEST: &str = r#"version = 1

# Two machines' worth of profiles.
[profiles.base]
[profiles.work]

[[entry]]
profile = "base"
target = "~/.config/app"
"#;

    fn setup() -> Fixture {
        Fixture::new(MANIFEST, &["base"])
    }

    fn home(path: &str) -> HomePath {
        HomePath::try_from(path.to_string()).unwrap()
    }

    fn profile(name: &str) -> ProfileName {
        ProfileName::try_from(name.to_string()).unwrap()
    }

    fn ctx(f: &Fixture) -> Context {
        Context::load(f.env.clone()).unwrap()
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(ToString::to_string).collect()
    }

    fn manifest_text(f: &Fixture) -> String {
        fs::read_to_string(f.repo.join("dotlens.toml")).unwrap()
    }

    #[test]
    fn tracking_a_recipe_folder_pins_the_recipe_and_commits() {
        let f = setup();
        f.live(".pi/agent/settings.json", "{}")
            .live(".pi/agent/sessions/one.jsonl", "chat")
            .live(".pi/agent/unknown.txt", "x");

        let outcome = ctx(&f)
            .track(&home("~/.pi/agent"), &profile("base"))
            .unwrap();

        let pi = crate::recipes::recipe_for(&home("~/.pi/agent")).unwrap();
        assert_eq!(
            outcome.entry.recipe,
            Some(RecipePin {
                name: "pi".into(),
                version: pi.version
            })
        );
        assert_eq!(outcome.entry.include, pi.include);
        assert_eq!(outcome.entry.ignore, pi.ignore);
        let manifest = Manifest::load(&f.repo).unwrap();
        assert_eq!(manifest.entries.last(), Some(&outcome.entry));
        assert!(manifest_text(&f).contains("# Two machines' worth of profiles."));
        assert_eq!(outcome.commit, git(&f.repo, &["rev-parse", "HEAD"]).trim());
        let message = git(&f.repo, &["log", "-1", "--format=%B"]);
        assert!(
            message.starts_with("Track ~/.pi/agent in base"),
            "{message}"
        );
        assert!(message.contains("Machine: test-mac"), "{message}");
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
        let status = f.status();
        assert_eq!(status[".pi/agent/settings.json"], State::Untracked);
        assert!(
            !status.contains_key(".pi/agent/unknown.txt"),
            "not in the recipe"
        );
        assert!(!status.contains_key(".pi/agent/sessions/one.jsonl"));
    }

    #[test]
    fn a_plain_folder_or_file_is_tracked_without_a_recipe() {
        let f = setup();
        f.live(".config/herdr/config.toml", "x")
            .live(".zprofile", "x");

        let folder = ctx(&f)
            .track(&home("~/.config/herdr"), &profile("base"))
            .unwrap();
        let file = ctx(&f)
            .track(&home("~/.zprofile"), &profile("base"))
            .unwrap();

        assert_eq!(folder.entry.recipe, None);
        assert!(folder.entry.include.is_empty() && file.entry.ignore.is_empty());
        assert_eq!(Manifest::load(&f.repo).unwrap().entries.len(), 3);
    }

    #[test]
    fn track_refuses_without_changing_anything() {
        let f = setup();
        f.live(".ssh/id_ed25519", "key")
            .live(".config/app/sub/x", "x")
            .live(".gitconfig", "x");
        let before = manifest_text(&f);
        let head = git(&f.repo, &["rev-parse", "HEAD"]);

        type Expect = fn(&Error) -> bool;
        let cases: Vec<(&str, &str, Expect)> = vec![
            ("~/.ssh/id_ed25519", "base", |e| {
                matches!(e, Error::TargetDenied(_))
            }),
            ("~/.nothing-here", "base", |e| {
                matches!(e, Error::TargetMissing(_))
            }),
            ("~/.gitconfig", "work", |e| {
                matches!(e, Error::ProfileNotChosen(_))
            }),
            ("~/.gitconfig", "nosuch", |e| {
                matches!(e, Error::NoSuchProfile { .. })
            }),
            // Inside a tracked folder is an opt-in, and everything in a plain folder is
            // tracked already.
            ("~/.config/app/sub", "base", |e| {
                matches!(e, Error::AlreadyTracked(_))
            }),
            ("~/.config/app", "base", |e| {
                matches!(e, Error::InvalidManifest { .. })
            }),
        ];
        for (target, profile_name, expected) in cases {
            let err = ctx(&f)
                .track(&home(target), &profile(profile_name))
                .unwrap_err();
            assert!(expected(&err), "{target}: {err:?}");
        }

        assert_eq!(manifest_text(&f), before);
        assert_eq!(git(&f.repo, &["rev-parse", "HEAD"]), head);
    }

    #[test]
    fn track_refuses_an_overlap_with_another_chosen_profile() {
        let f = Fixture::new(MANIFEST, &["base", "work"]);
        f.live(".config/app/sub/x", "x");

        let err = ctx(&f)
            .track(&home("~/.config/app/sub"), &profile("work"))
            .unwrap_err();

        assert!(matches!(err, Error::InvalidMachineConfig { .. }), "{err:?}");
    }

    #[test]
    fn known_mixed_files_warn_at_track_time() {
        let f = setup();
        f.live(".npmrc", "registry=x")
            .live(".pi/agent/models.json", "{}")
            .live(".pi/agent/settings.json", "{}");

        let npmrc = ctx(&f).track(&home("~/.npmrc"), &profile("base")).unwrap();
        let pi = ctx(&f)
            .track(&home("~/.pi/agent"), &profile("base"))
            .unwrap();

        assert!(matches!(
            &npmrc.warnings[..],
            [TrackWarning::MixedFile { path, .. }] if path.relative() == ".npmrc"
        ));
        assert!(matches!(
            &pi.warnings[..],
            [TrackWarning::MixedFile { path, .. }] if path.relative() == ".pi/agent/models.json"
        ));
    }

    #[test]
    fn links_pointing_outside_home_warn() {
        let f = setup();
        fs::create_dir_all(f.env.home.join(".config/links")).unwrap();
        symlink("/etc/hosts", f.env.home.join(".config/links/abs")).unwrap();
        symlink("../../../outside", f.env.home.join(".config/links/rel")).unwrap();
        symlink(
            "../app/settings.json",
            f.env.home.join(".config/links/inside"),
        )
        .unwrap();

        let outcome = ctx(&f)
            .track(&home("~/.config/links"), &profile("base"))
            .unwrap();

        let outside: Vec<_> = outcome
            .warnings
            .iter()
            .map(|w| match w {
                TrackWarning::LinkOutsideHome { path, .. } => path.relative().to_string(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(outside, [".config/links/abs", ".config/links/rel"]);
    }

    /// Names a pattern would read as something else, and files such a pattern would take too.
    const ODD_NAMES: [&str; 11] = [
        "a[b]", "a*b", "a?b", "a{b,c}", "a{b", "a\\b", "!a", "#a", "a ", "[!x]", "**",
    ];
    const PLAIN_NAMES: [&str; 5] = ["ab", "ac", "axb", "a", "b"];

    fn put_odd_and_plain(f: &Fixture, folder: &str) -> Vec<String> {
        let mut paths: Vec<String> = ODD_NAMES
            .iter()
            .chain(&PLAIN_NAMES)
            .map(|name| format!("{folder}/{name}"))
            .collect();
        for path in &paths {
            f.live(path, "x");
        }
        paths.sort();
        paths
    }

    #[test]
    fn ignoring_a_name_that_reads_as_a_pattern_leaves_out_that_file_only() {
        let f = Fixture::new(MANIFEST, &["base"]);
        let all = put_odd_and_plain(&f, ".config/app");
        for name in ODD_NAMES {
            let path = format!(".config/app/{name}");
            ctx(&f).ignore(&home(&format!("~/{path}"))).unwrap();

            let left: Vec<String> = f.status().into_keys().collect();
            let expected: Vec<String> = all.iter().filter(|p| **p != path).cloned().collect();
            assert_eq!(left, expected, "{name}");

            // Tracking it again takes the pattern back.
            ctx(&f)
                .track(&home(&format!("~/{path}")), &profile("base"))
                .unwrap();
            assert!(entry_of(&f, "~/.config/app").ignore.is_empty(), "{name}");
        }
    }

    #[test]
    fn picking_a_name_that_reads_as_a_pattern_takes_that_file_only() {
        for name in ODD_NAMES {
            let f = Fixture::new("version = 1\n[profiles.base]\n", &["base"]);
            put_odd_and_plain(&f, ".tool");
            let path = home(&format!("~/.tool/{name}"));

            ctx(&f).track(&path, &profile("base")).unwrap();

            let taken: Vec<String> = f.status().into_keys().collect();
            assert_eq!(taken, [path.relative()], "{name}");

            ctx(&f).ignore(&path).unwrap();
            assert!(ctx(&f).manifest.entries.is_empty(), "{name}");
        }
    }

    #[test]
    fn an_exception_works_in_an_ignored_folder_whose_name_reads_as_a_pattern() {
        for name in ["d[x]", "d*", "d{x}"] {
            let f = Fixture::new(MANIFEST, &["base"]);
            f.live(&format!(".config/app/{name}/in"), "x")
                .live(&format!(".config/app/{name}/out"), "x");
            let folder = format!("~/.config/app/{name}");
            ctx(&f).ignore(&home(&folder)).unwrap();
            assert!(f.status().is_empty(), "{name}");

            ctx(&f)
                .track(&home(&format!("{folder}/in")), &profile("base"))
                .unwrap();

            let taken: Vec<String> = f.status().into_keys().collect();
            assert_eq!(taken, [format!(".config/app/{name}/in")], "{name}");
        }
    }

    #[test]
    fn choosing_a_tracked_folder_whose_new_files_are_all_left_out_commits_nothing() {
        let entry = home("~/.config/app");
        for track in [
            Track::new(entry.clone(), profile("base")),
            Track::whole(entry.clone(), profile("base")),
        ] {
            let f = Fixture::new(MANIFEST, &["base"]);
            let secret = format!("token = ghp_{}\n", "a1B2".repeat(9));
            f.live(".config/app/a", &secret);
            let head = git(&f.repo, &["rev-parse", "HEAD"]);
            let mut ctx = ctx(&f);

            let choices = ctx.plan_choices(&[track], &[], &[], &[]).unwrap();
            assert_eq!(choices.view.left_out.len(), 1);
            assert_eq!(choices.view.manifest, None);
            let outcome = ctx.apply_capture(choices.plan).unwrap();

            assert_eq!(outcome.commit, None);
            assert_eq!(git(&f.repo, &["rev-parse", "HEAD"]), head);
        }
    }

    #[test]
    fn ignoring_a_link_to_a_folder_leaves_it_out_and_its_old_files_leave_the_repo() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live("stow/themes/dark", "x").live(".config/app/ok", "x");
        let link = f.env.home.join(".config/app/themes");
        symlink(f.env.home.join("stow/themes"), link).unwrap();
        f.snapshot("base/.config/app/themes/dark", "x");
        assert_eq!(ctx(&f).status().unwrap().issues.len(), 1);

        let outcome = ctx(&f).ignore(&home("~/.config/app/themes")).unwrap();

        assert_eq!(outcome.removed, [home("~/.config/app/themes/dark")]);
        assert_eq!(entry_of(&f, "~/.config/app").ignore, ["/themes"]);
        let status = ctx(&f).status().unwrap();
        assert!(status.issues.is_empty(), "{:?}", status.issues);
        let left: Vec<&str> = status.files.iter().map(|f| f.path.relative()).collect();
        assert_eq!(left, [".config/app/ok"]);
        assert_eq!(f.read_live("stow/themes/dark").as_deref(), Some("x"));
    }

    #[test]
    fn ignore_persists_in_the_entry_and_is_committed() {
        let f = setup();
        f.live(".config/app/settings.json", "{}")
            .live(".config/app/cache.json", "{}")
            .live(".config/app/logs-old/a.txt", "x");
        assert!(f.status().contains_key(".config/app/cache.json"));

        ctx(&f).ignore(&home("~/.config/app/cache.json")).unwrap();
        ctx(&f).ignore(&home("~/.config/app/logs-old")).unwrap();

        let manifest = Manifest::load(&f.repo).unwrap();
        assert_eq!(manifest.entries[0].ignore, ["/cache.json", "/logs-old/"]);
        assert!(manifest_text(&f).contains("# Two machines' worth of profiles."));
        let message = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(message.trim(), "Ignore ~/.config/app/logs-old");
        let status = f.status();
        assert_eq!(
            status.keys().collect::<Vec<_>>(),
            [".config/app/settings.json"]
        );
    }

    #[test]
    fn ignore_removes_captured_snapshots_in_the_same_commit() {
        let f = setup();
        f.live(".config/app/settings.json", "{}")
            .live(".config/app/logs/a.txt", "a")
            .live(".config/app/logs-old/b.txt", "b")
            .snapshot("base/.config/app/settings.json", "{}")
            .snapshot("base/.config/app/logs/a.txt", "a")
            .snapshot("base/.config/app/logs-old/b.txt", "b")
            .base("base/.config/app/logs/a.txt", Some("a"));

        let outcome = ctx(&f).ignore(&home("~/.config/app/logs")).unwrap();

        assert_eq!(outcome.removed, [home("~/.config/app/logs/a.txt")]);
        let changed = git(&f.repo, &["show", "--name-only", "--format=", "HEAD"]);
        assert_eq!(changed, "base/.config/app/logs/a.txt\ndotlens.toml\n");
        assert_eq!(
            git(&f.repo, &["ls-files", "base"]),
            "base/.config/app/logs-old/b.txt\nbase/.config/app/settings.json\n",
            "a sibling sharing the name's start stays"
        );
        assert!(!f.repo.join("base/.config/app/logs/a.txt").exists());
        assert!(
            f.env.home.join(".config/app/logs/a.txt").exists(),
            "live stays"
        );
        let ctx = ctx(&f);
        assert!(
            !ctx.state
                .entries
                .contains_key("base/.config/app/logs/a.txt")
        );
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    }

    #[test]
    fn ignoring_again_cleans_up_a_snapshot_left_from_before() {
        let f = setup();
        f.live(".config/app/old.json", "{}")
            .snapshot("base/.config/app/old.json", "{}");
        let ignored = manifest_text(&f).replace(
            "target = \"~/.config/app\"",
            "target = \"~/.config/app\"\nignore = [\"/old.json\"]",
        );
        write(&f.repo.join("dotlens.toml"), &ignored);
        git(
            &f.repo,
            &[
                "commit",
                "-q",
                "-am",
                "ignored before snapshots were removed",
            ],
        );

        let outcome = ctx(&f).ignore(&home("~/.config/app/old.json")).unwrap();

        assert_eq!(outcome.removed, [home("~/.config/app/old.json")]);
        assert_eq!(git(&f.repo, &["ls-files", "base"]), "");
        assert_eq!(manifest_text(&f), ignored, "the manifest already said it");
    }

    #[test]
    fn ignore_with_nothing_captured_removes_nothing() {
        let f = setup();
        f.live(".config/app/cache.json", "{}");

        let outcome = ctx(&f).ignore(&home("~/.config/app/cache.json")).unwrap();

        assert!(outcome.removed.is_empty());
    }

    #[test]
    fn ignore_needs_a_path_inside_a_tracked_folder() {
        let f = setup();
        f.live(".elsewhere/x", "x");

        let err = ctx(&f).ignore(&home("~/.elsewhere/x")).unwrap_err();
        assert!(matches!(err, Error::NotInTrackedFolder(_)), "{err:?}");
        let err = ctx(&f).ignore(&home("~/.config/app")).unwrap_err();
        assert!(matches!(err, Error::NotInTrackedFolder(_)), "{err:?}");
    }

    #[test]
    fn a_newer_recipe_is_offered_never_applied_silently() {
        let f = setup();
        f.live(".tool/settings.json", "{}")
            .live(".tool/themes/dark.json", "{}");
        let pinned = r#"
[[entry]]
profile = "base"
target = "~/.tool"
recipe = { name = "tool", version = 1 }
include = ["settings.json", "old.json"]
"#;
        write(
            &f.repo.join("dotlens.toml"),
            &format!("{}{pinned}", manifest_text(&f)),
        );
        git(&f.repo, &["commit", "-q", "-am", "pin tool v1"]);
        let newer = [Recipe {
            name: "tool".into(),
            version: 2,
            target: ".tool".into(),
            target_linux: None,
            include: strings(&["settings.json", "themes/"]),
            ignore: strings(&["themes/cache/"]),
            optional: Vec::new(),
        }];

        let offers = ctx(&f).recipe_offers_from(&newer);

        let [offer] = &offers[..] else {
            panic!("{offers:?}")
        };
        assert_eq!((offer.from, offer.to), (1, 2));
        assert_eq!(offer.add_include, ["themes/"]);
        assert_eq!(offer.remove_include, ["old.json"]);
        assert_eq!(offer.add_ignore, ["themes/cache/"]);
        assert!(
            !f.status().contains_key(".tool/themes/dark.json"),
            "the pinned lists still decide until the offer is accepted"
        );

        ctx(&f).accept_recipe_offer(offer).unwrap();

        let entry = Manifest::load(&f.repo).unwrap().entries.pop().unwrap();
        assert_eq!(entry.recipe.unwrap().version, 2);
        assert_eq!(entry.include, ["settings.json", "themes/"]);
        assert_eq!(f.status()[".tool/themes/dark.json"], State::Untracked);
        assert!(ctx(&f).recipe_offers_from(&newer).is_empty());
        assert!(
            entry_text(&f, "~/.tool").contains("# lists from the tool recipe"),
            "{}",
            manifest_text(&f)
        );
    }

    /// `~/.pi/agent` tracked through its recipe, with a skills folder and a theme on disk.
    fn pi_tracked() -> Fixture {
        let f = setup();
        f.live(".pi/agent/settings.json", "{}")
            .live(".pi/agent/skills/review/SKILL.md", "# review")
            .live(".pi/agent/themes/dark.json", "{}");
        ctx(&f)
            .track(&home("~/.pi/agent"), &profile("base"))
            .unwrap();
        f
    }

    #[test]
    fn tracking_a_recipe_folder_lists_its_other_folders_that_exist_here() {
        let f = setup();
        f.live(".pi/agent/settings.json", "{}")
            .live(".pi/agent/skills/review/SKILL.md", "# review")
            .live(".pi/agent/themes/dark.json", "{}");

        let outcome = ctx(&f)
            .track(&home("~/.pi/agent"), &profile("base"))
            .unwrap();

        assert_eq!(
            outcome.available,
            [home("~/.pi/agent/themes")],
            "skills/ can hold scripts, so it isn't offered"
        );
        assert!(!f.status().contains_key(".pi/agent/skills/review/SKILL.md"));
    }

    /// The entry for `target` as written in dotlens.toml, from its `target` line to the next
    /// entry.
    fn entry_text(f: &Fixture, target: &str) -> String {
        let text = manifest_text(f);
        let start = text.find(&format!("target = \"{target}\"")).unwrap();
        let rest = &text[start..];
        rest[..rest.find("[[entry]]").unwrap_or(rest.len())].to_string()
    }

    #[test]
    fn every_list_a_folder_entry_can_hold_is_written_even_when_empty() {
        let f = setup();
        f.live(".pi/agent/settings.json", "{}")
            .live(".tool/a.json", "{}")
            .live(".gitconfig", "[user]");

        for target in ["~/.pi/agent", "~/.tool", "~/.gitconfig"] {
            ctx(&f).track(&home(target), &profile("base")).unwrap();
        }

        let pi = entry_text(&f, "~/.pi/agent");
        assert!(
            pi.contains("\nadded = []") && pi.contains("\nignore = []"),
            "{pi}"
        );
        let plain = entry_text(&f, "~/.tool");
        assert!(
            plain.contains("include = [] # empty: everything in the folder"),
            "{plain}"
        );
        assert!(
            plain.contains("\nignore = []") && !plain.contains("added"),
            "{plain}"
        );
        let file = entry_text(&f, "~/.gitconfig");
        assert!(
            !file.contains("include") && !file.contains("ignore"),
            "{file}"
        );
        assert!(Manifest::load(&f.repo).is_ok());
    }

    #[test]
    fn a_recipe_line_says_where_its_lists_come_from() {
        let f = setup();
        f.live(".pi/agent/settings.json", "{}");

        ctx(&f)
            .track(&home("~/.pi/agent"), &profile("base"))
            .unwrap();

        let pi = entry_text(&f, "~/.pi/agent");
        assert!(
            pi.contains("version = 1 } # lists from the pi recipe; see it with `dotlens rules pi`"),
            "{pi}"
        );
        assert!(Manifest::load(&f.repo).is_ok());
    }

    #[test]
    fn emptying_a_list_leaves_it_in_the_entry() {
        let f = pi_tracked();
        ctx(&f)
            .track(&home("~/.pi/agent/skills"), &profile("base"))
            .unwrap();

        ctx(&f).ignore(&home("~/.pi/agent/skills")).unwrap();

        let pi = entry_text(&f, "~/.pi/agent");
        assert!(pi.contains("\nadded = []"), "{pi}");
    }

    #[test]
    fn editing_an_older_entry_fills_in_its_missing_lists() {
        let f = setup();
        f.live(".config/app/a.toml", "a")
            .live(".config/app/b.toml", "b");

        ctx(&f).ignore(&home("~/.config/app/b.toml")).unwrap();

        let app = entry_text(&f, "~/.config/app");
        assert!(app.contains("include = [] # empty"), "{app}");
        assert!(app.contains("ignore = [\"/b.toml\"]"), "{app}");
    }

    fn pick_track(repo_path: &str) -> Pick {
        Pick {
            repo_path: repo_path.to_string(),
            action: Action::Track,
        }
    }

    #[test]
    fn choices_track_capture_and_ignore_in_one_commit() {
        let f = pi_tracked();
        f.live(".config/app/new.conf", "new")
            .live(".config/app/skip.conf", "skip");
        let commits = git(&f.repo, &["rev-list", "--count", "HEAD"]);
        let mut ctx = ctx(&f);

        let planned = ctx
            .plan_choices(
                &[Track::new(home("~/.pi/agent/themes"), profile("base"))],
                &[pick_track("base/.config/app/new.conf")],
                &[home("~/.config/app/skip.conf")],
                &[],
            )
            .unwrap();
        let paths: Vec<&str> = planned
            .view
            .items
            .iter()
            .map(|item| item.file.repo_path.as_str())
            .collect();
        assert_eq!(
            paths,
            [
                "base/.config/app/new.conf",
                "base/.pi/agent/themes/dark.json"
            ]
        );
        assert!(
            planned.view.manifest.is_some(),
            "the plan shows dotlens.toml"
        );
        ctx.apply_capture(planned.plan).unwrap();

        let count = |c: &str| c.trim().parse::<usize>().unwrap();
        assert_eq!(
            count(&git(&f.repo, &["rev-list", "--count", "HEAD"])),
            count(&commits) + 1,
            "one commit"
        );
        let subject = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(
            subject.trim(),
            "Track ~/.pi/agent/themes in base; capture 2 files from test-mac; ignore ~/.config/app/skip.conf"
        );
        let manifest = Manifest::load(&f.repo).unwrap();
        let pi = manifest
            .entries
            .iter()
            .find(|e| e.recipe.is_some())
            .unwrap();
        assert_eq!(pi.added, ["themes/"]);
        let app = &manifest.entries[0];
        assert_eq!(app.ignore, ["/skip.conf"]);
        let status = f.status();
        assert!(matches!(
            status[".config/app/new.conf"],
            State::Clean { .. }
        ));
        assert!(matches!(
            status[".pi/agent/themes/dark.json"],
            State::Clean { .. }
        ));
        assert!(!status.contains_key(".config/app/skip.conf"));
    }

    #[test]
    fn choices_stop_tracking_an_entry_in_the_same_commit() {
        let f = pi_tracked();
        f.live(".config/app/a.conf", "a");
        let mut ctx = ctx(&f);
        let plan = ctx
            .plan_capture(&[pick_track("base/.config/app/a.conf")])
            .unwrap();
        ctx.apply_capture(plan).unwrap();
        let commits = git(&f.repo, &["rev-list", "--count", "HEAD"]);

        let planned = ctx
            .plan_choices(
                &[Track::new(home("~/.pi/agent/themes"), profile("base"))],
                &[],
                &[],
                &[home("~/.config/app")],
            )
            .unwrap();
        assert_eq!(planned.view.untracks.len(), 1);
        assert_eq!(
            planned.view.untracks[0].removed,
            ["base/.config/app/a.conf"]
        );
        ctx.apply_capture(planned.plan).unwrap();

        let count = |c: &str| c.trim().parse::<usize>().unwrap();
        assert_eq!(
            count(&git(&f.repo, &["rev-list", "--count", "HEAD"])),
            count(&commits) + 1,
            "one commit"
        );
        let subject = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(
            subject.trim(),
            "Stop tracking ~/.config/app in base; track ~/.pi/agent/themes in base; capture `~/.pi/agent/themes/dark.json` from test-mac"
        );
        let manifest = Manifest::load(&f.repo).unwrap();
        assert!(
            manifest
                .entries
                .iter()
                .all(|e| e.target != home("~/.config/app"))
        );
        assert!(!f.repo.join("base/.config/app/a.conf").exists());
        assert_eq!(
            f.read_live(".config/app/a.conf").as_deref(),
            Some("a"),
            "the file here stays"
        );
    }

    /// setup(), with ghostty's `config` and `themes/` picked and captured.
    fn picked() -> Fixture {
        let f = setup();
        f.live(".config/ghostty/config", "font-size = 13")
            .live(".config/ghostty/themes/dusk", "bg = 0")
            .live(".config/ghostty/notes.txt", "x");
        for path in ["~/.config/ghostty/config", "~/.config/ghostty/themes"] {
            let plan = ctx(&f).plan_track(&home(path), &profile("base")).unwrap();
            ctx(&f).apply_track(plan).unwrap();
        }
        f
    }

    #[test]
    fn ignoring_a_picked_path_drops_the_pick() {
        let f = picked();

        let outcome = ctx(&f).ignore(&home("~/.config/ghostty/themes")).unwrap();

        assert_eq!(outcome.removed, [home("~/.config/ghostty/themes/dusk")]);
        let entry = last_entry(&f);
        assert_eq!(entry.include, ["config"]);
        assert!(entry.ignore.is_empty(), "no rule is left behind: {entry:?}");
        let status = f.status();
        assert!(status.contains_key(".config/ghostty/config"));
        assert!(!status.contains_key(".config/ghostty/themes/dusk"));
        assert!(f.read_live(".config/ghostty/themes/dusk").is_some());
    }

    #[test]
    fn dropping_the_last_pick_removes_the_entry_rather_than_tracking_the_folder_whole() {
        let f = picked();
        ctx(&f).ignore(&home("~/.config/ghostty/themes")).unwrap();

        ctx(&f).ignore(&home("~/.config/ghostty/config")).unwrap();

        let manifest = Manifest::load(&f.repo).unwrap();
        assert!(
            manifest
                .entries
                .iter()
                .all(|entry| entry.target != home("~/.config/ghostty")),
            "{:?}",
            manifest.entries
        );
        assert!(f.status().keys().all(|path| !path.contains("ghostty")));
    }

    #[test]
    fn a_pick_another_pick_covers_gets_an_ignore_rule_too() {
        let f = picked();
        let text = manifest_text(&f).replace(
            "include = [\"config\", \"themes/\"]",
            "include = [\"config\", \"themes/\", \"themes/dusk\"]",
        );
        write(&f.repo.join("dotlens.toml"), &text);
        git(&f.repo, &["commit", "-q", "-am", "pick it twice"]);

        ctx(&f)
            .ignore(&home("~/.config/ghostty/themes/dusk"))
            .unwrap();

        let entry = last_entry(&f);
        assert_eq!(entry.include, ["config", "themes/"]);
        assert_eq!(entry.ignore, ["/themes/dusk"]);
        assert!(!f.status().contains_key(".config/ghostty/themes/dusk"));
    }

    #[test]
    fn choices_stop_tracking_a_picked_file_and_one_that_came_with_its_folder() {
        let f = picked();
        f.live(".config/app/a.conf", "a")
            .live(".config/app/b.conf", "b");
        let mut ctx = ctx(&f);
        let plan = ctx
            .plan_capture(&[
                pick_track("base/.config/app/a.conf"),
                pick_track("base/.config/app/b.conf"),
            ])
            .unwrap();
        ctx.apply_capture(plan).unwrap();

        let planned = ctx
            .plan_choices(
                &[],
                &[],
                &[],
                &[
                    home("~/.config/ghostty/config"),
                    home("~/.config/app/a.conf"),
                ],
            )
            .unwrap();
        assert!(planned.view.ignores.is_empty());
        let stopped: Vec<_> = planned
            .view
            .untracks
            .iter()
            .map(|item| (item.path.to_string(), item.removed.clone()))
            .collect();
        assert_eq!(
            stopped,
            [
                (
                    "~/.config/ghostty/config".to_string(),
                    strings(&["base/.config/ghostty/config"])
                ),
                (
                    "~/.config/app/a.conf".to_string(),
                    strings(&["base/.config/app/a.conf"])
                ),
            ]
        );
        ctx.apply_capture(planned.plan).unwrap();

        let subject = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(
            subject.trim(),
            "Stop tracking ~/.config/ghostty/config in base; stop tracking ~/.config/app/a.conf in base"
        );
        let manifest = Manifest::load(&f.repo).unwrap();
        assert_eq!(manifest.entries[0].ignore, ["/a.conf"], "came with it");
        assert_eq!(last_entry(&f).include, ["themes/"], "picked");
        assert!(!f.repo.join("base/.config/app/a.conf").exists());
        assert!(f.read_live(".config/app/a.conf").is_some(), "files stay");
        assert!(f.read_live(".config/ghostty/config").is_some());
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    }

    #[test]
    fn choices_stop_tracking_a_folder_but_keep_a_file_in_it() {
        let f = picked();
        f.live(".config/ghostty/themes/dawn", "bg = 1");
        let mut ctx = ctx(&f);

        let planned = ctx
            .plan_choices(
                &[Track::new(
                    home("~/.config/ghostty/themes/dusk"),
                    profile("base"),
                )],
                &[],
                &[],
                &[home("~/.config/ghostty/themes")],
            )
            .unwrap();
        assert_eq!(planned.view.untracks[0].removed, Vec::<String>::new());
        ctx.apply_capture(planned.plan).unwrap();

        assert_eq!(last_entry(&f).include, ["config", "themes/dusk"]);
        let status = f.status();
        assert!(matches!(
            status[".config/ghostty/themes/dusk"],
            State::Clean { .. }
        ));
        assert!(!status.contains_key(".config/ghostty/themes/dawn"));
    }

    #[test]
    fn choices_refuse_a_pick_inside_a_path_they_stop_tracking() {
        let f = setup();
        f.live(".config/app/sub/new.conf", "x");
        let err = ctx(&f)
            .plan_choices(
                &[],
                &[pick_track("base/.config/app/sub/new.conf")],
                &[],
                &[home("~/.config/app/sub")],
            )
            .unwrap_err();
        assert!(matches!(err, Error::PickedAndIgnored(_)), "{err:?}");
    }

    #[test]
    fn choices_ignore_a_folder_but_keep_a_file_in_it() {
        let f = setup();
        f.live(".config/app/sub/keep.conf", "keep")
            .live(".config/app/sub/drop.conf", "drop");
        let mut ctx = ctx(&f);

        let planned = ctx
            .plan_choices(
                &[Track::new(
                    home("~/.config/app/sub/keep.conf"),
                    profile("base"),
                )],
                &[],
                &[home("~/.config/app/sub")],
                &[],
            )
            .unwrap();
        ctx.apply_capture(planned.plan).unwrap();

        let app = &Manifest::load(&f.repo).unwrap().entries[0];
        assert_eq!(app.ignore, ["/sub/", "!/sub/keep.conf"]);
        let status = f.status();
        assert!(matches!(
            status[".config/app/sub/keep.conf"],
            State::Clean { .. }
        ));
        assert!(!status.contains_key(".config/app/sub/drop.conf"));
        let subject = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(
            subject.trim(),
            "Track ~/.config/app/sub/keep.conf in base; capture `~/.config/app/sub/keep.conf` from test-mac; ignore ~/.config/app/sub"
        );
    }

    #[test]
    fn choices_keep_the_snapshot_of_a_captured_file_kept_as_an_exception() {
        let f = setup();
        f.live(".config/app/sub/keep.conf", "keep")
            .live(".config/app/sub/drop.conf", "drop");
        let mut ctx = ctx(&f);
        let both = [
            pick_track("base/.config/app/sub/drop.conf"),
            pick_track("base/.config/app/sub/keep.conf"),
        ];
        let plan = ctx.plan_capture(&both).unwrap();
        ctx.apply_capture(plan).unwrap();

        let planned = ctx
            .plan_choices(
                &[Track::new(
                    home("~/.config/app/sub/keep.conf"),
                    profile("base"),
                )],
                &[],
                &[home("~/.config/app/sub")],
                &[],
            )
            .unwrap();
        assert_eq!(
            planned.view.ignores[0].removed,
            ["base/.config/app/sub/drop.conf"]
        );
        ctx.apply_capture(planned.plan).unwrap();

        assert!(f.repo.join("base/.config/app/sub/keep.conf").exists());
        assert!(!f.repo.join("base/.config/app/sub/drop.conf").exists());
        assert!(matches!(
            f.status()[".config/app/sub/keep.conf"],
            State::Clean { .. }
        ));
    }

    #[test]
    fn choices_refuse_a_pick_inside_a_path_they_ignore() {
        let f = setup();
        f.live(".config/app/sub/new.conf", "new");

        let err = ctx(&f)
            .plan_choices(
                &[],
                &[pick_track("base/.config/app/sub/new.conf")],
                &[home("~/.config/app/sub")],
                &[],
            )
            .unwrap_err();

        assert!(matches!(err, Error::PickedAndIgnored(_)), "{err:?}");
    }

    #[test]
    fn choices_track_a_folder_and_a_file_it_takes_once() {
        let f = setup();
        f.live(".tool/a", "a").live(".tool/b", "b");
        let mut ctx = ctx(&f);
        let planned = ctx
            .plan_choices(
                &[
                    Track::new(home("~/.tool"), profile("base")),
                    Track::new(home("~/.tool/a"), profile("base")),
                ],
                &[],
                &[],
                &[],
            )
            .unwrap();
        ctx.apply_capture(planned.plan).unwrap();
        let entry = last_entry(&f);
        assert_eq!(entry.target, home("~/.tool"));
        assert!(entry.include.is_empty(), "{entry:?}");
    }

    #[test]
    fn choices_chain_one_track_on_another() {
        let f = pi_tracked();
        let mut ctx = ctx(&f);

        let planned = ctx
            .plan_choices(
                &[
                    Track::new(home("~/.pi/agent/themes"), profile("base")),
                    Track::new(home("~/.pi/agent/skills"), profile("base")),
                ],
                &[],
                &[],
                &[],
            )
            .unwrap();
        ctx.apply_capture(planned.plan).unwrap();

        let manifest = Manifest::load(&f.repo).unwrap();
        let pi = manifest
            .entries
            .iter()
            .find(|e| e.recipe.is_some())
            .unwrap();
        assert_eq!(pi.added, ["themes/", "skills/"]);
    }

    #[test]
    fn choices_with_capture_on_track_off_capture_only_the_picks() {
        let f = pi_tracked();
        f.live(".config/app/new.conf", "new");
        let mut ctx = ctx(&f);
        ctx.config.capture_on_track = false;

        let planned = ctx
            .plan_choices(
                &[Track::new(home("~/.pi/agent/themes"), profile("base"))],
                &[pick_track("base/.config/app/new.conf")],
                &[],
                &[],
            )
            .unwrap();
        assert_eq!(planned.view.items.len(), 1);
        ctx.apply_capture(planned.plan).unwrap();

        let status = f.status();
        assert!(matches!(
            status[".config/app/new.conf"],
            State::Clean { .. }
        ));
        assert_eq!(status[".pi/agent/themes/dark.json"], State::Untracked);
        let subject = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(
            subject.trim(),
            "Track ~/.pi/agent/themes in base; capture `~/.config/app/new.conf` from test-mac"
        );
    }

    #[test]
    fn tracking_a_folder_inside_a_recipe_folder_opts_in_to_it() {
        let f = pi_tracked();
        let before = ctx(&f).manifest().entries[1].include.clone();

        let outcome = ctx(&f)
            .track(&home("~/.pi/agent/skills"), &profile("base"))
            .unwrap();

        assert_eq!(outcome.added.as_deref(), Some("skills/"));
        let entry = Manifest::load(&f.repo).unwrap().entries.pop().unwrap();
        assert_eq!(entry.added, ["skills/"]);
        assert_eq!(entry.include, before, "the recipe's own list is untouched");
        assert_eq!(
            f.status()[".pi/agent/skills/review/SKILL.md"],
            State::Untracked
        );
        let subject = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(subject.trim(), "Track ~/.pi/agent/skills in base");
        assert_eq!(outcome.available, [home("~/.pi/agent/themes")]);
    }

    #[test]
    fn an_opted_in_folder_leaves_node_modules_out_without_a_recipe_rule() {
        let f = pi_tracked();
        f.live(".pi/agent/extensions/orca/index.ts", "export {}")
            .live(".pi/agent/extensions/orca/node_modules/dep/index.js", "x");

        ctx(&f)
            .track(&home("~/.pi/agent/extensions"), &profile("base"))
            .unwrap();

        let status = f.status();
        assert_eq!(
            status[".pi/agent/extensions/orca/index.ts"],
            State::Untracked
        );
        assert!(!status.contains_key(".pi/agent/extensions/orca/node_modules/dep/index.js"));
    }

    #[test]
    fn a_file_inside_is_opted_in_by_its_path() {
        let f = pi_tracked();

        ctx(&f)
            .track(&home("~/.pi/agent/themes/dark.json"), &profile("base"))
            .unwrap();

        let entry = Manifest::load(&f.repo).unwrap().entries.pop().unwrap();
        assert_eq!(entry.added, ["themes/dark.json"]);
    }

    #[test]
    fn opting_in_refuses_what_is_tracked_already_or_denied() {
        let f = pi_tracked();
        f.live(".pi/agent/auth.json", "{}");
        let before = manifest_text(&f);

        let tracked = ctx(&f).track(&home("~/.pi/agent/settings.json"), &profile("base"));
        let denied = ctx(&f).track(&home("~/.pi/agent/auth.json"), &profile("base"));
        let missing = ctx(&f).track(&home("~/.pi/agent/prompts"), &profile("base"));

        assert!(
            matches!(tracked, Err(Error::AlreadyTracked(_))),
            "{tracked:?}"
        );
        assert!(matches!(denied, Err(Error::TargetDenied(_))), "{denied:?}");
        assert!(
            matches!(missing, Err(Error::TargetMissing(_))),
            "{missing:?}"
        );
        assert_eq!(manifest_text(&f), before);
    }

    #[test]
    fn inside_a_plain_folder_tracking_takes_back_an_ignore() {
        let f = setup();
        f.live(".config/app/a.toml", "a")
            .live(".config/app/scratch.toml", "x");
        ctx(&f).ignore(&home("~/.config/app/scratch.toml")).unwrap();

        let again = ctx(&f).track(&home("~/.config/app/a.toml"), &profile("base"));
        ctx(&f)
            .track(&home("~/.config/app/scratch.toml"), &profile("base"))
            .unwrap();

        assert!(matches!(again, Err(Error::AlreadyTracked(_))), "{again:?}");
        let entry = Manifest::load(&f.repo).unwrap().entries.remove(0);
        assert!(
            entry.ignore.is_empty() && entry.added.is_empty(),
            "{entry:?}"
        );
        assert_eq!(f.status()[".config/app/scratch.toml"], State::Untracked);
    }

    #[test]
    fn a_broader_ignore_pattern_keeps_the_path_out_and_changes_nothing() {
        let f = pi_tracked();
        let text = manifest_text(&f).replace("ignore = []", "ignore = [\"skills/**\"]");
        write(&f.repo.join("dotlens.toml"), &text);
        git(&f.repo, &["commit", "-q", "-am", "hand edit"]);

        let err = ctx(&f)
            .track(&home("~/.pi/agent/skills"), &profile("base"))
            .unwrap_err();

        assert!(matches!(err, Error::StillIgnored { .. }), "{err}");
        assert_eq!(manifest_text(&f), text);
    }

    #[test]
    fn ignore_takes_back_an_opt_in() {
        let f = pi_tracked();
        ctx(&f)
            .track(&home("~/.pi/agent/skills"), &profile("base"))
            .unwrap();

        f.snapshot("base/.pi/agent/skills/review/SKILL.md", "# review");

        let outcome = ctx(&f).ignore(&home("~/.pi/agent/skills")).unwrap();

        assert_eq!(
            outcome.removed,
            [home("~/.pi/agent/skills/review/SKILL.md")]
        );
        let entry = Manifest::load(&f.repo).unwrap().entries.pop().unwrap();
        assert!(entry.added.is_empty(), "{entry:?}");
        assert!(
            !entry.ignore.iter().any(|p| p.contains("skills")),
            "{entry:?}"
        );
        assert!(!f.status().contains_key(".pi/agent/skills/review/SKILL.md"));
    }

    #[test]
    fn tracking_inside_an_ignored_folder_adds_an_exception() {
        let f = setup();
        f.live(".config/app/a.toml", "a")
            .live(".config/app/skills/review/SKILL.md", "# review")
            .live(".config/app/skills/other/SKILL.md", "# other")
            .live(".config/app/skills/one.md", "one");
        ctx(&f).ignore(&home("~/.config/app/skills")).unwrap();

        ctx(&f)
            .track(&home("~/.config/app/skills/review"), &profile("base"))
            .unwrap();
        ctx(&f)
            .track(&home("~/.config/app/skills/one.md"), &profile("base"))
            .unwrap();

        let entry = Manifest::load(&f.repo).unwrap().entries.remove(0);
        assert_eq!(
            entry.ignore,
            ["/skills/", "!/skills/review/", "!/skills/one.md"]
        );
        let status = f.status();
        assert_eq!(
            status[".config/app/skills/review/SKILL.md"],
            State::Untracked
        );
        assert_eq!(status[".config/app/skills/one.md"], State::Untracked);
        assert!(!status.contains_key(".config/app/skills/other/SKILL.md"));
        let message = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(message.trim(), "Track ~/.config/app/skills/one.md in base");
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    }

    #[test]
    fn ignoring_an_exception_takes_it_back() {
        let f = setup();
        f.live(".config/app/skills/review/SKILL.md", "# review")
            .live(".config/app/skills/other/SKILL.md", "# other");
        ctx(&f).ignore(&home("~/.config/app/skills")).unwrap();
        ctx(&f)
            .track(&home("~/.config/app/skills/review"), &profile("base"))
            .unwrap();

        ctx(&f)
            .ignore(&home("~/.config/app/skills/review"))
            .unwrap();

        let entry = Manifest::load(&f.repo).unwrap().entries.remove(0);
        assert_eq!(entry.ignore, ["/skills/"]);
        assert!(
            !f.status()
                .contains_key(".config/app/skills/review/SKILL.md")
        );
    }

    fn last_entry(f: &Fixture) -> Entry {
        Manifest::load(&f.repo).unwrap().entries.pop().unwrap()
    }

    #[test]
    fn a_file_in_an_untracked_folder_tracks_the_folder_with_an_allowlist() {
        let f = setup();
        f.live(".config/ghostty/config", "font-size = 13")
            .live(".config/ghostty/themes/dusk", "bg = 0");

        ctx(&f)
            .track(&home("~/.config/ghostty/config"), &profile("base"))
            .unwrap();

        let entry = last_entry(&f);
        assert_eq!(entry.target, home("~/.config/ghostty"));
        assert_eq!(entry.include, ["config"]);
        assert!(
            entry.ignore.is_empty() && entry.recipe.is_none(),
            "{entry:?}"
        );
        let text = manifest_text(&f);
        assert!(
            text.contains("target = \"~/.config/ghostty\"\ninclude = [\"config\"]\nignore = []"),
            "{text}"
        );
        let message = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(message.trim(), "Track ~/.config/ghostty/config in base");
        let status = f.status();
        assert_eq!(status[".config/ghostty/config"], State::Untracked);
        assert!(!status.contains_key(".config/ghostty/themes/dusk"));
    }

    #[test]
    fn tracking_more_in_an_allowlist_folder_adds_to_its_include() {
        let f = setup();
        f.live(".config/ghostty/config", "font-size = 13")
            .live(".config/ghostty/themes/dusk", "bg = 0")
            .live(".config/ghostty/notes.txt", "x");
        ctx(&f)
            .track(&home("~/.config/ghostty/config"), &profile("base"))
            .unwrap();

        ctx(&f)
            .track(&home("~/.config/ghostty/themes"), &profile("base"))
            .unwrap();

        let entry = last_entry(&f);
        assert_eq!(entry.include, ["config", "themes/"]);
        assert!(entry.added.is_empty(), "{entry:?}");
        let status = f.status();
        assert!(status.contains_key(".config/ghostty/themes/dusk"));
        assert!(!status.contains_key(".config/ghostty/notes.txt"));
    }

    #[test]
    fn the_allowlist_folder_is_the_first_below_home_shared_places_and_folders_with_entries() {
        let manifest =
            format!("{MANIFEST}\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.tool/inner/cfg\"\n");
        for (path, target, include) in [
            (
                ".config/tool/sub/deep/file",
                "~/.config/tool",
                "sub/deep/file",
            ),
            (
                ".local/share/app/state.toml",
                "~/.local/share/app",
                "state.toml",
            ),
            (
                "Library/Application Support/App/prefs.json",
                "~/Library/Application Support/App",
                "prefs.json",
            ),
            (".tool/other/x.toml", "~/.tool/other", "x.toml"),
            (".dots/a/b.toml", "~/.dots", "a/b.toml"),
        ] {
            let f = Fixture::new(&manifest, &["base"]);
            f.live(".tool/inner/cfg", "x").live(path, "x");

            ctx(&f)
                .track(&home(&format!("~/{path}")), &profile("base"))
                .unwrap();

            let entry = last_entry(&f);
            assert_eq!(entry.target, home(target), "{path}");
            assert_eq!(entry.include, [include], "{path}");
        }
    }

    #[test]
    fn a_file_in_home_a_shared_place_or_a_folder_with_entries_stays_a_file_entry() {
        let manifest =
            format!("{MANIFEST}\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.tool/inner/cfg\"\n");
        for path in [
            ".zshrc",
            ".config/starship.toml",
            ".tool/top.toml",
            ".local/bin-config",
            // ~/.pi holds the pi recipe's folder, which stays an entry of its own.
            ".pi/other.toml",
        ] {
            let f = Fixture::new(&manifest, &["base"]);
            f.live(".tool/inner/cfg", "x").live(path, "x");

            ctx(&f)
                .track(&home(&format!("~/{path}")), &profile("base"))
                .unwrap();

            let entry = last_entry(&f);
            assert_eq!(entry.target, home(&format!("~/{path}")), "{path}");
            assert!(entry.include.is_empty(), "{path}: {entry:?}");
        }
    }

    #[test]
    fn a_folder_in_an_untracked_folder_is_added_with_a_trailing_slash() {
        let f = setup();
        f.live(".dots/nvim/init.lua", "x").live(".dots/zsh/rc", "x");

        ctx(&f)
            .track(&home("~/.dots/nvim"), &profile("base"))
            .unwrap();

        let entry = last_entry(&f);
        assert_eq!(entry.target, home("~/.dots"));
        assert_eq!(entry.include, ["nvim/"]);
        let status = f.status();
        assert!(status.contains_key(".dots/nvim/init.lua"));
        assert!(!status.contains_key(".dots/zsh/rc"));
    }

    #[test]
    fn an_allowlist_folder_never_holds_another_chosen_profiles_entry() {
        let manifest = format!(
            "{MANIFEST}\n[[entry]]\nprofile = \"work\"\ntarget = \"~/.config/ghostty/config\"\n"
        );
        let f = Fixture::new(&manifest, &["base", "work"]);
        f.live(".config/ghostty/config", "x")
            .live(".config/ghostty/themes/dusk", "x");

        ctx(&f)
            .track(&home("~/.config/ghostty/themes/dusk"), &profile("base"))
            .unwrap();

        let entry = last_entry(&f);
        assert_eq!(entry.target, home("~/.config/ghostty/themes"));
        assert_eq!(entry.include, ["dusk"]);
        // The two profiles still load together: no entry holds another.
        Context::load(f.env.clone()).unwrap();
    }

    #[test]
    fn a_file_in_an_untracked_recipe_folder_tracks_the_folder_with_its_recipe() {
        let f = setup();
        f.live(".pi/agent/settings.json", "{}")
            .live(".pi/agent/prompts/review.md", "x");

        ctx(&f)
            .track(&home("~/.pi/agent/prompts/review.md"), &profile("base"))
            .unwrap();

        let pi = crate::recipes::recipe_for(&home("~/.pi/agent")).unwrap();
        let entry = last_entry(&f);
        assert_eq!(entry.target, home("~/.pi/agent"));
        assert_eq!(entry.recipe.as_ref().map(|r| r.name.as_str()), Some("pi"));
        assert_eq!(entry.include, pi.include);
        assert_eq!(entry.added, ["prompts/review.md"]);
        let message = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(
            message.trim(),
            "Track ~/.pi/agent/prompts/review.md in base"
        );
    }

    fn token() -> String {
        format!("ghp_{}", "a1B2".repeat(9))
    }

    fn capture_on_track(f: &Fixture, on: bool) {
        let mut config = crate::machine::MachineConfig::load(&f.env).unwrap();
        config.capture_on_track = on;
        config.save(&f.env).unwrap();
    }

    fn committed(f: &Fixture) -> String {
        git(&f.repo, &["show", "--name-only", "--format=", "HEAD"])
    }

    #[test]
    fn a_track_plan_captures_the_added_files_in_the_same_commit() {
        let f = setup();
        f.live(".config/ghostty/config", "font-size = 13\n")
            .live(".config/ghostty/themes/dusk", "bg = 0\n");
        let head = git(&f.repo, &["rev-parse", "HEAD"]);

        let plan = ctx(&f)
            .plan_track(&home("~/.config/ghostty/config"), &profile("base"))
            .unwrap();

        assert_eq!(
            git(&f.repo, &["rev-parse", "HEAD"]),
            head,
            "planning writes nothing"
        );
        let view = plan.capture().expect("capture_on_track is on by default");
        let items: Vec<&str> = view
            .items
            .iter()
            .map(|i| i.file.repo_path.as_str())
            .collect();
        assert_eq!(items, ["base/.config/ghostty/config"]);
        assert_eq!(view.items[0].action, crate::Action::Track);
        let lines = changed_lines(plan.manifest());
        assert!(
            lines.contains(&"+target = \"~/.config/ghostty\"".to_string()),
            "{lines:?}"
        );
        assert_eq!(
            view.manifest, None,
            "the track plan's own lines cover dotlens.toml"
        );

        let outcome = ctx(&f).apply_track(plan).unwrap();

        assert_eq!(outcome.captured, ["base/.config/ghostty/config"]);
        assert_eq!(committed(&f), "base/.config/ghostty/config\ndotlens.toml\n");
        let message = git(&f.repo, &["log", "-1", "--format=%B"]);
        assert_eq!(
            message,
            format!(
                "Track ~/.config/ghostty/config in base and capture 1 file\n\n- base/.config/ghostty/config\n\nMachine: test-mac\nMachine-Id: {}\n\n",
                f.saved_id()
            )
        );
        assert_eq!(
            f.status()[".config/ghostty/config"],
            State::Clean { record_base: false }
        );
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    }

    #[test]
    fn with_capture_on_track_off_a_track_plan_only_changes_the_manifest() {
        let f = setup();
        f.live(".config/ghostty/config", "font-size = 13\n");
        capture_on_track(&f, false);

        let plan = ctx(&f)
            .plan_track(&home("~/.config/ghostty/config"), &profile("base"))
            .unwrap();
        assert!(plan.capture().is_none());
        let outcome = ctx(&f).apply_track(plan).unwrap();

        assert!(outcome.captured.is_empty());
        assert_eq!(committed(&f), "dotlens.toml\n");
        let message = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(message.trim(), "Track ~/.config/ghostty/config in base");
        assert_eq!(f.status()[".config/ghostty/config"], State::Untracked);
    }

    #[test]
    fn a_track_plan_leaves_out_a_secret_and_records_a_mode() {
        let f = setup();
        f.live(".dots/env", &format!("TOKEN={}\n", token()))
            .live(".dots/run.sh", "#!/bin/sh\n");
        crate::context::tests::chmod(&f.env.home.join(".dots/run.sh"), 0o700);

        let plan = ctx(&f)
            .plan_track(&home("~/.dots"), &profile("base"))
            .unwrap();
        let view = plan.capture().unwrap();
        assert_eq!(view.left_out.len(), 1);
        assert_eq!(view.left_out[0].file.repo_path, "base/.dots/env");
        ctx(&f).apply_track(plan).unwrap();

        assert_eq!(committed(&f), "base/.dots/run.sh\ndotlens.toml\n");
        let manifest = Manifest::load(&f.repo).unwrap();
        assert_eq!(
            manifest
                .modes
                .get("base/.dots/run.sh")
                .map(|m| String::from(*m)),
            Some("0700".to_string())
        );
        assert!(manifest.entries.iter().any(|e| e.target == home("~/.dots")));
        let status = f.status();
        assert_eq!(status[".dots/env"], State::Untracked);
        assert_eq!(status[".dots/run.sh"], State::Clean { record_base: false });
    }

    #[test]
    fn a_track_plan_inside_a_tracked_folder_captures_only_the_path() {
        let f = setup();
        f.live(".config/app/a.toml", "a")
            .live(".config/app/skills/review/SKILL.md", "# review")
            .live(".config/app/skills/other/SKILL.md", "# other");
        ctx(&f).ignore(&home("~/.config/app/skills")).unwrap();

        let plan = ctx(&f)
            .plan_track(&home("~/.config/app/skills/review"), &profile("base"))
            .unwrap();
        let outcome = ctx(&f).apply_track(plan).unwrap();

        assert_eq!(
            outcome.captured,
            ["base/.config/app/skills/review/SKILL.md"]
        );
        assert_eq!(f.status()[".config/app/a.toml"], State::Untracked);
    }

    #[test]
    fn a_track_plan_refuses_when_a_file_changed_since_and_changes_nothing() {
        let f = setup();
        f.live(".config/ghostty/config", "font-size = 13\n");
        let before = manifest_text(&f);
        let plan = ctx(&f)
            .plan_track(&home("~/.config/ghostty/config"), &profile("base"))
            .unwrap();
        f.live(".config/ghostty/config", "font-size = 14\n");

        let err = ctx(&f).apply_track(plan).unwrap_err();

        assert!(matches!(err, Error::ChangedSincePlan(_)), "{err}");
        assert_eq!(manifest_text(&f), before);
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    }

    #[test]
    fn a_track_plan_with_nothing_to_capture_commits_only_the_manifest() {
        let f = setup();
        f.live(".dots/node_modules/x.js", "x")
            .live(".dots/.keep", "");
        std::fs::remove_file(f.env.home.join(".dots/.keep")).unwrap();

        let plan = ctx(&f)
            .plan_track(&home("~/.dots"), &profile("base"))
            .unwrap();
        assert!(plan.capture().unwrap().items.is_empty());
        ctx(&f).apply_track(plan).unwrap();

        let message = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(message.trim(), "Track ~/.dots in base");
        assert_eq!(committed(&f), "dotlens.toml\n");
    }

    #[test]
    fn an_ignored_suggested_folder_is_no_longer_offered() {
        let f = pi_tracked();
        f.live(".pi/agent/prompts/review.md", "x");
        let entry = last_entry(&f);
        assert_eq!(
            ctx(&f).available(&entry),
            [home("~/.pi/agent/prompts"), home("~/.pi/agent/themes")]
        );

        ctx(&f).ignore(&home("~/.pi/agent/prompts")).unwrap();

        let entry = last_entry(&f);
        assert_eq!(ctx(&f).available(&entry), [home("~/.pi/agent/themes")]);
    }

    /// A diff's changed lines, marked `-` or `+`.
    fn changed_lines(diff: &crate::FileDiff) -> Vec<String> {
        diff.hunks
            .iter()
            .flat_map(|hunk| &hunk.lines)
            .filter_map(|line| match line.kind {
                crate::LineKind::Context => None,
                crate::LineKind::Removed => Some(format!("-{}", line.text)),
                crate::LineKind::Added => Some(format!("+{}", line.text)),
            })
            .collect()
    }

    #[test]
    fn untrack_removes_the_entry_and_its_snapshots_in_one_commit() {
        let manifest = format!("{MANIFEST}\n[modes]\n\"base/.config/app/run.sh\" = \"0700\"\n");
        let f = Fixture::new(&manifest, &["base"]);
        f.live(".config/app/a.toml", "a")
            .snapshot("base/.config/app/a.toml", "a")
            .base("base/.config/app/a.toml", Some("a"));
        f.live(".config/app/run.sh", "r")
            .snapshot("base/.config/app/run.sh", "r")
            .base("base/.config/app/run.sh", Some("r"));
        let before = git(&f.repo, &["rev-parse", "HEAD"]);

        let plan = ctx(&f).plan_untrack(&home("~/.config/app")).unwrap();
        assert_eq!(plan.entry().target, home("~/.config/app"));
        assert_eq!(
            plan.removed(),
            [home("~/.config/app/a.toml"), home("~/.config/app/run.sh")]
        );
        assert_eq!(
            git(&f.repo, &["rev-parse", "HEAD"]),
            before,
            "planning writes nothing"
        );
        let lines = changed_lines(plan.manifest());
        assert!(
            lines.contains(&"-target = \"~/.config/app\"".to_string()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"-\"base/.config/app/run.sh\" = \"0700\"".to_string()),
            "{lines:?}"
        );
        let mut ctx = ctx(&f);
        ctx.apply_untrack(plan).unwrap();

        assert_eq!(
            git(&f.repo, &["log", "-1", "--format=%B"]),
            format!(
                "Stop tracking ~/.config/app in base\n\n- base/.config/app/a.toml (removed)\n- base/.config/app/run.sh (removed)\n\nMachine: test-mac\nMachine-Id: {}\n\n",
                f.saved_id()
            )
        );
        let manifest = Manifest::load(&f.repo).unwrap();
        assert!(manifest.entries.is_empty(), "{manifest:?}");
        assert!(manifest.modes.is_empty(), "{manifest:?}");
        assert!(manifest_text(&f).contains("[profiles.base]"));
        assert!(!f.repo.join("base/.config/app/a.toml").exists());
        assert!(
            f.env.home.join(".config/app/a.toml").exists(),
            "the files here stay"
        );
        assert!(ctx.state().entries.is_empty());
        assert_eq!(git(&f.repo, &["status", "--porcelain"]), "");
    }

    #[test]
    fn untrack_refuses_a_path_inside_a_folder_and_one_not_tracked() {
        let f = setup();
        f.live(".config/app/a.toml", "a").live(".zshrc", "x");

        let inside = ctx(&f)
            .plan_untrack(&home("~/.config/app/a.toml"))
            .unwrap_err();
        let untracked = ctx(&f).plan_untrack(&home("~/.zshrc")).unwrap_err();

        assert!(matches!(inside, Error::InsideEntry { .. }), "{inside}");
        assert!(inside.to_string().contains("ignore"), "{inside}");
        assert!(matches!(untracked, Error::NotAnEntry(_)), "{untracked}");
    }

    #[test]
    fn dotlens_own_config_and_state_are_never_tracked() {
        let f = setup();
        f.live(".local/state/dotlens/backups/x", "x");

        for path in [
            "~/.config/dotlens",
            "~/.config/dotlens/config.toml",
            "~/.local/state/dotlens",
            "~/.local/state/dotlens/backups/x",
        ] {
            let tracked = ctx(&f).track(&home(path), &profile("base"));
            assert!(
                matches!(tracked, Err(Error::TargetDenied(_))),
                "{path}: {tracked:?}"
            );
        }
    }

    #[test]
    fn trash_is_never_tracked_but_a_toolchain_folder_is() {
        let f = setup();
        f.live(".Trash/old.toml", "x")
            .live(".cargo/config.toml", "x");

        let trash = ctx(&f).track(&home("~/.Trash"), &profile("base"));
        let inside = ctx(&f).track(&home("~/.Trash/old.toml"), &profile("base"));
        ctx(&f)
            .track(&home("~/.cargo/config.toml"), &profile("base"))
            .unwrap();

        assert!(matches!(trash, Err(Error::TargetDenied(_))), "{trash:?}");
        assert!(matches!(inside, Err(Error::TargetDenied(_))), "{inside:?}");
        assert_eq!(last_entry(&f).target, home("~/.cargo"));
    }

    #[test]
    fn tracking_scripts_warns_with_the_scripts_it_takes() {
        let f = setup();
        f.live(".dots/rc.toml", "x")
            .live(".dots/bin/run.sh", "x")
            .live(".dots/hooks/pre", "#!/bin/sh\n");

        let outcome = ctx(&f).track(&home("~/.dots"), &profile("base")).unwrap();

        assert!(
            outcome.warnings.contains(&TrackWarning::Scripts {
                path: home("~/.dots"),
                scripts: vec![home("~/.dots/bin/run.sh"), home("~/.dots/hooks/pre")],
            }),
            "{:?}",
            outcome.warnings
        );
    }

    #[test]
    fn tracking_a_folder_names_the_backup_copies_and_macos_files_it_takes() {
        let f = setup();
        f.live(".dots/rc.toml", "x")
            .live(".dots/rc.toml.orig", "x")
            .live(".dots/sub/a.backup", "x")
            .live(".dots/.cups/lpoptions", "x");

        let outcome = ctx(&f).track(&home("~/.dots"), &profile("base")).unwrap();

        assert!(
            outcome.warnings.contains(&TrackWarning::HiddenNames {
                path: home("~/.dots"),
                files: vec![
                    (home("~/.dots/.cups/lpoptions"), "macOS file"),
                    (home("~/.dots/rc.toml.orig"), "backup copy"),
                    (home("~/.dots/sub/a.backup"), "backup copy"),
                ],
            }),
            "{:?}",
            outcome.warnings
        );
    }

    #[test]
    fn opting_in_warns_only_about_the_scripts_inside_the_path() {
        let f = setup();
        f.live(".config/app/a.sh", "x")
            .live(".config/app/skills/deploy/run.sh", "x")
            .live(".config/app/skills/deploy/SKILL.md", "x");
        ctx(&f).ignore(&home("~/.config/app/skills")).unwrap();

        let outcome = ctx(&f)
            .track(&home("~/.config/app/skills/deploy"), &profile("base"))
            .unwrap();

        assert_eq!(
            outcome.warnings,
            [TrackWarning::Scripts {
                path: home("~/.config/app/skills/deploy"),
                scripts: vec![home("~/.config/app/skills/deploy/run.sh")],
            }]
        );
    }

    // A link that leaves home or a backup copy goes to every machine, so opting in has to name
    // the ones it takes, and only those.
    #[test]
    fn opting_in_warns_about_links_and_backup_copies_inside_the_path_only() {
        let f = Fixture::new(&format!("{MANIFEST}ignore = [\"/skills/\"]\n"), &["base"]);
        for folder in [".config/app", ".config/app/skills/deploy"] {
            f.live(&format!("{folder}/notes.backup"), "x");
            symlink("/etc/hosts", f.env.home.join(folder).join("hosts")).unwrap();
        }
        let ctx = ctx(&f);
        let warnings = |path: &HomePath| {
            let plan = ctx.plan_track(path, &profile("base")).unwrap();
            plan.warnings().to_vec()
        };
        let deploy = home("~/.config/app/skills/deploy");
        let link = home("~/.config/app/skills/deploy/hosts");
        let outside = TrackWarning::LinkOutsideHome {
            path: link.clone(),
            target: "/etc/hosts".into(),
        };
        let copy = home("~/.config/app/skills/deploy/notes.backup");

        assert_eq!(
            warnings(&deploy),
            [
                TrackWarning::HiddenNames {
                    path: deploy.clone(),
                    files: vec![(copy, "backup copy")],
                },
                outside.clone(),
            ]
        );
        assert_eq!(warnings(&link), [outside]);
    }

    #[test]
    fn an_empty_folder_can_be_opted_in() {
        let f = Fixture::new(
            "version = 1\n[profiles.base]\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.tool\"\ninclude = [\"a\"]\n",
            &["base"],
        );
        f.live(".tool/a", "x");
        fs::create_dir_all(f.env.home.join(".tool/later/deeper")).unwrap();

        ctx(&f)
            .track(&home("~/.tool/later"), &profile("base"))
            .unwrap();

        assert_eq!(entry_of(&f, "~/.tool").include, ["a", "later/"]);
    }

    #[test]
    fn a_newer_recipe_keeps_opt_ins_and_the_users_own_ignores() {
        let f = setup();
        f.live(".tool/settings.json", "{}")
            .live(".tool/skills/a.md", "a")
            .live(".tool/scratch.json", "{}");
        let pinned = r#"
[[entry]]
profile = "base"
target = "~/.tool"
recipe = { name = "tool", version = 1 }
include = ["settings.json", "scratch.json"]
added = ["skills/"]
ignore = ["cache/", "/scratch.json", "!/cache/keep.json"]
"#;
        write(
            &f.repo.join("dotlens.toml"),
            &format!("{}{pinned}", manifest_text(&f)),
        );
        git(&f.repo, &["commit", "-q", "-am", "pin tool v1"]);
        let newer = [Recipe {
            name: "tool".into(),
            version: 2,
            target: ".tool".into(),
            target_linux: None,
            include: strings(&["settings.json", "scratch.json"]),
            ignore: strings(&["state/"]),
            optional: strings(&["skills/"]),
        }];

        let offers = ctx(&f).recipe_offers_from(&newer);

        let [offer] = &offers[..] else {
            panic!("{offers:?}")
        };
        assert_eq!(offer.add_ignore, ["state/"]);
        assert_eq!(
            offer.remove_ignore,
            ["cache/"],
            "the user's own ignore isn't offered away"
        );
        ctx(&f).accept_recipe_offer(offer).unwrap();
        let entry = Manifest::load(&f.repo).unwrap().entries.pop().unwrap();
        assert_eq!(entry.added, ["skills/"]);
        assert_eq!(
            entry.ignore,
            ["state/", "/scratch.json", "!/cache/keep.json"]
        );
    }

    /// Tracks all of `target`, capturing what it adds; what was captured.
    fn track_whole(f: &Fixture, target: &str) -> Result<Vec<String>> {
        let mut ctx = ctx(f);
        let profile = ctx.profile_for(&home(target));
        let plan = ctx.plan_track_whole(&home(target), &profile)?;
        Ok(ctx.apply_track(plan)?.captured)
    }

    fn entry_of(f: &Fixture, target: &str) -> Entry {
        let manifest = Manifest::load(&f.repo).unwrap();
        let found = manifest
            .entries
            .into_iter()
            .find(|e| e.target == home(target));
        found.unwrap_or_else(|| panic!("no entry for {target}"))
    }

    fn claude() -> Fixture {
        let f = Fixture::new("version = 1\n[profiles.base]\n", &["base"]);
        for path in [
            "CLAUDE.md",
            "commands/c.md",
            "other.json",
            "skills/synced/s.md",
        ] {
            f.live(&format!(".claude/{path}"), "x");
        }
        f
    }

    #[test]
    fn all_of_a_recipes_folder_is_tracked_without_the_recipe_but_with_its_ignores() {
        let f = claude();
        assert_eq!(
            track_whole(&f, "~/.claude").unwrap(),
            [
                "base/.claude/CLAUDE.md",
                "base/.claude/commands/c.md",
                "base/.claude/other.json"
            ]
        );
        let entry = entry_of(&f, "~/.claude");
        assert_eq!(entry.recipe, None);
        assert_eq!(entry.include, Vec::<String>::new());
        assert_eq!(entry.ignore, ["skills/synced/"]);
        let subject = git(&f.repo, &["log", "-1", "--format=%s"]);
        assert_eq!(
            subject.trim(),
            "Track all of ~/.claude in base and capture 3 files"
        );
    }

    #[test]
    fn the_rest_of_a_folder_tracked_with_its_recipe_drops_the_recipe() {
        let f = claude();
        let mut c = ctx(&f);
        let plan = c.plan_track(&home("~/.claude"), &profile("base")).unwrap();
        c.apply_track(plan).unwrap();
        c.ignore(&home("~/.claude/commands")).unwrap();
        assert_eq!(
            track_whole(&f, "~/.claude").unwrap(),
            ["base/.claude/other.json"],
            "what's tracked stays as it is, what's ignored stays out"
        );
        let entry = entry_of(&f, "~/.claude");
        assert_eq!((entry.recipe, entry.include), (None, Vec::new()));
        assert_eq!(entry.ignore, ["skills/synced/", "/commands/"]);
        let text = entry_text(&f, "~/.claude");
        assert!(!text.contains("recipe"), "{text}");
        assert!(!text.contains("added"), "{text}");
    }

    #[test]
    fn the_rest_of_a_folder_with_picks_takes_the_whole_folder() {
        let f = Fixture::new("version = 1\n[profiles.base]\n", &["base"]);
        for path in [
            ".tool/config",
            ".tool/deep/one",
            ".tool/deep/two",
            ".tool/other",
        ] {
            f.live(path, "x");
        }
        for pick in ["~/.tool/config", "~/.tool/deep/one"] {
            let mut c = ctx(&f);
            let plan = c.plan_track(&home(pick), &profile("base")).unwrap();
            c.apply_track(plan).unwrap();
        }
        assert_eq!(
            track_whole(&f, "~/.tool/deep").unwrap(),
            ["base/.tool/deep/two"]
        );
        assert_eq!(
            entry_of(&f, "~/.tool").include,
            ["config", "deep/one", "deep/"]
        );
        assert_eq!(track_whole(&f, "~/.tool").unwrap(), ["base/.tool/other"]);
        assert_eq!(entry_of(&f, "~/.tool").include, Vec::<String>::new());
        assert!(
            matches!(track_whole(&f, "~/.tool"), Err(Error::AlreadyTracked(_))),
            "nothing left to track"
        );
    }

    #[test]
    fn the_rest_of_a_folder_tracked_whole_is_its_new_files() {
        let f = Fixture::new("version = 1\n[profiles.base]\n", &["base"]);
        f.live(".tool/a", "x");
        track_whole(&f, "~/.tool").unwrap();
        let before = entry_text(&f, "~/.tool");
        f.live(".tool/sub/new", "x");
        assert_eq!(track_whole(&f, "~/.tool").unwrap(), ["base/.tool/sub/new"]);
        assert_eq!(entry_text(&f, "~/.tool"), before, "nothing to change there");
        f.live(".tool/sub/newer", "x");
        assert_eq!(
            track_whole(&f, "~/.tool/sub").unwrap(),
            ["base/.tool/sub/newer"]
        );
        assert_eq!(entry_text(&f, "~/.tool"), before);
    }

    #[test]
    fn new_files_of_a_folder_chosen_whole_are_captured_whatever_capture_on_track_says() {
        let f = Fixture::new("version = 1\n[profiles.base]\n", &["base"]);
        f.live(".tool/a", "x");
        track_whole(&f, "~/.tool").unwrap();
        f.live(".tool/new", "x");
        let mut ctx = ctx(&f);
        ctx.config.capture_on_track = false;
        let planned = ctx
            .plan_choices(
                &[Track::whole(home("~/.tool"), profile("base"))],
                &[],
                &[],
                &[],
            )
            .unwrap();
        assert_eq!(
            planned.view.items.len(),
            1,
            "it waits in Capture already: saving is what captures it"
        );
        ctx.apply_capture(planned.plan).unwrap();
    }

    #[test]
    fn choosing_an_entry_captures_its_new_files_and_leaves_its_lists_alone() {
        let manifest = "version = 1\n[profiles.base]\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.tool\"\nignore = [\"/out\"]\n";
        for capture_on_track in [true, false] {
            let f = Fixture::new(manifest, &["base"]);
            f.live(".tool/a", "x").live(".tool/out", "x");
            f.live(".other", "x");
            let mut ctx = ctx(&f);
            ctx.config.capture_on_track = capture_on_track;

            let entry = Track::new(home("~/.tool"), profile("base"));
            let planned = ctx.plan_choices(&[entry], &[], &[], &[]).unwrap();
            let outcome = ctx.apply_capture(planned.plan).unwrap();

            assert_eq!(outcome.captured, ["base/.tool/a"]);
            assert_eq!(
                fs::read_to_string(f.repo.join("dotlens.toml")).unwrap(),
                manifest
            );
        }
    }

    #[test]
    fn choosing_a_file_tracked_already_is_refused_unless_its_folder_is_chosen_too() {
        let f = Fixture::new("version = 1\n[profiles.base]\n", &["base"]);
        f.live(".tool/a", "x");
        track_whole(&f, "~/.tool").unwrap();
        let ctx = ctx(&f);
        let file = Track::new(home("~/.tool/a"), profile("base"));

        let err = ctx
            .plan_choices(std::slice::from_ref(&file), &[], &[], &[])
            .unwrap_err();

        assert!(matches!(err, Error::AlreadyTracked(_)), "{err:?}");
        let folder = Track::whole(home("~/.tool"), profile("base"));
        assert!(ctx.plan_choices(&[folder, file], &[], &[], &[]).is_ok());
    }

    #[test]
    fn a_folder_ignored_but_for_one_file_can_be_tracked_whole_or_stopped() {
        let manifest = "version = 1\n[profiles.base]\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.tool\"\nignore = [\"/keep/\", \"!/keep/one\"]\n";
        let fixture = || {
            let f = Fixture::new(manifest, &["base"]);
            f.live(".tool/a", "x").live(".tool/keep/one", "x");
            f.live(".tool/keep/two", "x");
            f.snapshot("base/.tool/a", "x")
                .snapshot("base/.tool/keep/one", "x");
            f
        };
        let f = fixture();
        assert_eq!(
            track_whole(&f, "~/.tool/keep").unwrap(),
            ["base/.tool/keep/two"]
        );
        let f = fixture();
        let stopped = ctx(&f).ignore(&home("~/.tool/keep")).unwrap();
        assert_eq!(stopped.removed, [home("~/.tool/keep/one")]);
        assert_eq!(entry_of(&f, "~/.tool").ignore, ["/keep/"]);
        assert!(!f.status().contains_key(".tool/keep/one"));
    }

    #[test]
    fn stopping_a_folder_drops_the_picks_in_it() {
        let picked = |include: &str| {
            let f = Fixture::new(
                &format!(
                    "version = 1\n[profiles.base]\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.tool\"\ninclude = {include}\n"
                ),
                &["base"],
            );
            for path in ["config", "deep/one", "deep/two"] {
                f.live(&format!(".tool/{path}"), "x")
                    .snapshot(&format!("base/.tool/{path}"), "x");
            }
            f
        };
        let f = picked("[\"config\", \"deep/one\", \"deep/\"]");
        ctx(&f).ignore(&home("~/.tool/deep")).unwrap();
        let entry = entry_of(&f, "~/.tool");
        assert_eq!(
            (entry.include, entry.ignore),
            (vec!["config".into()], vec![])
        );

        let f = picked("[\"deep/one\"]");
        ctx(&f).ignore(&home("~/.tool/deep")).unwrap();
        let manifest = Manifest::load(&f.repo).unwrap();
        assert_eq!(
            manifest.entries,
            [],
            "the last pick takes the entry with it"
        );
    }

    #[test]
    fn tracking_the_rest_warns_only_about_what_it_adds() {
        let f = Fixture::new("version = 1\n[profiles.base]\n", &["base"]);
        f.live(".tool/old.sh", "x").live(".tool/new.sh", "x");
        let mut c = ctx(&f);
        let plan = c
            .plan_track(&home("~/.tool/old.sh"), &profile("base"))
            .unwrap();
        c.apply_track(plan).unwrap();
        let plan = c
            .plan_track_whole(&home("~/.tool"), &profile("base"))
            .unwrap();
        assert_eq!(
            plan.warnings(),
            [TrackWarning::Scripts {
                path: home("~/.tool"),
                scripts: vec![home("~/.tool/new.sh")]
            }]
        );
    }

    #[test]
    fn the_profile_of_a_tracked_folder_is_its_own() {
        let f = Fixture::new(
            "version = 1\n[profiles.base]\n[profiles.work]\n[[entry]]\nprofile = \"work\"\ntarget = \"~/.tool\"\ninclude = [\"a\"]\n",
            &["base", "work"],
        );
        f.live(".tool/a", "x").snapshot("work/.tool/a", "x");
        f.live(".tool/b", "x");
        assert_eq!(ctx(&f).profile_for(&home("~/.tool")), profile("work"));
        assert_eq!(track_whole(&f, "~/.tool").unwrap(), ["work/.tool/b"]);
    }

    #[test]
    fn a_folder_holding_others_tracked_on_their_own_cant_be_tracked_whole() {
        let f = pi_tracked();
        f.live(".pi/other", "x");
        let err = track_whole(&f, "~/.pi").unwrap_err();
        assert!(matches!(err, Error::InvalidManifest { .. }), "{err:?}");
    }

    // Each write replaces an entry's whole lists, so one made from lists read before would drop
    // what the other run added.
    #[test]
    fn a_write_from_a_manifest_another_run_changed_is_refused_until_its_read_again() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live(".config/app/x", "x").live(".config/app/y", "y");
        let (x, y) = (home("~/.config/app/x"), home("~/.config/app/y"));
        let mut open = ctx(&f);
        ctx(&f).ignore(&x).unwrap();

        let refused = [
            open.ignore(&y).map(|_| ()),
            open.plan_choices(&[], &[], std::slice::from_ref(&y), &[])
                .map(|_| ()),
            open.plan_capture_and_ignore(&[], std::slice::from_ref(&y))
                .map(|_| ()),
            open.plan_track(&home("~/.config/app/x"), &profile("base"))
                .map(|_| ()),
            open.plan_untrack(&home("~/.config/app")).map(|_| ()),
        ];

        for (at, refused) in refused.iter().enumerate() {
            assert!(
                matches!(refused, Err(Error::ManifestChanged(_))),
                "{at}: {refused:?}"
            );
        }
        open.refresh().unwrap();
        open.ignore(&y).unwrap();
        assert_eq!(entry_of(&f, "~/.config/app").ignore, ["/x", "/y"]);
    }

    /// A fixture whose data repo is at `~/code/dotfiles`.
    fn with_the_repo_in_home() -> Fixture {
        let mut f = Fixture::new("version = 1\n[profiles.base]\n", &["base"]);
        let inside = f.env.home.join("code/dotfiles");
        fs::create_dir_all(inside.parent().unwrap()).unwrap();
        fs::rename(&f.repo, &inside).unwrap();
        let mut config = crate::MachineConfig::load(&f.env).unwrap();
        config.repo = crate::RepoPath::try_from("~/code/dotfiles".to_string()).unwrap();
        config.save(&f.env).unwrap();
        f.repo = inside;
        f
    }

    // Each capture would add a copy of the repo to the repo.
    #[test]
    fn the_data_repo_a_folder_that_holds_it_and_a_file_in_it_cant_be_tracked() {
        let f = with_the_repo_in_home();
        f.live("code/other/a", "x").live("code/dotfiles-old/a", "x");
        let ctx = ctx(&f);
        for path in ["~/code/dotfiles", "~/code", "~/code/dotfiles/dotlens.toml"] {
            for track in [
                Track::new(home(path), profile("base")),
                Track::whole(home(path), profile("base")),
            ] {
                let refused = ctx.plan_choices(&[track], &[], &[], &[]).map(|_| ());
                assert!(
                    matches!(&refused, Err(Error::HoldsDataRepo { path: named, .. }) if *named == home(path)),
                    "{path}: {refused:?}"
                );
            }
        }
        for path in ["~/code/other", "~/code/dotfiles-old"] {
            assert!(
                ctx.plan_track(&home(path), &profile("base")).is_ok(),
                "{path}"
            );
        }
    }

    // A link is tracked as a link: what it goes to isn't copied.
    #[test]
    fn a_link_to_the_data_repo_can_be_tracked() {
        let f = with_the_repo_in_home();
        symlink("code/dotfiles", f.env.home.join(".dots")).unwrap();

        let outcome = ctx(&f).track(&home("~/.dots"), &profile("base")).unwrap();

        assert_eq!(outcome.entry.target, home("~/.dots"));
        assert_eq!(f.status().len(), 1);
    }

    #[test]
    fn a_data_repo_reached_through_a_link_is_still_recognized() {
        let f = with_the_repo_in_home();
        symlink("code", f.env.home.join("link")).unwrap();
        let mut config = crate::MachineConfig::load(&f.env).unwrap();
        config.repo = crate::RepoPath::try_from("~/link/dotfiles".to_string()).unwrap();
        config.save(&f.env).unwrap();

        let refused = ctx(&f).plan_track(&home("~/code"), &profile("base"));

        assert!(matches!(refused, Err(Error::HoldsDataRepo { .. })));
    }
}
