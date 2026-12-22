//! The home folder as a frontend's tree shows it: one folder at a time, each path with what
//! dotlens does with it. Reads names, types and modes, and a file's first two bytes (a `#!`),
//! never more; never goes into folders that aren't config: non-dot folders are listed only on
//! the way to something tracked or a recipe's folder, and links are never followed.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::context::Context;
use crate::diff::BINARY_CHECK_BYTES;
use crate::manifest::Entry;
use crate::paths::HomePath;
use crate::recipes::recipes;
use crate::rules::{HiddenNames, Rules, TOOLCHAINS};
use crate::scripts::is_script;
use crate::secrets::mask_lines;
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
    /// The tracked folder the path is inside, when it's inside one.
    pub entry: Option<HomePath>,
    /// The built-in recipe whose folder this is; for a tracked folder, only when its entry uses
    /// it.
    pub recipe: Option<String>,
    /// A tracked folder whose entry takes only some of it: files picked one by one, or a recipe
    /// without all of its list. More opted in, or something else ignored, isn't partial.
    pub partial: bool,
    /// Hidden until the frontend shows everything: what the built-in lists leave out, at any
    /// depth; and, when not tracked, toolchain folders at home's top and names that are never
    /// config by intent (backup copies, macOS's own files).
    pub hidden: bool,
    /// Why a path that isn't left out is hidden: "toolchain", or a hidden name's group ("backup
    /// copy", "macOS file").
    pub why_hidden: Option<String>,
    /// A file that's a script (see [`Context::scripts_in`] for a folder's).
    pub script: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    File,
    Folder,
    /// Listed, never followed.
    Link,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NodeStatus {
    /// An entry's target.
    Tracked,
    /// Inside a tracked folder, and its lists take it.
    Included,
    /// Inside a tracked folder, taken because the user opted in to it (`added`).
    OptedIn,
    /// Inside an ignored folder, brought back by a `!` pattern.
    Exception,
    /// A folder holding tracked paths, not tracked as a whole.
    HoldsTracked,
    /// A folder the entry's recipe offers, not tracked yet.
    Suggested,
    /// Left out by the entry's `ignore` list: the user's choice.
    Ignored,
    /// Left out by a built-in list; never tracked.
    LeftOut {
        reason: String,
        /// The list is the app's own, rooted at a folder holding the path (`~/.claude`'s, for a
        /// path in it), so a frontend there needn't name it.
        own_folder: bool,
    },
    NotTracked,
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
    LeftOut { reason: String },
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
    entries: Vec<Entry>,
    /// Each recipe's folder, with the recipe's name.
    recipe_folders: Vec<(HomePath, String)>,
    /// What makes a non-dot folder worth listing: something tracked, or a recipe's folder that
    /// exists here.
    anchors: Vec<HomePath>,
    home_rules: Rules,
    hidden_names: HiddenNames,
    /// Each folder entry's rules (`None` when its patterns don't compile: listing inside it
    /// says why) and the folders its recipe suggests, by target.
    entry_rules: Vec<(HomePath, Option<Rules>, Vec<HomePath>)>,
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
        let recipe_folders: Vec<(HomePath, String)> = recipes()
            .iter()
            .flat_map(|recipe| {
                std::iter::once(&recipe.target)
                    .chain(&recipe.target_linux)
                    .filter_map(|target| HomePath::try_from(format!("~/{target}")).ok())
                    .map(|target| (target, recipe.name.clone()))
            })
            .collect();
        let anchors: Vec<HomePath> = entries
            .iter()
            .map(|entry| entry.target.clone())
            .chain(
                recipe_folders
                    .iter()
                    .map(|(target, _)| target.clone())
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
                    self.available(entry),
                )
            })
            .collect();
        Ok(Lister {
            home: home.clone(),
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
        let listing = self.lister()?.read(path.parent().as_ref(), false)?;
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
        if let NodeStatus::LeftOut { reason, .. } = node.status {
            return Ok(Preview::LeftOut { reason });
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
}

impl Lister {
    /// The paths in `dir` (home itself when `None`) as the tree lists them. At home's top: every
    /// dot entry, and non-dot folders leading to something tracked or to a recipe's folder.
    /// Below a dot folder, a tracked path or a recipe's folder: everything. Elsewhere: only the
    /// way to those.
    pub fn list(&self, dir: Option<&HomePath>) -> Result<Listing> {
        self.read(dir, true)
    }

    /// [`Lister::list`]; `scripts` says whether to look for scripts, which opens files.
    fn read(&self, dir: Option<&HomePath>, scripts: bool) -> Result<Listing> {
        let home = &self.home;
        let folder = dir.map_or_else(|| home.clone(), |dir| dir.under(home));
        let leads_to = |path: &HomePath| {
            self.anchors
                .iter()
                .any(|anchor| anchor == path || path.contains(anchor))
        };
        let inside_anchor =
            |path: &HomePath| self.anchors.iter().any(|anchor| anchor.contains(path));
        let free = |path: &HomePath| {
            path.relative().starts_with('.') || inside_anchor(path) || self.anchors.contains(path)
        };
        let list_all = dir.is_some_and(free);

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
            let Ok(path) = HomePath::try_from(match dir {
                Some(dir) => format!("{dir}/{name}"),
                None => format!("~/{name}"),
            }) else {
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

            let (status, entry) = if self.entries.iter().any(|entry| entry.target == path) {
                (NodeStatus::Tracked, None)
            } else if let Some(entry) = self
                .entries
                .iter()
                .find(|entry| entry.target.contains(&path))
            {
                let found = self
                    .entry_rules
                    .iter()
                    .find(|(target, _, _)| *target == entry.target);
                let available = found.map_or(&[][..], |(_, _, available)| available.as_slice());
                let compiled;
                let rules = match found {
                    Some((_, Some(rules), _)) => rules,
                    // Its patterns didn't compile: compiling them again returns why.
                    _ => {
                        compiled = Rules::for_entry(entry, home, true)?;
                        &compiled
                    }
                };
                let status = inside_status(entry, rules, available, &path, &live, is_dir);
                (status, Some(entry.target.clone()))
            } else if self
                .entries
                .iter()
                .any(|entry| path.contains(&entry.target))
            {
                (NodeStatus::HoldsTracked, None)
            } else {
                let status = match self.home_rules.built_in_reason_at(&live, is_dir) {
                    Some((reason, own_folder)) => NodeStatus::LeftOut {
                        reason: reason.to_string(),
                        own_folder,
                    },
                    None => NodeStatus::NotTracked,
                };
                (status, None)
            };
            let why_hidden = if status != NodeStatus::NotTracked {
                None
            } else if dir.is_none() && TOOLCHAINS.contains(&name.as_str()) {
                Some("toolchain".to_string())
            } else {
                self.hidden_names.why(&live, is_dir).map(String::from)
            };
            let hidden = why_hidden.is_some() || matches!(status, NodeStatus::LeftOut { .. });
            let own_entry = self.entries.iter().find(|entry| entry.target == path);
            let recipe = match own_entry {
                Some(entry) => entry.recipe.as_ref().map(|pin| pin.name.clone()),
                None => self
                    .recipe_folders
                    .iter()
                    .find(|(target, _)| *target == path)
                    .map(|(_, name)| name.clone()),
            };
            let partial = is_dir && own_entry.is_some_and(takes_part);
            let script = scripts && kind == NodeKind::File && is_script(&live);
            nodes.push(Node {
                path,
                kind,
                status,
                entry,
                recipe,
                partial,
                hidden,
                why_hidden,
                script,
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
            // Scripts are looked for in matches only: it opens files.
            let listing = match self.read(dir.as_ref(), false) {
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
                        node.script =
                            node.kind == NodeKind::File && is_script(&node.path.under(&self.home));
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

/// See [`Node::partial`].
fn takes_part(entry: &Entry) -> bool {
    let Some(pin) = &entry.recipe else {
        return !entry.include.is_empty();
    };
    let bare = |pattern: &str| pattern.trim_matches('/').to_string();
    recipes()
        .iter()
        .find(|recipe| recipe.name == pin.name)
        .is_some_and(|recipe| {
            recipe.include.iter().any(|wanted| {
                !entry.include.contains(wanted)
                    || entry.ignore.iter().any(|p| bare(p) == bare(wanted))
            })
        })
}

/// What `entry`'s lists do with `path`, inside its folder.
fn inside_status(
    entry: &Entry,
    rules: &Rules,
    available: &[HomePath],
    path: &HomePath,
    live: &Path,
    is_dir: bool,
) -> NodeStatus {
    if let Some((reason, own_folder)) = rules.built_in_reason_at(live, is_dir) {
        return NodeStatus::LeftOut {
            reason: reason.to_string(),
            own_folder,
        };
    }
    let inside = &path.relative()[entry.target.relative().len() + 1..];
    let named = |list: &[String], prefix: &str| {
        list.iter().any(|p| {
            let p = p.strip_prefix(prefix).unwrap_or(p);
            let p = p.trim_start_matches('/').trim_end_matches('/');
            p == inside
        })
    };
    let ignored = rules.ignored_by_entry(live, is_dir);
    let excepted = entry
        .ignore
        .iter()
        .filter_map(|p| p.strip_prefix('!'))
        .any(|p| p.trim_start_matches('/').trim_end_matches('/') == inside);
    if excepted && !ignored {
        return NodeStatus::Exception;
    }
    if ignored {
        return NodeStatus::Ignored;
    }
    if named(&entry.added, "") {
        return NodeStatus::OptedIn;
    }
    if rules.includes_path(live, is_dir) {
        return NodeStatus::Included;
    }
    let below = format!("{inside}/");
    let holds = entry
        .include
        .iter()
        .chain(&entry.added)
        .any(|p| p.trim_start_matches('/').starts_with(&below));
    if is_dir && holds {
        return NodeStatus::HoldsTracked;
    }
    if is_dir && available.contains(path) {
        return NodeStatus::Suggested;
    }
    NodeStatus::NotTracked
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

    /// Name, kind, status, hidden, recipe; `LeftOut` with its reason.
    fn summary(listing: &Listing) -> Vec<String> {
        listing
            .nodes
            .iter()
            .map(|node| {
                let name = node.path.relative().rsplit('/').next().unwrap();
                let status = match &node.status {
                    NodeStatus::LeftOut { reason, own_folder } => {
                        let own = if *own_folder { ", own folder" } else { "" };
                        format!("left out ({reason}{own})")
                    }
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
                if node.script {
                    line.push_str(" script");
                }
                line
            })
            .collect()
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
                ".cache Folder left out (Logs, caches and runtime files) hidden",
                ".cargo Folder NotTracked hidden (toolchain)",
                ".claude Folder NotTracked recipe=claude",
                ".config Folder HoldsTracked",
                ".linkout Link NotTracked",
                ".pi Folder HoldsTracked",
                ".Trash Folder left out (Trash) hidden",
                ".zshrc File Tracked",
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
            ["settings.json File NotTracked"],
            "inside a recipe's folder, everything is listed"
        );
    }

    #[test]
    fn inside_a_tracked_folder_each_path_says_what_its_lists_do() {
        let f = fixture();

        assert_eq!(
            summary(&list(&f, Some("~/.config"))),
            [
                "app Folder Tracked",
                // This machine's own dotlens config, from the fixture.
                "dotlens Folder left out (dotlens's own config and state) hidden",
                "gh Folder NotTracked",
                "other Folder NotTracked"
            ]
        );
        assert_eq!(
            summary(&list(&f, Some("~/.config/app"))),
            [
                ".DS_Store File left out (Logs, caches and runtime files) hidden",
                "a.toml File Included",
                "logs Folder left out (Logs, caches and runtime files) hidden",
                "skills Folder Ignored",
            ]
        );
        assert_eq!(
            summary(&list(&f, Some("~/.config/app/skills"))),
            ["other Folder Ignored", "review Folder Exception"]
        );
        let pi = list(&f, Some("~/.pi/agent"));
        assert_eq!(
            summary(&pi),
            [
                "extensions Folder NotTracked",
                "prompts Folder Suggested",
                "sessions Folder left out (pi, own folder) hidden",
                "settings.json File Included",
                "themes Folder OptedIn",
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
            ["a.toml File Included", "run.sh File Included script"]
        );
    }

    #[test]
    fn built_in_lists_name_their_reason_outside_tracked_folders_too() {
        let f = fixture();

        assert_eq!(
            summary(&list(&f, Some("~/.config/gh"))),
            ["hosts.yml File left out (shell, git, gh, npm, ssh, gpg) hidden"]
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
                ".config Folder HoldsTracked",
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
            ["a.toml File Included", "a.toml.backup File Included"],
            "a tracked copy is never hidden"
        );
    }

    #[test]
    fn a_left_out_path_in_the_folder_its_app_list_is_rooted_at_says_so() {
        let f = Fixture::new(MANIFEST, &["base"]);
        for path in [
            ".claude/settings.json",
            ".claude/projects/p.jsonl",
            ".claude/skills/x/logs/a.log",
        ] {
            f.live(path, "x");
        }

        assert_eq!(
            summary(&list(&f, Some("~/.claude"))),
            [
                "projects Folder left out (Claude Code, own folder) hidden",
                "settings.json File NotTracked",
                "skills Folder NotTracked",
            ]
        );
        assert_eq!(
            summary(&list(&f, Some("~/.claude/skills/x"))),
            ["logs Folder left out (Logs, caches and runtime files) hidden"],
            "a generic list isn't the app's own"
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
                reason: "shell, git, gh, npm, ssh, gpg".into()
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

    /// Each path in `dir` with its recipe and whether its entry takes only part of it.
    fn partly(f: &Fixture, dir: Option<&str>) -> Vec<(String, Option<String>, bool)> {
        list(f, dir)
            .nodes
            .into_iter()
            .map(|node| (node.path.to_string(), node.recipe, node.partial))
            .collect()
    }

    #[test]
    fn an_entry_that_takes_only_some_of_its_folder_says_so() {
        let f = Fixture::new(
            r#"version = 1
[profiles.base]

[[entry]]
profile = "base"
target = "~/.picked"
include = ["config"]

[[entry]]
profile = "base"
target = "~/.whole"
ignore = ["scratch/"]
"#,
            &["base"],
        );
        f.live(".picked/config", "x").live(".whole/config", "x");

        let nodes = partly(&f, None);
        assert!(
            nodes.contains(&("~/.picked".into(), None, true)),
            "{nodes:?}"
        );
        assert!(
            nodes.contains(&("~/.whole".into(), None, false)),
            "ignoring something is a choice about the whole: {nodes:?}"
        );
    }

    #[test]
    fn a_recipe_folder_is_whole_with_its_list_and_partial_without_some_of_it() {
        let claude = |lists: &str| {
            let f = Fixture::new(
                &format!(
                    "version = 1\n[profiles.base]\n\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.claude\"\n{lists}"
                ),
                &["base"],
            );
            f.live(".claude/settings.json", "{}");
            partly(&f, None)
                .into_iter()
                .find(|(path, ..)| path == "~/.claude")
                .map(|(_, recipe, partial)| (recipe, partial))
                .unwrap()
        };
        let pin = "recipe = { name = \"claude\", version = 1 }\n";
        let all = "include = [\"CLAUDE.md\", \"settings.json\", \"keybindings.json\", \"statusline*.sh\"]\n";
        let recipe = Some("claude".to_string());
        assert_eq!(claude(&format!("{pin}{all}")), (recipe.clone(), false));
        assert_eq!(
            claude(&format!("{pin}{all}added = [\"skills/\"]\n")),
            (recipe.clone(), false),
            "more than the recipe is still all of it"
        );
        assert_eq!(
            claude(&format!("{pin}{all}ignore = [\"/settings.json\"]\n")),
            (recipe.clone(), true)
        );
        assert_eq!(
            claude(&format!("{pin}include = [\"CLAUDE.md\"]\n")),
            (recipe, true)
        );
        assert_eq!(
            claude("include = [\"settings.json\"]\n"),
            (None, true),
            "an entry that doesn't use the recipe doesn't claim it"
        );
    }
}
