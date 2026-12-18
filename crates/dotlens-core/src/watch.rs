//! What a frontend watches to refresh when files change on disk: the folders to watch, and which
//! changed paths can change what status shows. Apps rewrite their config folders all the time,
//! mostly in places a scan leaves out (logs, caches, sessions), so changes are judged by the
//! same rules as the scan.

use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::Result;
use crate::context::Context;
use crate::rules::Rules;

/// A folder to watch, with everything below it or only its own entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchRoot {
    pub path: PathBuf,
    pub recursive: bool,
}

/// Where to watch, and the rules to judge a change by, as of the manifest it was made from.
/// Make it again after the manifest changes.
pub struct WatchPlan {
    roots: Vec<WatchRoot>,
    repo: PathBuf,
    entries: Vec<Watched>,
}

/// A tracked target of this machine, with the rules a scan of it uses (folders only).
struct Watched {
    target: PathBuf,
    rules: Option<Rules>,
    /// Not here yet: the folders that would hold it count, so the plan is made again once
    /// they appear.
    missing: bool,
}

/// git's files that move the branch (commits, pulls, resets) or say it stopped mid-merge,
/// mid-rebase, mid-cherry-pick or mid-revert. Objects, the index and logs only follow those.
const GIT_FILES: [&str; 5] = [
    "HEAD",
    "packed-refs",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
];
const GIT_FOLDERS: [&str; 3] = ["refs", "rebase-merge", "rebase-apply"];

impl Context {
    /// The data repo, every tracked folder this machine uses, and the folder holding each
    /// tracked file (or the closest folder that exists, for a target missing here).
    pub fn watch_plan(&self) -> Result<WatchPlan> {
        let home = &self.env().home;
        let mut roots = vec![WatchRoot {
            path: self.repo().to_path_buf(),
            recursive: true,
        }];
        let mut entries = Vec::new();
        let used = self
            .manifest()
            .entries
            .iter()
            .filter(|entry| self.config().profiles.contains(&entry.profile));
        for entry in used {
            let target = entry.target.under(home);
            // As the scan does: a link is a file, even when it points at a folder.
            let (rules, missing) = match fs::symlink_metadata(&target) {
                Ok(metadata) if metadata.is_dir() => {
                    roots.push(WatchRoot {
                        path: target.clone(),
                        recursive: true,
                    });
                    (Some(Rules::for_entry(entry, home, true)?), false)
                }
                Ok(_) => {
                    if let Some(parent) = target.parent() {
                        roots.push(WatchRoot {
                            path: parent.to_path_buf(),
                            recursive: false,
                        });
                    }
                    (None, false)
                }
                Err(_) => {
                    if let Some(folder) = target.ancestors().skip(1).find(|dir| dir.is_dir()) {
                        roots.push(WatchRoot {
                            path: folder.to_path_buf(),
                            recursive: false,
                        });
                    }
                    (None, true)
                }
            };
            entries.push(Watched {
                target,
                rules,
                missing,
            });
        }
        roots.sort_by(|a, b| (&a.path, !a.recursive).cmp(&(&b.path, !b.recursive)));
        // One watch per folder; a whole-folder watch covers its own entries.
        roots.dedup_by(|later, kept| later.path == kept.path);
        Ok(WatchPlan {
            roots,
            repo: self.repo().to_path_buf(),
            entries,
        })
    }
}

impl WatchPlan {
    pub fn roots(&self) -> &[WatchRoot] {
        &self.roots
    }

