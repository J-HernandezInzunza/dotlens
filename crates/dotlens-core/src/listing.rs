//! The home folder as a frontend's tree shows it: one folder at a time, each path with what
//! dotlens does with it. Reads names, types and modes, and a file's first two bytes (a `#!`),
//! never more; never goes into folders that aren't config: non-dot folders are listed only on
//! the way to something tracked or a recipe's folder, and links are never followed.

use std::fs;
use std::io;
use std::path::Path;

use serde::Serialize;

use crate::context::Context;
use crate::manifest::Entry;
use crate::paths::HomePath;
use crate::recipes::recipes;
use crate::rules::{HiddenNames, Rules, TOOLCHAINS};
use crate::scripts::is_script;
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
    /// The built-in recipe whose folder this is.
    pub recipe: Option<String>,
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

impl Context {
    /// The paths in `dir` (home itself when `None`) as the tree lists them. At home's top: every
    /// dot entry, and non-dot folders leading to something tracked or to a recipe's folder.
    /// Below a dot folder, a tracked path or a recipe's folder: everything. Elsewhere: only the
    /// way to those.
    pub fn list_home(&self, dir: Option<&HomePath>) -> Result<Listing> {
        let home = &self.env.home;
        let folder = dir.map_or_else(|| home.clone(), |dir| dir.under(home));
        let entries: Vec<&Entry> = self
            .manifest
            .entries
            .iter()
            .filter(|entry| self.config.profiles.contains(&entry.profile))
            .collect();
        // What makes a non-dot folder worth listing: something tracked, or a recipe's folder
        // that exists here.
        let recipe_folders: Vec<(HomePath, &str)> = recipes()
            .iter()
            .flat_map(|recipe| {
                std::iter::once(&recipe.target)
                    .chain(&recipe.target_linux)
                    .filter_map(|target| HomePath::try_from(format!("~/{target}")).ok())
                    .map(|target| (target, recipe.name.as_str()))
            })
            .collect();
        let anchors: Vec<&HomePath> = entries
            .iter()
            .map(|entry| &entry.target)
            .chain(
                recipe_folders
                    .iter()
                    .map(|(target, _)| target)
                    .filter(|target| target.under(home).exists()),
            )
            .collect();
        let leads_to = |path: &HomePath| {
            anchors
                .iter()
                .any(|anchor| *anchor == path || path.contains(anchor))
        };
        let inside_anchor = |path: &HomePath| anchors.iter().any(|anchor| anchor.contains(path));
        let free = |path: &HomePath| {
            path.relative().starts_with('.') || inside_anchor(path) || anchors.contains(&path)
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
        let home_rules = Rules::for_home(home)?;
        let hidden_names = HiddenNames::new(home)?;
        let mut entry_rules: Vec<(HomePath, Rules)> = Vec::new();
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

            let (status, entry) = if entries.iter().any(|entry| entry.target == path) {
                (NodeStatus::Tracked, None)
            } else if let Some(entry) = entries.iter().find(|entry| entry.target.contains(&path)) {
                if !entry_rules
                    .iter()
                    .any(|(target, _)| *target == entry.target)
                {
                    let rules = Rules::for_entry(entry, home, true)?;
                    entry_rules.push((entry.target.clone(), rules));
                }
                let (_, rules) = entry_rules
                    .iter()
                    .find(|(target, _)| *target == entry.target)
                    .expect("just added");
                let status = self.inside_status(entry, rules, &path, &live, is_dir);
                (status, Some(entry.target.clone()))
            } else if entries.iter().any(|entry| path.contains(&entry.target)) {
                (NodeStatus::HoldsTracked, None)
            } else {
                let status = match home_rules.built_in_reason_at(&live, is_dir) {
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
                hidden_names.why(&live, is_dir).map(String::from)
            };
            let hidden = why_hidden.is_some() || matches!(status, NodeStatus::LeftOut { .. });
            let recipe = recipe_folders
                .iter()
                .find(|(target, _)| *target == path)
                .map(|(_, name)| name.to_string());
            let script = kind == NodeKind::File && is_script(&live);
            nodes.push(Node {
                path,
                kind,
                status,
                entry,
                recipe,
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

    /// What `entry`'s lists do with `path`, inside its folder.
    fn inside_status(
        &self,
        entry: &Entry,
        rules: &Rules,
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
        if is_dir && self.available(entry).contains(path) {
            return NodeStatus::Suggested;
        }
        NodeStatus::NotTracked
    }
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
}
