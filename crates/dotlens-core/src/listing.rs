//! The home folder as a frontend's tree shows it: one folder at a time, each path with what's
//! true of it now. Reads names, types, sizes and modes, and a file's first two bytes (a `#!`),
//! never more; never goes into folders that aren't config: non-dot folders are listed only on
//! the way to something tracked or a recipe's folder, and links are never followed.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use ignore::gitignore::Gitignore;
use serde::Serialize;
use walkdir::WalkDir;

use crate::context::Context;
use crate::diff::BINARY_CHECK_BYTES;
use crate::links::repo_link;
use crate::manifest::Entry;
use crate::paths::HomePath;
use crate::recipes::{recipe_for, recipes};
use crate::rules::{HiddenNames, Rules, TOOLCHAINS, anchor, compile};
use crate::scripts::is_script;
use crate::secrets::mask_lines;
use crate::track::Track;
use crate::{Error, Result};

/// What's in one folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Listing {
    /// The listed paths the built-in lists don't leave out.
    pub count: usize,
    /// By name, ignoring case.
    pub nodes: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Node {
    pub path: HomePath,
    pub kind: NodeKind,
    pub status: NodeStatus,
    /// What `dotlens.toml`'s lists do with the path: what can be chosen for it depends on it.
    pub membership: Membership,
    /// The tracked folder the path is inside, when it's inside one.
    pub entry: Option<HomePath>,
    /// The built-in recipe whose folder this is: dotlens has recommendations for it, used or
    /// not.
    pub recipe: Option<String>,
    /// On the list, or among the offered folders, of the recipe for the folder it's in.
    pub recommended: bool,
    /// Hidden until the frontend shows everything: what the built-in lists leave out, at any
    /// depth; and, when not tracked, toolchain folders at home's top and names that are never
    /// config by intent (backup copies, macOS's own files).
    pub hidden: bool,
    /// Why a path that isn't left out is hidden: "toolchain", or a hidden name's group ("backup
    /// copy", "macOS file").
    pub why_hidden: Option<String>,
    /// A file that's a script (see [`Context::scripts_in`] for a folder's).
    pub script: bool,
    /// Why a file that isn't tracked can't be: its size is over the limit.
    pub too_large: Option<TooLarge>,
    /// Where a link points.
    pub link_to: Option<String>,
    /// The other git repo a link that isn't tracked leads into, `~/` for home: tracking it here is
    /// refused; see [`Context::plan_track_links`].
    pub leads_into: Option<String>,
    /// A folder with files left to track. With some tracked: any that tracking all of it would
    /// take, not what the user ignores in it, nor files too large. With none: new files the
    /// lists take already.
    pub rest: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    File,
    Folder,
    /// Listed, never followed.
    Link,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct TooLarge {
    pub bytes: u64,
    pub limit: u64,
}

/// What's true of a path now; how it came to be so isn't said. For a folder, of the files in
/// it: what the built-in lists leave out doesn't count, since it can't be tracked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NodeStatus {
    /// Captured. A folder: every file in it is.
    Tracked,
    /// A folder with some of its files tracked, not all.
    HasTracked,
    /// A file its folder's lists take, not captured yet.
    New,
    /// Left out by an entry's `ignore` list, the user's choice. A folder: every file in it is.
    Ignored,
    /// Left out by a built-in list; never tracked. `label` says what it is: "secret".
    LeftOut {
        label: String,
    },
    NotTracked,
}

/// What `dotlens.toml`'s lists do with a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Membership {
    /// An entry's target.
    Entry,
    /// Inside a tracked folder, and its lists take it.
    Taken,
    /// A folder the lists take something in, but not itself.
    HoldsTaken,
    /// Left out by its tracked folder's `ignore` list.
    Ignored,
    /// No list names it, or a built-in one leaves it out.
    Outside,
}

/// What a folder holds that's worth naming beside it: at any depth, a folder standing for its
/// files when one word says it all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inside {
    /// What's tracked, then new, then ignored, then neither but worth knowing: a recommendation
    /// not taken, a file too large to track, a script at the folder's top.
    pub nodes: Vec<Node>,
    /// In an ignored folder with something tracked in it: how many paths beside that are
    /// ignored, instead of each.
    pub ignored: Vec<(HomePath, usize)>,
    /// What tracking the folder takes, when that isn't every file in it: a recipe's list, or
    /// all but what an ignore list leaves out.
    pub takes: Option<Takes>,
    /// What tracking all of it takes that isn't tracked already, when that's a choice of its
    /// own: a recipe's folder, or one with a [`Node::rest`]. See [`Track::whole`].
    pub whole: Option<Takes>,
}

/// What tracking a folder adds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Takes {
    /// A folder standing for its files when every one is added.
    pub nodes: Vec<Node>,
    /// How many files that is.
    pub files: usize,
}

/// What a file holds, for looking at it before choosing what to do with it. Never written
/// anywhere; secrets are masked as in diffs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Preview {
    /// Each line, secrets masked; `masked` lines had one.
    Text { lines: Vec<String>, masked: usize },
    /// Over the size dotlens tracks: not read.
    TooLarge { bytes: u64, limit: u64 },
    /// Not text: a NUL byte near the start, or not UTF-8.
    Binary,
    /// A built-in list leaves it out: not read.
    LeftOut { label: String },
    /// A link, never followed.
    Link { target: String },
}

/// One batch of a search's matches: those found in one folder read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Matches to show, hidden names among them (a frontend mutes those).
    pub nodes: Vec<Node>,
    /// Matches a built-in list leaves out, not shown unless showing everything.
    pub left_out: usize,
}

/// How a search ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchEnd {
    /// Paths looked at.
    pub walked: usize,
    /// It stopped at [`SEARCH_CAP`] paths, before reading everything.
    pub capped: bool,
}

/// Paths a search looks at before it stops: enough for any config, few enough to stay quick.
pub const SEARCH_CAP: usize = 50_000;

/// What the tree lists and searches, read once from the manifest and the built-in lists: owned,
/// so a search can run away from the screen.
pub struct Lister {
    home: PathBuf,
    repo: PathBuf,
    /// The files synced on this machine before, by path in the data repo.
    synced: BTreeSet<String>,
    /// The largest file a capture takes.
    limit: u64,
    entries: Vec<Entry>,
    /// Each recipe's folder, with the recipe's name and what it recommends there.
    recipe_folders: Vec<(HomePath, String, Gitignore)>,
    /// What makes a non-dot folder worth listing: something tracked, or a recipe's folder that
    /// exists here.
    anchors: Vec<HomePath>,
    home_rules: Rules,
    hidden_names: HiddenNames,
    /// Each folder entry's rules, by target; `None` when its patterns don't compile: listing
    /// inside it says why.
    entry_rules: Vec<(HomePath, Option<Rules>)>,
}

/// What the lists say about one path.
struct Judged<'a> {
    membership: Membership,
    /// The entry that's the path or holds it.
    entry: Option<&'a Entry>,
    /// The label of the built-in list that leaves it out.
    left_out: Option<&'static str>,
}

/// What a walk of a folder saw besides what's tracked.
#[derive(Default)]
struct Seen {
    ignored: bool,
    /// Something neither tracked nor ignored.
    other: bool,
    /// One that makes a [`Node::rest`].
    rest: bool,
}

impl Context {
    /// Reads what [`Lister`] needs once, for listing folders one after another or searching.
    pub fn lister(&self) -> Result<Lister> {
        let home = &self.env.home;
        let entries: Vec<Entry> = self
            .manifest
            .entries
            .iter()
            .filter(|entry| self.config.profiles.contains(&entry.profile))
            .cloned()
            .collect();
        let mut recipe_folders = Vec::new();
        for recipe in recipes() {
            for target in std::iter::once(&recipe.target).chain(&recipe.target_linux) {
                let Ok(target) = HomePath::try_from(format!("~/{target}")) else {
                    continue;
                };
                let recommended: Vec<String> = recipe
                    .include
                    .iter()
                    .chain(&recipe.optional)
                    .map(|pattern| anchor(pattern))
                    .collect();
                let recommended: Vec<&str> = recommended.iter().map(String::as_str).collect();
                let matcher = compile(&target.under(home), &recommended)?;
                recipe_folders.push((target, recipe.name.clone(), matcher));
            }
        }
        let anchors: Vec<HomePath> = entries
            .iter()
            .map(|entry| entry.target.clone())
            .chain(
                recipe_folders
                    .iter()
                    .map(|(target, ..)| target.clone())
                    .filter(|target| target.under(home).exists()),
            )
            .collect();
        // Only a folder can hold what's listed.
        let entry_rules = entries
            .iter()
            .filter(|entry| entry.target.under(home).is_dir())
            .map(|entry| {
                (
                    entry.target.clone(),
                    Rules::for_entry(entry, home, true).ok(),
                )
            })
            .collect();
        Ok(Lister {
            home: home.clone(),
            repo: self.repo.clone(),
            synced: self.state.entries.keys().cloned().collect(),
            limit: self.capture_limit(),
            home_rules: Rules::for_home(home)?,
            hidden_names: HiddenNames::new(home)?,
            entries,
            recipe_folders,
            anchors,
            entry_rules,
        })
    }