    /// True when a change at `path` (made, changed, removed or renamed) can change what status
    /// shows: a file a scan of its entry would take, a tracked target itself, or a file in the
    /// data repo (git's own files only where they move the branch or pause it mid-merge).
    pub fn affects_status(&self, path: &Path) -> bool {
        if let Ok(inside) = path.strip_prefix(&self.repo) {
            let mut parts = inside.components().map(|part| match part {
                Component::Normal(name) => name.to_str().unwrap_or_default(),
                _ => "",
            });
            if parts.next() != Some(".git") {
                return true;
            }
            return match (parts.next(), parts.next()) {
                (Some(file), None) => GIT_FILES.contains(&file),
                (Some(folder), Some(_)) => GIT_FOLDERS.contains(&folder),
                _ => false,
            };
        }
        self.entries.iter().any(|watched| {
            if path == watched.target || watched.missing && watched.target.starts_with(path) {
                return true;
            }
            let Some(rules) = &watched.rules else {
                return false;
            };
            if !path.starts_with(&watched.target) {
                return false;
            }
            let taken = |is_dir| !rules.excludes(path, is_dir) && rules.includes_path(path, is_dir);
            match fs::symlink_metadata(path) {
                Ok(metadata) => taken(metadata.is_dir()),
                // Gone: it may have been either.
                Err(_) => taken(false) || taken(true),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::tests::Fixture;

    const MANIFEST: &str = r#"version = 1
[profiles.base]
[profiles.work]
[[entry]]
profile = "base"
target = "~/.config/app"
ignore = ["/cache/"]
[[entry]]
profile = "base"
target = "~/.config/gh"
include = ["config.yml"]
[[entry]]
profile = "base"
target = "~/.zshrc"
[[entry]]
profile = "base"
target = "~/.gitconfig"
[[entry]]
profile = "base"
target = "~/.config/missing/app.toml"
[[entry]]
profile = "work"
target = "~/.config/work"
"#;

    fn fixture() -> Fixture {
        let fx = Fixture::new(MANIFEST, &["base"]);
        fx.live(".config/app/settings.toml", "x")
            .live(".config/gh/config.yml", "x")
            .live(".config/work/a.toml", "x")
            .live(".zshrc", "x")
            .live(".gitconfig", "x");
        fx
    }

    fn plan(fx: &Fixture) -> WatchPlan {
        Context::load(fx.env.clone()).unwrap().watch_plan().unwrap()
    }

    #[test]
    fn it_watches_tracked_folders_whole_the_folders_holding_tracked_files_and_the_repo() {
        let fx = fixture();
        let home = &fx.env.home;
        let root = |path: PathBuf, recursive| WatchRoot { path, recursive };

        let mut roots = plan(&fx).roots().to_vec();
        roots.sort_by(|a, b| a.path.cmp(&b.path));

        let mut expected = vec![
            // ~/.zshrc and ~/.gitconfig share one watch of home's own entries.
            root(home.clone(), false),
            root(home.join(".config/app"), true),
            // The missing target's closest folder that exists; another profile's isn't watched.
            root(home.join(".config"), false),
            root(home.join(".config/gh"), true),
            root(fx.repo.clone(), true),
        ];
        expected.sort_by(|a, b| a.path.cmp(&b.path));
        assert_eq!(roots, expected);
    }

    #[test]
    fn a_change_counts_when_a_scan_would_take_the_file() {
        let fx = fixture();
        let plan = plan(&fx);
        let home = |relative: &str| fx.env.home.join(relative);

        for (path, counts) in [
            (".config/app/settings.toml", true),
            // New, or removed: judged by the rules, not by what's there.
            (".config/app/themes/new.toml", true),
            (".config/app/gone.toml", true),
            // The entry's ignore, and the built-in lists.
            (".config/app/cache/blob", false),
            (".config/app/node_modules/x/index.js", false),
            (".config/app/.DS_Store", false),
            // The allowlist.
            (".config/gh/config.yml", true),
            (".config/gh/hosts.yml", false),
            // Tracked files, and the folder of one missing here.
            (".zshrc", true),
            (".gitconfig", true),
            (".config/missing", true),
            (".config/missing/app.toml", true),
            (".config/missing/other.toml", false),
            // Untracked, or tracked for a profile this machine doesn't use.
            (".bashrc", false),
            (".config/other/x.toml", false),
            (".config/work/a.toml", false),
        ] {
            assert_eq!(plan.affects_status(&home(path)), counts, "{path}");
        }
    }

    #[test]
    fn in_the_repo_its_files_count_and_git_only_where_the_branch_moves_or_pauses() {
        let fx = fixture();
        let plan = plan(&fx);
        let repo = |relative: &str| fx.repo.join(relative);

        for (path, counts) in [
            ("dotlens.toml", true),
            ("base/.zshrc", true),
            (".git/HEAD", true),
            (".git/refs/heads/main", true),
            (".git/refs/remotes/origin/main", true),
            (".git/packed-refs", true),
            (".git/MERGE_HEAD", true),
            (".git/rebase-merge/done", true),
            (".git/objects/ab/cdef", false),
            (".git/index", false),
            (".git/logs/HEAD", false),
            (".git/index.lock", false),
        ] {
            assert_eq!(plan.affects_status(&repo(path)), counts, "{path}");
        }
    }
}