    /// What the file at `path` holds, as the tree lists it: what a built-in list leaves out
    /// and files over the size dotlens tracks aren't read. Only paths the tree lists.
    pub fn preview(&self, path: &HomePath) -> Result<Preview> {
        let listing = self.lister()?.read(path.parent().as_ref())?;
        let node = listing
            .nodes
            .into_iter()
            .find(|node| node.path == *path)
            .ok_or_else(|| Error::TargetMissing(path.clone()))?;
        let live = path.under(&self.env.home);
        let read_error = |source| Error::Read {
            path: live.clone(),
            source,
        };
        if let NodeStatus::LeftOut { label } = node.status {
            return Ok(Preview::LeftOut { label });
        }
        if node.kind == NodeKind::Link {
            let target = fs::read_link(&live).map_err(read_error)?;
            return Ok(Preview::Link {
                target: target.display().to_string(),
            });
        }
        let bytes = fs::metadata(&live).map_err(read_error)?.len();
        let limit = self.capture_limit();
        if bytes > limit {
            return Ok(Preview::TooLarge { bytes, limit });
        }
        let content = fs::read(&live).map_err(read_error)?;
        let head = &content[..content.len().min(BINARY_CHECK_BYTES)];
        match std::str::from_utf8(&content) {
            Ok(text) if !head.contains(&0) => {
                let lines = mask_lines(text);
                let masked = lines
                    .iter()
                    .zip(text.lines())
                    .filter(|(shown, line)| shown != line)
                    .count();
                Ok(Preview::Text { lines, masked })
            }
            _ => Ok(Preview::Binary),
        }
    }

    /// The paths in `dir` (home itself when `None`) as the tree lists them; see
    /// [`Lister::list`].
    pub fn list_home(&self, dir: Option<&HomePath>) -> Result<Listing> {
        self.lister()?.list(dir)
    }

    /// What the folder `dir` holds that's worth naming beside it, and what tracking it takes.
    pub fn inside(&self, dir: &HomePath) -> Result<Inside> {
        let lister = self.lister()?;
        let mut inside = Inside::default();
        lister.gather(dir, true, &mut inside)?;
        let group = |node: &Node| match node.status {
            NodeStatus::Tracked | NodeStatus::HasTracked => 0,
            NodeStatus::New => 1,
            NodeStatus::Ignored => 2,
            _ => 3,
        };
        inside.nodes.sort_by_key(group);
        inside.takes = self.takes(&lister, dir)?;
        inside.whole = self.takes_whole(&lister, dir)?;
        Ok(inside)
    }

    /// What tracking all of `dir` adds, when that's a choice of its own; see [`Inside::whole`].
    fn takes_whole(&self, lister: &Lister, dir: &HomePath) -> Result<Option<Takes>> {
        let judged = lister.judge(dir, true)?;
        let recipe = judged.entry.is_none()
            && judged.membership == Membership::Outside
            && judged.left_out.is_none()
            && recipe_for(dir).is_some();
        if !recipe && !lister.folder_status(dir, judged.membership).1 {
            return Ok(None);
        }
        let track = [Track::whole(dir.clone(), self.profile_for(dir))];
        // What can't be tracked says why when it's chosen.
        let Ok(after) = self.after(&track, &[], &[], false) else {
            return Ok(None);
        };
        let (takes, _) = after.ctx.lister()?.added(lister, dir)?;
        Ok(Some(takes))
    }

    /// What tracking `dir` takes, when it isn't every file in it.
    fn takes(&self, lister: &Lister, dir: &HomePath) -> Result<Option<Takes>> {
        let judged = lister.judge(dir, true)?;
        let choosable = matches!(
            judged.membership,
            Membership::Outside | Membership::Ignored | Membership::HoldsTaken
        );
        // An entry with nothing captured yet: its new files.
        let choosable = choosable
            || (judged.membership == Membership::Entry
                && lister.folder_status(dir, Membership::Entry).0 == NodeStatus::NotTracked);
        if judged.left_out.is_some() || !choosable {
            return Ok(None);
        }
        // What can't be tracked says why when it's chosen.
        let track = [Track::new(dir.clone(), self.profile_for(dir))];
        let Ok(after) = self.after(&track, &[], &[], false) else {
            return Ok(None);
        };
        let entries = &after.ctx.manifest.entries;
        let whole = entries.iter().any(|entry| {
            let takes_it =
                entry.target.contains(dir) || (entry.target == *dir && entry.include.is_empty());
            takes_it && entry.ignore.is_empty()
        });
        if whole {
            return Ok(None);
        }
        let (takes, all) = after.ctx.lister()?.added(lister, dir)?;
        Ok((!all).then_some(takes))
    }
}

impl Lister {
    /// The paths in `dir` (home itself when `None`) as the tree lists them. At home's top: every
    /// dot entry, and non-dot folders leading to something tracked or to a recipe's folder.
    /// Below a dot folder, a tracked path or a recipe's folder: everything. Elsewhere: only the
    /// way to those.
    pub fn list(&self, dir: Option<&HomePath>) -> Result<Listing> {
        let mut listing = self.read(dir)?;
        for node in &mut listing.nodes {
            self.finish(node);
        }
        Ok(listing)
    }

    /// Everything below `path` is listed: a dot folder, a tracked path or a recipe's folder.
    fn free(&self, path: &HomePath) -> bool {
        path.relative().starts_with('.')
            || self
                .anchors
                .iter()
                .any(|anchor| anchor == path || anchor.contains(path))
    }

    /// [`Lister::list`] by names and types alone: a path the built-in lists leave out says so,
    /// and any other is `NotTracked` until [`Lister::finish`] looks at it.
    fn read(&self, dir: Option<&HomePath>) -> Result<Listing> {
        let home = &self.home;
        let folder = dir.map_or_else(|| home.clone(), |dir| dir.under(home));
        let leads_to = |path: &HomePath| {
            self.anchors
                .iter()
                .any(|anchor| anchor == path || path.contains(anchor))
        };
        let list_all = dir.is_some_and(|dir| self.free(dir));

        let read = match fs::read_dir(&folder) {
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::NotFound && dir.is_some() => {
                return Err(Error::TargetMissing(dir.cloned().expect("checked")));
            }
            Err(source) => {
                return Err(Error::Read {
                    path: folder,
                    source,
                });
            }
        };
        let mut nodes = Vec::new();
        for child in read {
            let child = child.map_err(|source| Error::Read {
                path: folder.clone(),
                source,
            })?;
            let Some(name) = child.file_name().to_str().map(String::from) else {
                continue;
            };
            let Some(path) = child_path(dir, &name) else {
                continue;
            };
            let visible = match dir {
                None => name.starts_with('.') || leads_to(&path),
                Some(_) => list_all || leads_to(&path),
            };
            if !visible {
                continue;
            }
            let file_type = child.file_type().map_err(|source| Error::Read {
                path: child.path(),
                source,
            })?;
            let kind = if file_type.is_symlink() {
                NodeKind::Link
            } else if file_type.is_dir() {
                NodeKind::Folder
            } else {
                NodeKind::File
            };
            let is_dir = kind == NodeKind::Folder;
            let live = path.under(home);
            let Judged {
                membership,
                entry,
                left_out,
            } = self.judge(&path, is_dir)?;
            let entry = entry
                .map(|entry| entry.target.clone())
                .filter(|target| *target != path);
            let status = match left_out {
                Some(label) => NodeStatus::LeftOut {
                    label: label.to_string(),
                },
                None => NodeStatus::NotTracked,
            };
            let unnamed = membership == Membership::Outside && left_out.is_none();
            let why_hidden = if !unnamed {
                None
            } else if dir.is_none() && TOOLCHAINS.contains(&name.as_str()) {
                Some("toolchain".to_string())
            } else {
                self.hidden_names.why(&live, is_dir).map(String::from)
            };
            let recipe = self
                .recipe_folders
                .iter()
                .find(|(target, ..)| *target == path)
                .map(|(_, name, _)| name.clone());
            let recommended = left_out.is_none()
                && self.recipe_folders.iter().any(|(target, _, recommended)| {
                    target.contains(&path) && {
                        let inside = &path.relative()[target.relative().len() + 1..];
                        recommended.matched(inside, is_dir).is_ignore()
                    }
                });
            nodes.push(Node {
                path,
                kind,
                hidden: why_hidden.is_some() || left_out.is_some(),
                status,
                membership,
                entry,
                recipe,
                recommended,
                why_hidden,
                script: false,
                too_large: None,
                link_to: None,
                leads_into: None,
                rest: false,
            });
        }
        nodes.sort_by_key(|node| {
            let name = node.path.relative().rsplit('/').next().unwrap_or_default();
            (name.to_lowercase(), name.to_string())
        });
        let count = nodes
            .iter()
            .filter(|node| !matches!(node.status, NodeStatus::LeftOut { .. }))
            .count();
        Ok(Listing { count, nodes })
    }

    /// What the lists say about `path`, which is on this machine.
    fn judge(&self, path: &HomePath, is_dir: bool) -> Result<Judged<'_>> {
        let live = path.under(&self.home);
        if let Some(entry) = self.entries.iter().find(|entry| entry.target == *path) {
            return Ok(Judged {
                membership: Membership::Entry,
                entry: Some(entry),
                left_out: None,
            });
        }
        let Some(entry) = self
            .entries
            .iter()
            .find(|entry| entry.target.contains(path))
        else {
            let holds = self
                .entries
                .iter()
                .any(|entry| path.contains(&entry.target));
            let left_out = if holds {
                None
            } else {
                self.home_rules.built_in_label(&live, is_dir)
            };
            return Ok(Judged {
                membership: if holds {
                    Membership::HoldsTaken
                } else {
                    Membership::Outside
                },
                entry: None,
                left_out,
            });
        };
        let compiled;
        let found = self
            .entry_rules
            .iter()
            .find(|(target, _)| *target == entry.target);
        let rules = match found {
            Some((_, Some(rules))) => rules,
            // Its patterns didn't compile: compiling them again returns why.
            _ => {
                compiled = Rules::for_entry(entry, &self.home, true)?;
                &compiled
            }
        };
        if let Some(label) = rules.built_in_label(&live, is_dir) {
            return Ok(Judged {
                membership: Membership::Outside,
                entry: Some(entry),
                left_out: Some(label),
            });
        }
        let below = format!("{}/", &path.relative()[entry.target.relative().len() + 1..]);
        let holds = || {
            is_dir
                && entry
                    .include
                    .iter()
                    .chain(&entry.added)
                    .any(|pattern| pattern.trim_start_matches('/').starts_with(&below))
        };
        let membership = if rules.ignored_by_entry(&live, is_dir) {
            Membership::Ignored
        } else if rules.includes_path(&live, is_dir) {
            Membership::Taken
        } else if holds() {
            Membership::HoldsTaken
        } else {
            Membership::Outside
        };
        Ok(Judged {
            membership,
            entry: Some(entry),
            left_out: None,
        })
    }

    /// What the lists do with `path`; what a built-in list leaves out is outside them all.
    pub(crate) fn membership(&self, path: &HomePath, is_dir: bool) -> Result<Membership> {
        Ok(self.judge(path, is_dir)?.membership)
    }

    /// Fills in what [`Lister::read`] leaves for later: the status, and what a file is.
    fn finish(&self, node: &mut Node) {
        if matches!(node.status, NodeStatus::LeftOut { .. }) {
            return;
        }
        let live = node.path.under(&self.home);
        (node.status, node.rest) = match node.kind {
            NodeKind::Folder => self.folder_status(&node.path, node.membership),
            NodeKind::File | NodeKind::Link => {
                let status = self.file_status(&node.path, node.membership, node.entry.as_ref());
                (status, false)
            }
        };
        match node.kind {
            NodeKind::File => {
                node.script = is_script(&live);
                if node.status != NodeStatus::Tracked
                    && let Some(too_large) = self.too_large(&live)
                {
                    node.too_large = Some(too_large);
                    // It can't be captured, so it isn't waiting to be.
                    if node.status == NodeStatus::New {
                        node.status = NodeStatus::NotTracked;
                    }
                }
            }
            NodeKind::Link => {
                node.link_to = fs::read_link(&live)
                    .ok()
                    .map(|target| target.display().to_string());
                if node.status != NodeStatus::Tracked {
                    let into = repo_link(&self.home, &self.repo, &live);
                    node.leads_into = into.map(|(_, repo)| repo);
                    // As for a file that's too large.
                    if node.leads_into.is_some() && node.status == NodeStatus::New {
                        node.status = NodeStatus::NotTracked;
                    }
                }
            }
            NodeKind::Folder => {}
        }
    }

    fn too_large(&self, live: &Path) -> Option<TooLarge> {
        let bytes = fs::symlink_metadata(live).ok()?.len();
        (bytes > self.limit).then_some(TooLarge {
            bytes,
            limit: self.limit,
        })
    }

    fn file_status(
        &self,
        path: &HomePath,
        membership: Membership,
        entry: Option<&HomePath>,
    ) -> NodeStatus {
        match membership {
            Membership::Entry | Membership::Taken => {
                let target = entry.unwrap_or(path);
                let captured = self
                    .entries
                    .iter()
                    .find(|entry| entry.target == *target)
                    .is_some_and(|entry| self.captured(entry, path));
                if captured {
                    NodeStatus::Tracked
                } else {
                    NodeStatus::New
                }
            }
            Membership::Ignored => NodeStatus::Ignored,
            Membership::HoldsTaken | Membership::Outside => NodeStatus::NotTracked,
        }
    }

    /// The data repo has the file, or had it when this machine last synced (another machine
    /// deleted it since): it isn't new here.
    fn captured(&self, entry: &Entry, path: &HomePath) -> bool {
        let repo_path = format!("{}/{}", entry.profile, path.relative());
        self.synced.contains(&repo_path) || fs::symlink_metadata(self.repo.join(&repo_path)).is_ok()
    }

    /// A folder's one word, from the files in it, and whether it has a [`Node::rest`]. The data
    /// repo says whether any is tracked; the others take a walk, which stops at the first that
    /// settles it.
    fn folder_status(&self, dir: &HomePath, membership: Membership) -> (NodeStatus, bool) {
        let in_entry = self.entries.iter().any(|entry| entry.target.contains(dir));
        if membership == Membership::Outside && !in_entry {
            return (NodeStatus::NotTracked, false);
        }
        let tracked = self.holds_tracked(dir);
        // Only the way through such a folder is listed, so the rest of it isn't looked at.
        if !self.free(dir) {
            let status = if tracked {
                NodeStatus::HasTracked
            } else {
                NodeStatus::NotTracked
            };
            return (status, false);
        }
        let mut seen = Seen::default();
        let listed = matches!(membership, Membership::Entry | Membership::Taken);
        let may_have_rest = tracked || listed;
        self.look(dir, tracked, may_have_rest, &mut seen);
        // Tracking a folder ignored itself takes that back; one holding whole entries can't be
        // tracked.
        let rest = seen.rest || (seen.ignored && membership == Membership::Ignored);
        let rest = may_have_rest && rest && (in_entry || membership == Membership::Entry);
        let status = match (tracked, seen.ignored, seen.other) {
            (true, false, false) => NodeStatus::Tracked,
            (true, ..) => NodeStatus::HasTracked,
            (false, true, false) => NodeStatus::Ignored,
            // Nothing in it to go by.
            (false, false, false) if membership == Membership::Ignored => NodeStatus::Ignored,
            _ => NodeStatus::NotTracked,
        };
        (status, rest)
    }

    /// Some file at or below `dir` is tracked and on this machine: read from the data repo,
    /// where there's little else.
    fn holds_tracked(&self, dir: &HomePath) -> bool {
        self.entries.iter().any(|entry| {
            let within = if entry.target == *dir || entry.target.contains(dir) {
                dir
            } else if dir.contains(&entry.target) {
                &entry.target
            } else {
                return false;
            };
            let profile = self.repo.join(entry.profile.as_str());
            let tracked_here = |relative: &str| {
                HomePath::try_from(format!("~/{relative}")).is_ok_and(|path| {
                    let is_file = fs::symlink_metadata(path.under(&self.home))
                        .is_ok_and(|metadata| !metadata.is_dir());
                    let taken = |judged: Judged| {
                        judged.left_out.is_none()
                            && matches!(judged.membership, Membership::Entry | Membership::Taken)
                    };
                    is_file && self.judge(&path, false).is_ok_and(taken)
                })
            };
            let in_repo = WalkDir::new(profile.join(within.relative()))
                .into_iter()
                .filter_map(|dent| dent.ok())
                .filter(|dent| !dent.file_type().is_dir())
                .any(|dent| {
                    let relative = dent.path().strip_prefix(&profile).ok();
                    relative.and_then(Path::to_str).is_some_and(tracked_here)
                });
            let prefix = format!("{}/", entry.profile);
            in_repo
                || self
                    .synced
                    .iter()
                    .filter_map(|repo_path| repo_path.strip_prefix(&prefix))
                    .filter(|relative| {
                        *relative == within.relative()
                            || relative.starts_with(&format!("{}/", within.relative()))
                    })
                    .any(tracked_here)
        })
    }

    /// Looks through the files in `dir` for one that isn't tracked, files before folders. When
    /// the folder `may_have_rest`, one that makes it settles it: any that could be tracked, or
    /// with nothing `tracked`, a new one. Else any that isn't ignored settles it.
    fn look(&self, dir: &HomePath, tracked: bool, may_have_rest: bool, seen: &mut Seen) {
        // What can't be read can't be said to be tracked.
        let Ok(read) = fs::read_dir(dir.under(&self.home)) else {
            seen.other = true;
            return;
        };
        let settled = |seen: &Seen| {
            if may_have_rest { seen.rest } else { seen.other }
        };
        let mut folders = Vec::new();
        for child in read {
            let path = child.ok().and_then(|child| {
                let is_dir = child.file_type().ok()?.is_dir();
                Some((child_path(Some(dir), child.file_name().to_str()?)?, is_dir))
            });
            let Some((path, is_dir)) = path else {
                seen.other = true;
                return;
            };
            let Ok(judged) = self.judge(&path, is_dir) else {
                seen.other = true;
                return;
            };
            if judged.left_out.is_some() {
                continue;
            }
            if is_dir {
                folders.push(path);
                continue;
            }
            let entry = judged.entry.map(|entry| &entry.target);
            match self.file_status(&path, judged.membership, entry) {
                NodeStatus::Tracked => {}
                NodeStatus::Ignored => seen.ignored = true,
                status => {
                    seen.other = true;
                    let live = path.under(&self.home);
                    let counts = may_have_rest && (tracked || status == NodeStatus::New);
                    seen.rest |= counts
                        && self.too_large(&live).is_none()
                        && repo_link(&self.home, &self.repo, &live).is_none();
                }
            }
            if settled(seen) {
                return;
            }
        }
        for folder in folders {
            self.look(&folder, tracked, may_have_rest, seen);
            if settled(seen) {
                return;
            }
        }
    }

    /// Adds what `dir` holds that's worth naming to `inside`; see [`Inside`].
    fn gather(&self, dir: &HomePath, top: bool, inside: &mut Inside) -> Result<()> {
        let listing = match self.list(Some(dir)) {
            Ok(listing) => listing,
            // A folder below that can't be read says so when it's gone into.
            Err(_) if !top => return Ok(()),
            Err(err) => return Err(err),
        };
        let mut ignored = Vec::new();
        for node in listing.nodes {
            let folder = node.kind == NodeKind::Folder;
            match node.status {
                NodeStatus::LeftOut { .. } => {}
                NodeStatus::Tracked | NodeStatus::New => inside.nodes.push(node),
                NodeStatus::HasTracked => self.gather(&node.path, false, inside)?,
                NodeStatus::Ignored if node.recommended => inside.nodes.push(node),
                NodeStatus::Ignored => ignored.push(node),
                NodeStatus::NotTracked => {
                    let holds_new = folder
                        && matches!(node.membership, Membership::Taken | Membership::HoldsTaken);
                    let held_back = (node.too_large.is_some() || node.leads_into.is_some())
                        && matches!(node.membership, Membership::Taken | Membership::Entry);
                    if holds_new {
                        self.gather(&node.path, false, inside)?;
                    } else if node.recommended || held_back || (top && node.script) {
                        inside.nodes.push(node);
                    }
                }
            }
        }
        // Ignored with its folder: the rest beside what stays, not each.
        let whole = self.judge(dir, true)?.membership == Membership::Ignored;
        if whole && ignored.len() > 1 {
            inside.ignored.push((dir.clone(), ignored.len()));
        } else {
            inside.nodes.extend(ignored);
        }
        Ok(())
    }

    /// What these lists take in `dir` that isn't tracked by the lists `now`, each path as it is
    /// now; and whether that's every file in it that can be tracked.
    fn added(&self, now: &Lister, dir: &HomePath) -> Result<(Takes, bool)> {
        let mut takes = Takes::default();
        let mut all = true;
        for mut node in self.read(Some(dir))?.nodes {
            if matches!(node.status, NodeStatus::LeftOut { .. }) {
                continue;
            }
            let folder = node.kind == NodeKind::Folder;
            let taken = node.membership == Membership::Taken;
            node.membership = now.membership(&node.path, folder)?;
            if folder {
                let (below, all_below) = self.added(now, &node.path)?;
                all &= all_below;
                takes.files += below.files;
                if taken && all_below && below.files > 0 {
                    now.finish(&mut node);
                    takes.nodes.push(node);
                } else {
                    takes.nodes.extend(below.nodes);
                }
                continue;
            }
            now.finish(&mut node);
            if taken && node.status != NodeStatus::Tracked && node.too_large.is_none() {
                takes.files += 1;
                takes.nodes.push(node);
            } else {
                all = false;
            }
        }
        Ok((takes, all))
    }

    /// The paths below `from` (home when `None`) whose path from there holds every
    /// space-separated word of `query`, ignoring case, as the tree lists them. Reads folders
    /// breadth-first and hands each one's matches to `found` as it goes. Never goes into a
    /// folder a built-in list leaves out, nor follows a link; goes into hidden folders only when
    /// `show_hidden`. Stops, without an error, as soon as `stop` says so, or after
    /// [`SEARCH_CAP`] paths. A folder below `from` that can't be read is passed over.
    pub fn search(
        &self,
        from: Option<&HomePath>,
        query: &str,
        show_hidden: bool,
        stop: &dyn Fn() -> bool,
        found: &mut dyn FnMut(Found),
    ) -> Result<SearchEnd> {
        self.search_capped(from, query, show_hidden, stop, found, SEARCH_CAP)
    }

    /// [`Lister::search`], stopping after `cap` paths (checked after each folder read).
    pub(crate) fn search_capped(
        &self,
        from: Option<&HomePath>,
        query: &str,
        show_hidden: bool,
        stop: &dyn Fn() -> bool,
        found: &mut dyn FnMut(Found),
        cap: usize,
    ) -> Result<SearchEnd> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        let mut end = SearchEnd {
            walked: 0,
            capped: false,
        };
        if words.is_empty() {
            return Ok(end);
        }
        // The part of a path that's matched: from below `from`.
        let skip = from.map_or(0, |from| from.relative().len() + 1);
        let mut queue = std::collections::VecDeque::from([from.cloned()]);
        while let Some(dir) = queue.pop_front() {
            if stop() {
                return Ok(end);
            }
            // Only matches are looked at further: it opens files and walks folders.
            let listing = match self.read(dir.as_ref()) {
                Ok(listing) => listing,
                Err(err) if dir.as_ref() == from => return Err(err),
                Err(_) => continue,
            };
            let mut batch = Found {
                nodes: Vec::new(),
                left_out: 0,
            };
            for node in listing.nodes {
                end.walked += 1;
                let left_out = matches!(node.status, NodeStatus::LeftOut { .. });
                if node.kind == NodeKind::Folder && !left_out && (show_hidden || !node.hidden) {
                    queue.push_back(Some(node.path.clone()));
                }
                let below = node.path.relative()[skip..].to_lowercase();
                if words.iter().all(|word| below.contains(word.as_str())) {
                    if left_out && !show_hidden {
                        batch.left_out += 1;
                    } else {
                        let mut node = node;
                        self.finish(&mut node);
                        batch.nodes.push(node);
                    }
                }
            }
            if !batch.nodes.is_empty() || batch.left_out > 0 {
                found(batch);
            }
            if end.walked >= cap {
                end.capped = !queue.is_empty();
                return Ok(end);
            }
        }
        Ok(end)
    }
}

/// The path of `name` in `dir` (home when `None`).
fn child_path(dir: Option<&HomePath>, name: &str) -> Option<HomePath> {
    HomePath::try_from(match dir {
        Some(dir) => format!("{dir}/{name}"),
        None => format!("~/{name}"),
    })
    .ok()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::context::tests::Fixture;

    const MANIFEST: &str = r#"version = 1
[profiles.base]

[[entry]]
profile = "base"
target = "~/.zshrc"

[[entry]]
profile = "base"
target = "~/.config/app"
ignore = ["/skills/", "!/skills/review/"]

[[entry]]
profile = "base"
target = "~/.pi/agent"
recipe = { name = "pi", version = 1 }
include = ["settings.json"]
added = ["themes/"]
ignore = []
"#;

    fn home(path: &str) -> HomePath {
        HomePath::try_from(path.to_string()).unwrap()
    }

    fn fixture() -> Fixture {
        let f = Fixture::new(MANIFEST, &["base"]);
        for path in [
            ".zshrc",
            ".config/app/a.toml",
            ".config/app/.DS_Store",
            ".config/app/logs/x.log",
            ".config/app/skills/review/SKILL.md",
            ".config/app/skills/other/SKILL.md",
            ".config/other/x.toml",
            ".config/gh/hosts.yml",
            ".pi/agent/settings.json",
            ".pi/agent/prompts/r.md",
            ".pi/agent/extensions/e.js",
            ".pi/agent/sessions/s.jsonl",
            ".pi/agent/themes/d.json",
            ".cargo/config.toml",
            ".Trash/old.txt",
            ".cache/x",
            ".claude/settings.json",
            "Documents/notes.md",
            "Library/Caches/x",
            "Library/Application Support/Other/x",
            "Library/Application Support/Code/User/settings.json",
        ] {
            f.live(path, "x");
        }
        symlink("/etc/hosts", f.env.home.join(".linkout")).unwrap();
        f
    }

    /// Name, kind, status, then the rest of what a row says.
    fn summary(listing: &Listing) -> Vec<String> {
        listing.nodes.iter().map(line).collect()
    }

    fn line(node: &Node) -> String {
        let name = node.path.relative().rsplit('/').next().unwrap();
        let status = match &node.status {
            NodeStatus::LeftOut { label } => format!("left out ({label})"),
            other => format!("{other:?}"),
        };
        let mut line = format!("{name} {:?} {status}", node.kind);
        if node.hidden {
            line.push_str(" hidden");
        }
        if let Some(why) = &node.why_hidden {
            line.push_str(&format!(" ({why})"));
        }
        if let Some(recipe) = &node.recipe {
            line.push_str(&format!(" recipe={recipe}"));
        }
        if node.recommended {
            line.push_str(" recommended");
        }
        if node.script {
            line.push_str(" script");
        }
        line
    }

    fn list(f: &Fixture, dir: Option<&str>) -> Listing {
        let ctx = Context::load(f.env.clone()).unwrap();
        ctx.list_home(dir.map(home).as_ref()).unwrap()
    }

    #[test]
    fn home_lists_dot_entries_and_the_way_to_recipe_folders() {
        let f = fixture();

        let listing = list(&f, None);

        assert_eq!(
            summary(&listing),
            [
                ".cache Folder left out (log or cache) hidden",
                ".cargo Folder NotTracked hidden (toolchain)",
                ".claude Folder NotTracked recipe=claude",
                ".config Folder NotTracked",
                ".linkout Link NotTracked",
                ".pi Folder NotTracked",
                ".Trash Folder left out (trash) hidden",
                ".zshrc File New",
                "Library Folder NotTracked",
            ]
        );
        assert_eq!(listing.count, 7);
    }

    #[test]
    fn a_non_dot_folder_lists_only_the_way_to_a_recipe_folder() {
        let f = fixture();

        assert_eq!(
            summary(&list(&f, Some("~/Library"))),
            ["Application Support Folder NotTracked"]
        );
        assert_eq!(
            summary(&list(&f, Some("~/Library/Application Support"))),
            ["Code Folder NotTracked"]
        );
        assert_eq!(
            summary(&list(&f, Some("~/Library/Application Support/Code"))),
            ["User Folder NotTracked recipe=vscode"]
        );
        assert_eq!(
            summary(&list(&f, Some("~/Library/Application Support/Code/User"))),
            ["settings.json File NotTracked recommended"],
            "inside a recipe's folder, everything is listed"
        );
    }

    #[test]
    fn inside_a_tracked_folder_each_path_says_what_its_lists_do() {
        let f = fixture();

        assert_eq!(
            summary(&list(&f, Some("~/.config"))),
            [
                "app Folder NotTracked",
                // This machine's own dotlens config, from the fixture.
                "dotlens Folder left out (dotlens's own) hidden",
                "gh Folder NotTracked",
                "other Folder NotTracked"
            ]
        );
        assert_eq!(
            summary(&list(&f, Some("~/.config/app"))),
            [
                ".DS_Store File left out (log or cache) hidden",
                "a.toml File New",
                "logs Folder left out (log or cache) hidden",
                "skills Folder NotTracked",
            ]
        );
        assert_eq!(
            summary(&list(&f, Some("~/.config/app/skills"))),
            ["other Folder Ignored", "review Folder NotTracked"]
        );
        let pi = list(&f, Some("~/.pi/agent"));
        assert_eq!(
            summary(&pi),
            [
                "extensions Folder NotTracked",
                "prompts Folder NotTracked recommended",
                "sessions Folder left out (app data) hidden",
                "settings.json File New recommended",
                "themes Folder NotTracked recommended",
            ]
        );
        assert!(
            pi.nodes
                .iter()
                .all(|node| node.entry == Some(home("~/.pi/agent")))
        );
        assert_eq!(pi.count, 4);
    }

    #[test]
    fn a_script_file_says_so() {
        let f = Fixture::new(MANIFEST, &["base"]);
        f.live(".config/app/run.sh", "x")
            .live(".config/app/a.toml", "x");

        assert_eq!(
            summary(&list(&f, Some("~/.config/app"))),
            ["a.toml File New", "run.sh File New script"]
        );
    }

    #[test]
    fn built_in_lists_name_their_reason_outside_tracked_folders_too() {
        let f = fixture();

        assert_eq!(
            summary(&list(&f, Some("~/.config/gh"))),
            ["hosts.yml File left out (app data) hidden"]
        );
    }

    #[test]
    fn backup_copies_and_macos_files_are_hidden_at_any_depth_and_stay_trackable() {
        let f = Fixture::new(MANIFEST, &["base"]);
        for path in [
            ".claude.json",
            ".claude.json.backup",
            ".claude.json.backup.1775066951",
            ".zshrc.orig",
            ".CFUserTextEncoding",
            ".cups/lpoptions",
            ".config/other/x.toml",
            ".config/other/x.toml.orig",
            ".config/app/a.toml",
            ".config/app/a.toml.backup",
        ] {
            f.live(path, "x");
        }

        assert_eq!(
            summary(&list(&f, None)),
            [
                ".CFUserTextEncoding File NotTracked hidden (macOS file)",
                ".claude.json File NotTracked",
                ".claude.json.backup File NotTracked hidden (backup copy)",
                ".claude.json.backup.1775066951 File NotTracked hidden (backup copy)",
                ".config Folder NotTracked",
                ".cups Folder NotTracked hidden (macOS file)",
                ".zshrc.orig File NotTracked hidden (backup copy)",
            ]
        );
        assert_eq!(
            summary(&list(&f, Some("~/.config/other"))),
            [
                "x.toml File NotTracked",
                "x.toml.orig File NotTracked hidden (backup copy)"
            ]
        );
        assert_eq!(
            summary(&list(&f, Some("~/.cups"))),
            ["lpoptions File NotTracked"],
            "only the folder itself is the macOS file"
        );
        assert_eq!(
            summary(&list(&f, Some("~/.config/app"))),
            ["a.toml File New", "a.toml.backup File New"],
            "a tracked copy is never hidden"
        );
    }

    /// Every match of a search from `from`: paths, then left-out matches not shown.
    fn search(
        f: &Fixture,
        from: Option<&str>,
        query: &str,
        show_hidden: bool,
    ) -> (Vec<String>, usize, SearchEnd) {
        let ctx = Context::load(f.env.clone()).unwrap();
        let lister = ctx.lister().unwrap();
        let mut paths = Vec::new();
        let mut left_out = 0;
        let end = lister
            .search(
                from.map(home).as_ref(),
                query,
                show_hidden,
                &|| false,
                &mut |found| {
                    paths.extend(found.nodes.iter().map(|n| n.path.to_string()));
                    left_out += found.left_out;
                },
            )
            .unwrap();
        paths.sort();
        (paths, left_out, end)
    }

    #[test]
    fn a_search_finds_paths_below_folders_never_opened_matching_every_word() {
        let f = fixture();
        f.live(".claude/skills/review/references/settings.json", "{}");

        let (found, _, end) = search(&f, None, "settings", false);
        assert_eq!(
            found,
            [
                "~/.claude/settings.json",
                "~/.claude/skills/review/references/settings.json",
                "~/.pi/agent/settings.json",
                "~/Library/Application Support/Code/User/settings.json",
            ]
        );
        assert!(!end.capped);
        assert_eq!(
            search(&f, None, "SKILL  Settings", false).0,
            ["~/.claude/skills/review/references/settings.json"],
            "case-insensitive; every word, in any order"
        );
        assert!(search(&f, None, "   ", false).0.is_empty());
    }

    #[test]
    fn a_search_from_a_folder_matches_only_the_paths_below_it() {
        let f = fixture();

        assert!(
            search(&f, Some("~/.config"), "config", false).0.is_empty(),
            "the folder's own name isn't part of what's matched"
        );
        assert_eq!(
            search(&f, Some("~/.config"), "app toml", false).0,
            ["~/.config/app/a.toml"]
        );
    }

    #[test]
    fn a_search_never_goes_into_left_out_folders_and_counts_left_out_matches() {
        let f = fixture();
        f.live(".Trash/old-settings.txt", "x")
            .live(".config/app/logs/settings.log", "x")
            .live(".claude.json.backup", "{}");

        assert!(search(&f, None, "old-settings", true).0.is_empty());
        assert!(search(&f, None, "settings.log", true).0.is_empty());
        let (found, left_out, _) = search(&f, None, "ds_store", false);
        assert!(found.is_empty());
        assert_eq!(left_out, 1);
        assert_eq!(
            search(&f, None, "ds_store", true).0,
            ["~/.config/app/.DS_Store"],
            "shown with everything"
        );
        assert_eq!(
            search(&f, None, "json.backup", false).0,
            ["~/.claude.json.backup"],
            "a hidden name matches; the frontend mutes it"
        );
    }

    #[test]
    fn a_search_goes_into_hidden_folders_only_when_showing_everything() {
        let f = fixture();

        assert!(search(&f, None, "config.toml", false).0.is_empty());
        assert_eq!(
            search(&f, None, "config.toml", true).0,
            ["~/.cargo/config.toml"]
        );
    }

    #[test]
    fn a_search_never_follows_a_link() {
        let f = fixture();
        symlink(f.env.home.join(".config"), f.env.home.join(".configlink")).unwrap();

        assert_eq!(search(&f, None, "configlink", false).0, ["~/.configlink"]);
        assert!(search(&f, None, "configlink gh", false).0.is_empty());
    }

    #[test]
    fn a_search_stops_when_asked_and_at_its_cap() {
        let f = fixture();
        let ctx = Context::load(f.env.clone()).unwrap();
        let lister = ctx.lister().unwrap();
        let mut batches = 0;
        lister
            .search(None, "settings", false, &|| true, &mut |_| batches += 1)
            .unwrap();
        assert_eq!(batches, 0);

        let end = lister
            .search_capped(None, "settings", false, &|| false, &mut |_| {}, 3)
            .unwrap();
        assert!(end.capped);
        assert!(end.walked >= 3);
    }

    #[test]
    fn a_home_path_knows_its_folder() {
        assert_eq!(home("~/.config/gh").parent(), Some(home("~/.config")));
        assert_eq!(home("~/.config").parent(), None);
    }

    #[test]
    fn a_search_from_a_folder_that_cant_be_read_fails() {
        let f = fixture();
        let ctx = Context::load(f.env.clone()).unwrap();
        let lister = ctx.lister().unwrap();
        let missing = lister.search(Some(&home("~/.gone")), "x", false, &|| false, &mut |_| {});
        assert!(
            matches!(missing, Err(Error::TargetMissing(_))),
            "{missing:?}"
        );
    }

    #[test]
    fn a_search_passes_over_a_folder_it_cant_read() {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture();
        f.live(".config/locked/settings.json", "{}");
        let locked = f.env.home.join(".config/locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        let (found, _, _) = search(&f, None, "settings", false);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(found.contains(&"~/.claude/settings.json".to_string()));
        assert!(!found.iter().any(|p| p.contains("locked/")));
    }

    #[test]
    fn a_search_never_reads_a_non_dot_folder_that_holds_nothing_tracked() {
        let f = fixture();
        f.live("Documents/settings.json", "{}");

        let (found, _, _) = search(&f, None, "documents", false);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_search_that_reads_everything_at_its_cap_isnt_capped() {
        let f = Fixture::new("version = 1\n[profiles.base]\n", &["base"]);
        // The cap is checked after each folder read: ~/.a (2 paths), then ~/.a/b (1).
        f.live(".a/one", "x").live(".a/b/two", "x");
        let ctx = Context::load(f.env.clone()).unwrap();
        let lister = ctx.lister().unwrap();
        let everything = |cap| {
            lister
                .search_capped(Some(&home("~/.a")), "o", false, &|| false, &mut |_| {}, cap)
                .unwrap()
        };
        assert_eq!(
            everything(3),
            SearchEnd {
                walked: 3,
                capped: false
            },
            "nothing was left to read"
        );
        assert!(everything(1).capped);
    }

    #[test]
    fn a_matching_script_says_so_in_a_search() {
        let f = fixture();
        f.live(".config/app/run.sh", "echo hi");

        let ctx = Context::load(f.env.clone()).unwrap();
        let mut scripts = Vec::new();
        ctx.lister()
            .unwrap()
            .search(None, "run", false, &|| false, &mut |found| {
                scripts.extend(found.nodes.iter().map(|n| (n.path.to_string(), n.script)));
            })
            .unwrap();
        assert_eq!(scripts, [("~/.config/app/run.sh".to_string(), true)]);
    }

    #[test]
    fn a_bad_pattern_in_one_folder_entry_fails_only_listings_inside_it() {
        let f = Fixture::new(
            r#"version = 1
[profiles.base]

[[entry]]
profile = "base"
target = "~/.config/broken"
ignore = ["{a"]

[[entry]]
profile = "base"
target = "~/.zshrc"
"#,
            &["base"],
        );
        f.live(".config/broken/x.toml", "x").live(".zshrc", "x");
        let ctx = Context::load(f.env.clone()).unwrap();

        assert!(ctx.list_home(None).is_ok(), "home still lists");
        assert!(ctx.list_home(Some(&home("~/.config/broken"))).is_err());
    }

    fn preview(f: &Fixture, path: &str) -> Result<Preview> {
        Context::load(f.env.clone()).unwrap().preview(&home(path))
    }

    #[test]
    fn a_preview_holds_a_text_files_lines_with_secrets_masked() {
        let f = fixture();
        f.live(
            ".claude/settings.json",
            "{\n  \"model\": \"opus\",\n  \"key\": \"ghp_a1B2c3D4e5a1B2c3D4e5a1B2c3D4e5a1B2c3\"\n}\n",
        );

        let Preview::Text { lines, masked } = preview(&f, "~/.claude/settings.json").unwrap()
        else {
            panic!("text");
        };
        assert_eq!(masked, 1, "lines with a secret masked");
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[1], "  \"model\": \"opus\",");
        assert!(lines[2].contains("****"), "{}", lines[2]);
        assert!(!lines[2].contains("ghp_"), "{}", lines[2]);
    }

    #[test]
    fn a_preview_doesnt_read_a_file_over_the_size_limit() {
        let f = Fixture::new(
            "version = 1\n[profiles.base]\n\n[limits]\nmax_file_kib = 1\n",
            &["base"],
        );
        f.live(".big.toml", &"a".repeat(1500));

        assert_eq!(
            preview(&f, "~/.big.toml").unwrap(),
            Preview::TooLarge {
                bytes: 1500,
                limit: 1024
            }
        );
    }

    #[test]
    fn a_preview_says_a_file_is_binary() {
        let f = fixture();
        fs::write(f.env.home.join(".config/app/icon.png"), b"\x89PNG\0\x01").unwrap();
        fs::write(f.env.home.join(".config/app/latin1.txt"), b"caf\xe9").unwrap();

        assert_eq!(
            preview(&f, "~/.config/app/icon.png").unwrap(),
            Preview::Binary
        );
        assert_eq!(
            preview(&f, "~/.config/app/latin1.txt").unwrap(),
            Preview::Binary
        );
    }

    #[test]
    fn a_preview_never_reads_what_a_built_in_list_leaves_out() {
        let f = fixture();
        f.live(".claude/.credentials.json", "{\"token\": \"x\"}");

        assert_eq!(
            preview(&f, "~/.config/gh/hosts.yml").unwrap(),
            Preview::LeftOut {
                label: "app data".into()
            }
        );
        assert!(matches!(
            preview(&f, "~/.claude/.credentials.json").unwrap(),
            Preview::LeftOut { .. }
        ));
    }

    #[test]
    fn a_preview_of_a_link_names_its_target_and_a_missing_file_fails() {
        let f = fixture();

        assert_eq!(
            preview(&f, "~/.linkout").unwrap(),
            Preview::Link {
                target: "/etc/hosts".into()
            }
        );
        assert!(preview(&f, "~/.nothing-here").is_err());
    }

    /// A home with one folder entry, `lists` under its target, and `files` in it (paths from the
    /// folder), captured but those that end with `*`.
    fn folder(target: &str, lists: &str, files: &[&str]) -> Fixture {
        let f = Fixture::new(
            &format!(
                "version = 1\n[profiles.base]\n\n[[entry]]\nprofile = \"base\"\ntarget = \"~/{target}\"\n{lists}"
            ),
            &["base"],
        );
        for file in files {
            let path = format!("{target}/{}", file.trim_end_matches('*'));
            f.live(&path, "x");
            if !file.ends_with('*') {
                f.snapshot(&format!("base/{path}"), "x");
            }
        }
        f
    }

    /// The status of `path`, listed in its folder.
    fn status(f: &Fixture, path: &str) -> NodeStatus {
        let path = home(path);
        list(f, path.parent().map(|p| p.to_string()).as_deref())
            .nodes
            .into_iter()
            .find(|node| node.path == path)
            .unwrap_or_else(|| panic!("{path} isn't listed"))
            .status
    }

    #[test]
    fn a_folder_is_tracked_only_when_every_file_in_it_is() {
        use NodeStatus::{HasTracked, Ignored, NotTracked, Tracked};
        let ignore_most = "ignore = [\"/keep/\", \"!/keep/one\"]\n";
        for (what, lists, files, expected) in [
            ("every file", "", &["a", "sub/b"][..], Tracked),
            ("a new file", "", &["a", "sub/b", "sub/new*"], HasTracked),
            (
                "an ignored one",
                "ignore = [\"/scratch/\"]\n",
                &["a", "scratch/x*"],
                HasTracked,
            ),
            (
                "picked files",
                "include = [\"a\", \"deep/one\"]\n",
                &["a", "b*", "deep/one", "deep/two*"],
                HasTracked,
            ),
            (
                "every file picked",
                "include = [\"a\", \"deep/one\"]\n",
                &["a", "deep/one"],
                Tracked,
            ),
            (
                "all but what dotlens leaves out",
                "",
                &["a", ".DS_Store*", "logs/x.log*", "auth.json*"],
                Tracked,
            ),
            ("only new files", "", &["new*"], NotTracked),
            (
                "one kept",
                ignore_most,
                &["keep/one", "keep/two*"],
                HasTracked,
            ),
            (
                "every file ignored",
                "ignore = [\"/a\", \"/sub/\"]\n",
                &["a*", "sub/b*"],
                Ignored,
            ),
        ] {
            let f = folder(".tool", lists, files);
            assert_eq!(status(&f, "~/.tool"), expected, "{what}");
        }
    }

    #[test]
    fn the_rule_for_a_folder_is_the_same_at_every_level() {
        use NodeStatus::{HasTracked, Ignored, NotTracked, Tracked};
        let f = folder(
            ".pi/agent",
            "include = [\"deep/\", \"some/one\"]\nignore = [\"/scratch/\"]\n",
            &[
                "deep/er/a",
                "some/one",
                "some/two*",
                "scratch/x*",
                "none/x*",
            ],
        );
        assert_eq!(status(&f, "~/.pi"), HasTracked);
        assert_eq!(status(&f, "~/.pi/agent"), HasTracked);
        assert_eq!(status(&f, "~/.pi/agent/deep"), Tracked);
        assert_eq!(status(&f, "~/.pi/agent/deep/er"), Tracked);
        assert_eq!(status(&f, "~/.pi/agent/some"), HasTracked);
        assert_eq!(status(&f, "~/.pi/agent/scratch"), Ignored);
        assert_eq!(status(&f, "~/.pi/agent/none"), NotTracked);

        // A folder above the one tracked, with nothing else in it.
        let f = folder(".pi/agent", "", &["a"]);
        assert_eq!(status(&f, "~/.pi"), Tracked);
        f.live(".pi/other", "x");
        assert_eq!(status(&f, "~/.pi"), HasTracked);
    }

    #[test]
    fn a_file_deleted_here_doesnt_count_and_one_deleted_elsewhere_isnt_new() {
        let f = folder(".tool", "", &["a"]);
        f.snapshot("base/.tool/gone-here", "x")
            .live(".tool/gone-there", "x")
            .base("base/.tool/gone-there", Some("x"));

        assert_eq!(status(&f, "~/.tool/gone-there"), NodeStatus::Tracked);
        assert_eq!(status(&f, "~/.tool"), NodeStatus::Tracked);
        fs::remove_file(f.env.home.join(".tool/a")).unwrap();
        fs::remove_file(f.env.home.join(".tool/gone-there")).unwrap();
        assert_eq!(status(&f, "~/.tool"), NodeStatus::NotTracked, "empty here");
    }

    #[test]
    fn a_folder_with_something_unreadable_isnt_said_to_be_tracked() {
        use crate::context::tests::chmod;
        let f = folder(".tool", "", &["a", "locked/b"]);
        let locked = f.env.home.join(".tool/locked");
        chmod(&locked, 0o000);
        let said = status(&f, "~/.tool");
        chmod(&locked, 0o755);
        assert_eq!(said, NodeStatus::HasTracked);
    }

    #[test]
    fn a_non_dot_folder_above_a_tracked_one_is_never_looked_through() {
        let f = folder("Library/Application Support/Code/User", "", &["a"]);
        assert_eq!(status(&f, "~/Library"), NodeStatus::HasTracked);
    }

    #[test]
    fn a_file_says_its_size_when_too_large_and_a_link_where_it_points() {
        let f = Fixture::new(
            "version = 1\n[profiles.base]\n\n[limits]\nmax_file_kib = 1\n\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.tool\"\n",
            &["base"],
        );
        f.live(".big.toml", &"a".repeat(1500))
            .live(".tool/big.toml", &"a".repeat(1500))
            .live(".tool/kept.toml", &"a".repeat(1500))
            .snapshot("base/.tool/kept.toml", "small once");
        symlink("/etc/hosts", f.env.home.join(".link")).unwrap();
        let find = |dir: Option<&str>, name: &str| {
            let nodes = list(&f, dir).nodes;
            let found = nodes
                .into_iter()
                .find(|n| n.path.relative().ends_with(name));
            found.unwrap()
        };
        let too_large = Some(TooLarge {
            bytes: 1500,
            limit: 1024,
        });

        assert_eq!(find(None, ".big.toml").too_large, too_large);
        let taken = find(Some("~/.tool"), "big.toml");
        assert_eq!(
            (taken.status, taken.too_large),
            (NodeStatus::NotTracked, too_large),
            "its folder's lists take it, but it can't be captured"
        );
        let kept = find(Some("~/.tool"), "kept.toml");
        assert_eq!((kept.status, kept.too_large), (NodeStatus::Tracked, None));
        assert_eq!(find(None, ".link").link_to.as_deref(), Some("/etc/hosts"));
    }

    #[test]
    fn a_recipes_folder_says_so_and_what_is_recommended_in_it_used_or_not() {
        let f = Fixture::new("version = 1\n[profiles.base]\n", &["base"]);
        for path in [
            "settings.json",
            "statusline-dark.sh",
            "commands/settings.json",
            "skills/s.md",
        ] {
            f.live(&format!(".claude/{path}"), "x");
        }
        assert_eq!(
            summary(&list(&f, None)),
            [
                ".claude Folder NotTracked recipe=claude",
                ".config Folder NotTracked"
            ]
        );
        assert_eq!(
            summary(&list(&f, Some("~/.claude"))),
            [
                "commands Folder NotTracked recommended",
                "settings.json File NotTracked recommended",
                "skills Folder NotTracked",
                "statusline-dark.sh File NotTracked script",
            ]
        );
        assert_eq!(
            summary(&list(&f, Some("~/.claude/commands"))),
            ["settings.json File NotTracked"],
            "the folder is recommended, not a file named like another"
        );
        // Tracked without its recipe: dotlens still has one for it.
        let f = folder(".claude", "include = [\"skills/\"]\n", &["skills/s.md"]);
        assert_eq!(list(&f, None).nodes[0].recipe.as_deref(), Some("claude"));
    }

    /// What's inside `dir`, as paths from it with their status, then the counts.
    fn inside(f: &Fixture, dir: &str) -> Vec<String> {
        let dir = home(dir);
        let ctx = Context::load(f.env.clone()).unwrap();
        let inside = ctx.inside(&dir).unwrap();
        let below = |path: &HomePath| path.relative()[dir.relative().len() + 1..].to_string();
        let mut lines: Vec<String> = inside
            .nodes
            .iter()
            .map(|node| format!("{} {}", below(&node.path), line(node)))
            .map(|line| line.replace(" File ", " ").replace(" Folder ", "/ "))
            .collect();
        lines.extend(
            inside
                .ignored
                .iter()
                .map(|(at, n)| format!("{at}: {n} ignored")),
        );
        lines
    }

    #[test]
    fn what_a_folder_holds_is_named_at_any_depth_and_whole_folders_once() {
        let f = folder(
            ".tool",
            "ignore = [\"/scratch/\"]\n",
            &["config", "themes/a", "themes/b", "NEW.md*", "scratch/x*"],
        );
        assert_eq!(
            inside(&f, "~/.tool"),
            [
                "config config Tracked",
                "themes themes/ Tracked",
                "NEW.md NEW.md New",
                "scratch scratch/ Ignored",
            ]
        );

        let f = folder(
            ".tool",
            "include = [\"config\", \"deep/one\"]\n",
            &["config", "other*", "deep/one", "deep/two*"],
        );
        assert_eq!(
            inside(&f, "~/.tool"),
            ["config config Tracked", "deep/one one Tracked"],
            "what's simply not tracked isn't named"
        );
    }

    #[test]
    fn a_recipes_folder_names_the_recommendations_not_taken() {
        let f = folder(
            ".claude",
            "recipe = { name = \"claude\", version = 1 }\ninclude = [\"CLAUDE.md\", \"settings.json\"]\nadded = [\"skills/\"]\nignore = [\"/settings.json\"]\n",
            &[
                "CLAUDE.md",
                "skills/s.md",
                "settings.json*",
                "commands/c.md*",
                "other*",
            ],
        );
        assert_eq!(
            inside(&f, "~/.claude"),
            [
                "CLAUDE.md CLAUDE.md Tracked recommended",
                "skills skills/ Tracked",
                "settings.json settings.json Ignored recommended",
                "commands commands/ NotTracked recommended",
            ]
        );
    }

    #[test]
    fn in_an_ignored_folder_the_rest_beside_a_kept_file_is_counted() {
        let f = folder(
            ".tool",
            "ignore = [\"/keep/\", \"!/keep/one\"]\n",
            &["keep/one", "keep/a*", "keep/b*", "keep/c/x*"],
        );
        assert_eq!(
            inside(&f, "~/.tool/keep"),
            ["one one Tracked", "~/.tool/keep: 3 ignored"]
        );
    }

    #[test]
    fn an_untracked_folder_names_the_scripts_at_its_top() {
        let f = Fixture::new("version = 1\n[profiles.base]\n", &["base"]);
        f.live(".tool/run.sh", "x")
            .live(".tool/a", "x")
            .live(".tool/sub/deep.sh", "x");
        assert_eq!(inside(&f, "~/.tool"), ["run.sh run.sh NotTracked script"]);
    }

    /// What tracking `dir` takes: `None` for every file in it.
    fn takes(f: &Fixture, dir: &str) -> Option<Vec<String>> {
        let ctx = Context::load(f.env.clone()).unwrap();
        let taken = ctx.inside(&home(dir)).unwrap().takes?;
        Some(
            taken
                .nodes
                .iter()
                .map(|node| node.path.to_string())
                .collect(),
        )
    }

    #[test]
    fn tracking_a_recipes_folder_takes_only_what_is_on_its_list() {
        let f = Fixture::new("version = 1\n[profiles.base]\n", &["base"]);
        for path in ["CLAUDE.md", "settings.json", "commands/c.md", "other.json"] {
            f.live(&format!(".claude/{path}"), "x");
        }
        assert_eq!(
            takes(&f, "~/.claude").unwrap(),
            ["~/.claude/CLAUDE.md", "~/.claude/settings.json"]
        );
        assert_eq!(takes(&f, "~/.claude/commands"), None, "every file");
        f.live(".tool/a", "x");
        assert_eq!(takes(&f, "~/.tool"), None);
    }

    #[test]
    fn tracking_a_folder_with_something_ignored_in_it_takes_the_rest() {
        let f = folder(
            ".tool",
            "include = [\"a\"]\nignore = [\"/skills/synced/\"]\n",
            &["a", "skills/mine/s.md*", "skills/synced/x.md*"],
        );
        assert_eq!(
            takes(&f, "~/.tool/skills").unwrap(),
            ["~/.tool/skills/mine"]
        );
        assert_eq!(takes(&f, "~/.tool/skills/mine"), None);
    }

    /// What tracking all of `dir` adds, and how many files that is.
    fn whole(f: &Fixture, dir: &str) -> Option<(Vec<String>, usize)> {
        let ctx = Context::load(f.env.clone()).unwrap();
        let whole = ctx.inside(&home(dir)).unwrap().whole?;
        let names = whole.nodes.iter().map(|node| node.path.to_string());
        Some((names.collect(), whole.files))
    }

    #[test]
    fn all_of_a_recipes_folder_is_a_choice_of_its_own() {
        let f = Fixture::new("version = 1\n[profiles.base]\n", &["base"]);
        for path in [
            "CLAUDE.md",
            "settings.json",
            "commands/a.md",
            "commands/b/c.md",
            "skills/mine.md",
            "skills/synced/theirs.md",
            "projects/p.jsonl",
        ] {
            f.live(&format!(".claude/{path}"), "x");
        }
        std::fs::create_dir_all(f.env.home.join(".claude/empty")).unwrap();
        let ctx = Context::load(f.env.clone()).unwrap();
        let takes = ctx.inside(&home("~/.claude")).unwrap().takes.unwrap();
        assert_eq!(takes.files, 2, "the recipe's");
        let (names, files) = whole(&f, "~/.claude").unwrap();
        assert_eq!(
            names,
            [
                "~/.claude/CLAUDE.md",
                "~/.claude/commands",
                "~/.claude/settings.json",
                "~/.claude/skills/mine.md",
            ],
            "not the app's own data, nor what the recipe ignores"
        );
        assert_eq!(files, 5);
        assert_eq!(
            whole(&f, "~/.claude/commands"),
            None,
            "no recipe of its own"
        );
        f.live(".tool/a", "x");
        assert_eq!(whole(&f, "~/.tool"), None, "tracking it takes all of it");
    }

    #[test]
    fn the_rest_of_a_folder_is_what_isnt_tracked_yet() {
        let f = folder(
            ".tool",
            "include = [\"config\", \"deep/one\", \"full/\"]\nignore = [\"/mine.md\"]\n",
            &[
                "config",
                "deep/one",
                "deep/two*",
                "full/a",
                "mine.md*",
                "new/a*",
                "new/b*",
                "other*",
            ],
        );
        let (names, files) = whole(&f, "~/.tool").unwrap();
        assert_eq!(names, ["~/.tool/deep/two", "~/.tool/new", "~/.tool/other"]);
        assert_eq!(files, 4);
        assert_eq!(
            whole(&f, "~/.tool/deep").unwrap(),
            (vec!["~/.tool/deep/two".to_string()], 1)
        );
        assert_eq!(whole(&f, "~/.tool/full"), None, "nothing left");
        assert_eq!(whole(&f, "~/.tool/new"), None, "nothing tracked in it");
    }

    #[test]
    fn a_folder_has_a_rest_only_when_tracking_all_of_it_would_add_something() {
        let limits = "version = 1\n[limits]\nmax_file_kib = 1\n[profiles.base]\n";
        let rest = |lists: &str, files: &[&str], dir: &str| {
            let entry =
                format!("{limits}[[entry]]\nprofile = \"base\"\ntarget = \"~/.tool\"\n{lists}");
            let f = Fixture::new(&entry, &["base"]);
            for file in files {
                let path = format!(".tool/{}", file.trim_end_matches('*'));
                f.live(&path, "x");
                if !file.ends_with('*') {
                    f.snapshot(&format!("base/{path}"), "x");
                }
            }
            f.live(".tool/huge", &"a".repeat(1500));
            let ctx = Context::load(f.env.clone()).unwrap();
            let dir = home(dir);
            let nodes = ctx.list_home(dir.parent().as_ref()).unwrap().nodes;
            let node = nodes.into_iter().find(|node| node.path == dir).unwrap();
            assert_eq!(node.status, NodeStatus::HasTracked, "{dir}");
            node.rest
        };
        assert!(!rest("", &["a"], "~/.tool"), "only a file too large");
        assert!(rest("", &["a", "new*"], "~/.tool"), "a new file");
        assert!(
            rest("include = [\"a\"]\n", &["a", "b*"], "~/.tool"),
            "a pick"
        );
        assert!(
            !rest("ignore = [\"/b\"]\n", &["a", "b*"], "~/.tool"),
            "only what the user ignores"
        );
        assert!(
            rest("ignore = [\"/b\"]\n", &["a", "b*", "z/new*"], "~/.tool"),
            "something past what's ignored"
        );
        assert!(
            rest(
                "ignore = [\"/keep/\", \"!/keep/one\"]\n",
                &["keep/one", "keep/two*"],
                "~/.tool/keep"
            ),
            "the folder itself is what's ignored: tracking it takes that back"
        );
    }

    #[test]
    fn a_folder_holding_others_tracked_on_their_own_has_no_rest() {
        let f = Fixture::new(
            "version = 1\n[profiles.base]\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.pi/agent\"\n",
            &["base"],
        );
        f.live(".pi/agent/a", "x").snapshot("base/.pi/agent/a", "x");
        f.live(".pi/other", "x");
        let ctx = Context::load(f.env.clone()).unwrap();
        let nodes = ctx.list_home(None).unwrap().nodes;
        let pi = nodes.iter().find(|n| n.path == home("~/.pi")).unwrap();
        assert_eq!(pi.status, NodeStatus::HasTracked);
        assert!(!pi.rest, "all of it can't be tracked");
        assert_eq!(whole(&f, "~/.pi"), None);
    }
}
