//! Reads what's live on this machine for one entry: every file and symlink the rules let through,
//! with its hash and mode. Links are reported as links and never followed.

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::Result;
use crate::manifest::Entry;
use crate::paths::{HomePath, Mode};
use crate::rules::Rules;

/// What's live for one entry, sorted by path.
#[derive(Debug, Default)]
pub struct Scan {
    pub items: Vec<Item>,
    /// Paths that couldn't be read. The rest of the scan still counts.
    pub issues: Vec<Issue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub path: HomePath,
    pub kind: ItemKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemKind {
    File {
        /// Hex SHA-256 of the bytes.
        sha256: String,
        mode: Mode,
    },
    Symlink {
        /// The link's target as written, which may be relative or point anywhere.
        target: String,
        /// Hex SHA-256 of `target`, so links compare like files.
        sha256: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum Issue {
    /// Paths become keys in TOML and JSON, which need UTF-8.
    #[error("`{}` has a name that isn't UTF-8; rename it to track it", .0.display())]
    NonUtf8Name(PathBuf),

    #[error("can't read `{}`: {source}", path.display())]
    Unreadable { path: PathBuf, source: io::Error },

    /// Sockets, FIFOs and devices aren't config.
    #[error("`{}` isn't a file, folder or link; skipped", .0.display())]
    NotAFile(PathBuf),

    /// The data repo has uncommitted changes here, so the snapshot is half-written.
    #[error("`{}` has uncommitted changes in the data repo; commit or discard them", .0.display())]
    UncommittedInRepo(PathBuf),

    /// Its files here belong to wherever the link goes.
    #[error("`{}` is a link here and a folder in the data repo, so its files aren't compared; put a folder back, or ignore it", .0.display())]
    LinkedFolder(PathBuf),
}

impl Issue {
    pub fn path(&self) -> &Path {
        match self {
            Issue::NonUtf8Name(path)
            | Issue::NotAFile(path)
            | Issue::UncommittedInRepo(path)
            | Issue::LinkedFolder(path) => path,
            Issue::Unreadable { path, .. } => path,
        }
    }
}

/// Scans one entry under `home`. A target that doesn't exist yields an empty scan: that's a
/// state for the compare, not an error. Errors are only for patterns that don't compile.
pub fn scan(entry: &Entry, home: &Path) -> Result<Scan> {
    let root = entry.target.under(home);
    let mut scan = Scan::default();
    let metadata = match fs::symlink_metadata(&root) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(scan),
        Err(source) => {
            scan.issues.push(Issue::Unreadable { path: root, source });
            return Ok(scan);
        }
    };

    let rules = Rules::for_entry(entry, home, metadata.is_dir())?;
    if rules.excludes(&root, metadata.is_dir()) {
        return Ok(scan);
    }
    if !metadata.is_dir() {
        scan.add(home, &root, metadata.file_type());
        return Ok(scan);
    }

    let mut walk = WalkDir::new(&root)
        .follow_links(false)
        .min_depth(1)
        .into_iter()
        .filter_entry(|dent| !rules.prunes(dent.path(), dent.file_type().is_dir()));
    while let Some(next) = walk.next() {
        let dent = match next {
            Ok(dent) => dent,
            Err(err) => {
                let path = err.path().unwrap_or(&root).to_path_buf();
                let source = err
                    .into_io_error()
                    .unwrap_or_else(|| io::Error::other("folder walk failed"));
                scan.issues.push(Issue::Unreadable { path, source });
                continue;
            }
        };
        if dent.file_type().is_dir() {
            if home_path(home, dent.path()).is_none() {
                scan.issues.push(Issue::NonUtf8Name(dent.into_path()));
                walk.skip_current_dir();
            }
            continue;
        }
        if rules.includes(dent.path()) {
            scan.add(home, dent.path(), dent.file_type());
        }
    }

    scan.items
        .sort_by(|a, b| a.path.relative().cmp(b.path.relative()));
    Ok(scan)
}

/// True when `entry`'s lists take a file or link at or under `path`: names only, stopping at the
/// first, so it's quick in a big folder.
pub(crate) fn takes_any(entry: &Entry, home: &Path, path: &HomePath) -> Result<bool> {
    let root = path.under(home);
    let Ok(metadata) = fs::symlink_metadata(&root) else {
        return Ok(false);
    };
    let rules = Rules::for_entry(entry, home, entry.target.under(home).is_dir())?;
    let takes = |path: &Path| !rules.excludes(path, false) && rules.includes(path);
    if !metadata.is_dir() {
        return Ok(takes(&root));
    }
    Ok(WalkDir::new(&root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|dent| !rules.prunes(dent.path(), dent.file_type().is_dir()))
        .filter_map(|dent| dent.ok())
        .any(|dent| !dent.file_type().is_dir() && takes(dent.path())))
}

impl Scan {
    fn add(&mut self, home: &Path, path: &Path, file_type: fs::FileType) {
        let Some(home_path) = home_path(home, path) else {
            self.issues.push(Issue::NonUtf8Name(path.to_path_buf()));
            return;
        };
        let kind = if file_type.is_symlink() {
            read_link(path)
        } else if file_type.is_file() {
            read_file(path)
        } else {
            self.issues.push(Issue::NotAFile(path.to_path_buf()));
            return;
        };
        match kind {
            Ok(kind) => self.items.push(Item {
                path: home_path,
                kind,
            }),
            Err(issue) => self.issues.push(issue),
        }
    }
}

fn read_link(path: &Path) -> std::result::Result<ItemKind, Issue> {
    let target = fs::read_link(path).map_err(|source| Issue::Unreadable {
        path: path.to_path_buf(),
        source,
    })?;
    let target = target
        .to_str()
        .ok_or_else(|| Issue::NonUtf8Name(path.to_path_buf()))?
        .to_string();
    Ok(ItemKind::Symlink {
        sha256: hex(&Sha256::digest(target.as_bytes())),
        target,
    })
}

fn read_file(path: &Path) -> std::result::Result<ItemKind, Issue> {
    let unreadable = |source| Issue::Unreadable {
        path: path.to_path_buf(),
        source,
    };
    let mut file = File::open(path).map_err(unreadable)?;
    let mode = file.metadata().map_err(unreadable)?.permissions().mode();
    let mut hasher = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(unreadable)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(ItemKind::File {
        sha256: hex(&hasher.finalize()),
        mode: Mode::from_bits(mode),
    })
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `path` relative to `home` as a [`HomePath`], or `None` when it isn't UTF-8.
fn home_path(home: &Path, path: &Path) -> Option<HomePath> {
    let relative = path.strip_prefix(home).ok()?.to_str()?;
    HomePath::try_from(format!("~/{relative}")).ok()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use super::*;
    use crate::manifest::RecipePin;
    use crate::paths::ProfileName;

    struct Home(TempDir);

    impl Home {
        fn new() -> Home {
            Home(TempDir::new().unwrap())
        }

        fn path(&self) -> &Path {
            self.0.path()
        }

        fn put(&self, relative: &str, contents: &str) -> &Home {
            let path = self.path().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
            self
        }

        fn put_all(&self, relatives: &[&str]) -> &Home {
            for relative in relatives {
                self.put(relative, relative);
            }
            self
        }

        fn link(&self, relative: &str, target: &str) -> &Home {
            let path = self.path().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            symlink(target, path).unwrap();
            self
        }

        fn scan(&self, entry: &Entry) -> Scan {
            scan(entry, self.path()).unwrap()
        }

        fn paths(&self, entry: &Entry) -> Vec<String> {
            let scan = self.scan(entry);
            assert!(scan.issues.is_empty(), "{:?}", scan.issues);
            scan.items
                .iter()
                .map(|item| item.path.relative().to_string())
                .collect()
        }
    }

    fn entry(target: &str) -> Entry {
        Entry {
            profile: ProfileName::try_from("base".to_string()).unwrap(),
            target: HomePath::try_from(target.to_string()).unwrap(),
            target_linux: None,
            recipe: None,
            include: Vec::new(),
            added: Vec::new(),
            ignore: Vec::new(),
        }
    }

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(ToString::to_string).collect()
    }

    // SHA-256 of "hello".
    const HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

    #[test]
    fn a_single_file_is_hashed_with_its_mode() {
        let home = Home::new();
        home.put(".zshrc", "hello");
        fs::set_permissions(
            home.path().join(".zshrc"),
            fs::Permissions::from_mode(0o640),
        )
        .unwrap();

        let scan = home.scan(&entry("~/.zshrc"));

        assert_eq!(
            scan.items,
            [Item {
                path: HomePath::try_from("~/.zshrc".to_string()).unwrap(),
                kind: ItemKind::File {
                    sha256: HELLO.into(),
                    mode: Mode::try_from("0640".to_string()).unwrap(),
                },
            }]
        );
    }

    #[test]
    fn a_missing_target_scans_empty() {
        let home = Home::new();

        let scan = home.scan(&entry("~/.zshrc"));

        assert!(scan.items.is_empty() && scan.issues.is_empty());
    }

    #[test]
    fn a_plain_folder_yields_every_file_sorted() {
        let home = Home::new();
        home.put_all(&[
            ".config/herdr/config.toml",
            ".config/herdr/themes/dark.toml",
            ".config/herdr/a.json",
        ]);
        fs::create_dir_all(home.path().join(".config/herdr/empty")).unwrap();

        assert_eq!(
            home.paths(&entry("~/.config/herdr")),
            [
                ".config/herdr/a.json",
                ".config/herdr/config.toml",
                ".config/herdr/themes/dark.toml",
            ]
        );
    }

    #[test]
    fn the_entry_ignore_list_applies_relative_to_the_target() {
        let home = Home::new();
        home.put_all(&[
            ".config/herdr/config.toml",
            ".config/herdr/history/today.txt",
            ".config/herdr/sub/history/kept.txt",
            ".config/herdr/notes.md",
        ]);
        let mut herdr = entry("~/.config/herdr");
        herdr.ignore = strings(&["/history/", "*.md"]);

        assert_eq!(
            home.paths(&herdr),
            [
                ".config/herdr/config.toml",
                ".config/herdr/sub/history/kept.txt",
            ]
        );
    }

    #[test]
    fn an_exception_brings_back_a_path_inside_an_ignored_folder_and_the_last_match_wins() {
        let home = Home::new();
        home.put_all(&[
            ".app/top.md",
            ".app/skills/other/b.md",
            ".app/skills/review/a.md",
            ".app/skills/review/deep/c.md",
            ".app/skills/review/draft.md",
            ".app/skills/review/node_modules/x.js",
            ".app/notes/keep.md",
            ".app/notes/skip.md",
        ]);
        let mut app = entry("~/.app");
        app.ignore = strings(&[
            "/skills/",
            "!/skills/review/",
            "/skills/review/draft.md",
            "/notes/",
            "!/notes/keep.md",
        ]);

        assert_eq!(
            home.paths(&app),
            [
                ".app/notes/keep.md",
                ".app/skills/review/a.md",
                ".app/skills/review/deep/c.md",
                ".app/top.md",
            ],
            "built-in lists still leave node_modules/ out"
        );
    }

    #[test]
    fn an_exception_never_brings_back_what_a_built_in_list_leaves_out() {
        let home = Home::new();
        home.put_all(&[".app/node_modules/pkg/index.js", ".app/a.toml"]);
        let mut app = entry("~/.app");
        app.ignore = strings(&["!/node_modules/"]);

        assert_eq!(home.paths(&app), [".app/a.toml"]);
    }

    #[test]
    fn a_recipe_folder_yields_only_its_allowlist() {
        let home = Home::new();
        home.put_all(&[
            ".pi/agent/settings.json",
            ".pi/agent/AGENTS.md",
            ".pi/agent/extensions/orca.ts",
            ".pi/agent/extensions/herdr/index.ts",
            ".pi/agent/extensions/herdr/node_modules/dep/index.js",
            ".pi/agent/sessions/one.jsonl",
            ".pi/agent/auth.json",
            ".pi/agent/models.json",
            ".pi/agent/unknown-new-thing.txt",
            ".pi/agent/sub/settings.json",
        ]);
        let mut pi = entry("~/.pi/agent");
        pi.recipe = Some(RecipePin {
            name: "pi".into(),
            version: 1,
        });
        pi.include = strings(&["settings.json", "AGENTS.md", "extensions/"]);

        assert_eq!(
            home.paths(&pi),
            [
                ".pi/agent/AGENTS.md",
                ".pi/agent/extensions/herdr/index.ts",
                ".pi/agent/extensions/orca.ts",
                ".pi/agent/settings.json",
            ]
        );
    }

    #[test]
    fn the_generic_deny_list_applies_at_any_depth() {
        let home = Home::new();
        home.put_all(&[
            ".config/tool/config.toml",
            ".config/tool/.env",
            ".config/tool/.env.local",
            ".config/tool/.env.example",
            ".config/tool/server.pem",
            ".config/tool/aws-credentials.ini",
            ".config/tool/my-secret.txt",
            ".config/tool/.pgpass",
            ".config/tool/run.log",
            ".config/tool/logs/a.txt",
            ".config/tool/deep/cache/x",
            ".config/tool/deep/node_modules/p/i.js",
            ".config/tool/deep/.DS_Store",
            ".config/tool/state.sqlite",
            ".config/tool/yarn.lock",
            ".config/tool/bun.lock",
            ".config/tool/package-lock.json",
            ".config/tool/edit.swp",
            ".config/tool/deep/kept.json",
        ]);

        assert_eq!(
            home.paths(&entry("~/.config/tool")),
            [
                ".config/tool/.env.example",
                ".config/tool/bun.lock",
                ".config/tool/config.toml",
                ".config/tool/deep/kept.json",
                ".config/tool/package-lock.json",
            ]
        );
    }

    // A skill cloned from git is tracked as plain files; its repo isn't.
    #[test]
    fn nested_git_folders_and_files_are_never_scanned() {
        let home = Home::new();
        home.put_all(&[
            ".config/app/plugin/main.lua",
            ".config/app/plugin/.git/config",
            ".config/app/plugin/.git/objects/ab/cdef",
            ".config/app/worktree/.git",
        ]);

        assert_eq!(
            home.paths(&entry("~/.config/app")),
            [".config/app/plugin/main.lua"]
        );
    }

    #[test]
    fn the_generic_deny_list_applies_to_a_single_file() {
        let home = Home::new();
        home.put(".netrc", "machine x password y");

        assert!(home.paths(&entry("~/.netrc")).is_empty());
    }

    #[test]
    fn claude_deny_list_is_rooted_at_its_folder() {
        let home = Home::new();
        home.put_all(&[
            ".claude/CLAUDE.md",
            ".claude/settings.json",
            ".claude/.credentials.json",
            ".claude/projects/p/session.jsonl",
            ".claude/history.jsonl",
            ".claude/daemon/control.key2",
            ".claude/skills/s/SKILL.md",
            ".claude/skills/s/projects/note.md",
            ".claude/skills/.trash/old/SKILL.md",
            ".claude/skills/s/draft.tmp.1a2b",
            ".claude/settings.json.bak.3",
        ]);

        assert_eq!(
            home.paths(&entry("~/.claude")),
            [
                ".claude/CLAUDE.md",
                ".claude/settings.json",
                ".claude/skills/s/SKILL.md",
                ".claude/skills/s/projects/note.md",
            ]
        );
    }

    #[test]
    fn what_claude_writes_at_the_top_of_its_folder_is_left_out() {
        let home = Home::new();
        home.put_all(&[
            ".claude/.last-cleanup",
            ".claude/.last-update-result.json",
            ".claude/daemon-auth-cooldown",
            ".claude/daemon-auth-status.json",
            ".claude/gh-pr-status-cache.json",
            ".claude/remote-settings.json",
            ".claude/remote-settings.json.synced-at",
            // The user's own, by the same names further in or close to them.
            ".claude/.gitignore",
            ".claude/keybindings.json",
            ".claude/skills/s/daemon-auth-notes.md",
        ]);

        assert_eq!(
            home.paths(&entry("~/.claude")),
            [
                ".claude/.gitignore",
                ".claude/keybindings.json",
                ".claude/skills/s/daemon-auth-notes.md",
            ]
        );
    }

    // Tracking a subfolder still gets its tool's rules, and a target inside a denied folder
    // yields nothing.
    #[test]
    fn tool_deny_lists_apply_to_subfolders_and_inside_denied_folders() {
        let home = Home::new();
        home.put_all(&[
            ".claude/skills/s/SKILL.md",
            ".claude/skills/.trash/old.md",
            ".claude/projects/p/a.jsonl",
        ]);

        assert_eq!(
            home.paths(&entry("~/.claude/skills")),
            [".claude/skills/s/SKILL.md"]
        );
        assert!(home.paths(&entry("~/.claude/projects")).is_empty());
    }

    #[test]
    fn pi_deny_list_applies_without_a_recipe() {
        let home = Home::new();
        home.put_all(&[
            ".pi/agent/settings.json",
            ".pi/agent/trust.json",
            ".pi/agent/install/pi",
            ".pi/agent/extensions/x/node_modules/d.js",
            ".pi/agent/extensions/x/index.ts",
        ]);

        assert_eq!(
            home.paths(&entry("~/.pi/agent")),
            [".pi/agent/extensions/x/index.ts", ".pi/agent/settings.json",]
        );
    }

    #[test]
    fn vscode_deny_list_applies_on_both_roots() {
        let home = Home::new();
        for root in ["Library/Application Support/Code/User", ".config/Code/User"] {
            home.put_all(&[
                &format!("{root}/settings.json"),
                &format!("{root}/globalStorage/state.json"),
                &format!("{root}/profiles/abc/workspaceStorage/x.json"),
                &format!("{root}/profiles/abc/settings.json"),
            ]);
        }

        assert_eq!(
            home.paths(&entry("~/Library/Application Support/Code/User")),
            [
                "Library/Application Support/Code/User/profiles/abc/settings.json",
                "Library/Application Support/Code/User/settings.json",
            ]
        );
        assert_eq!(
            home.paths(&entry("~/.config/Code/User")),
            [
                ".config/Code/User/profiles/abc/settings.json",
                ".config/Code/User/settings.json",
            ]
        );
    }

    #[test]
    fn home_level_deny_list_covers_ssh_gpg_and_history() {
        let home = Home::new();
        home.put_all(&[
            ".ssh/config",
            ".ssh/id_ed25519",
            ".ssh/id_ed25519.pub",
            ".ssh/host_key",
            ".ssh/known_hosts",
            ".gnupg/gpg.conf",
            ".gnupg/gpg-agent.conf",
            ".gnupg/pubring.kbx",
            ".gnupg/private-keys-v1.d/k.key2",
            ".zsh_history",
            ".config/gh/config.yml",
            ".config/gh/hosts.yml",
        ]);

        assert_eq!(home.paths(&entry("~/.ssh")), [".ssh/config"]);
        assert_eq!(
            home.paths(&entry("~/.gnupg")),
            [".gnupg/gpg-agent.conf", ".gnupg/gpg.conf"]
        );
        assert!(home.paths(&entry("~/.zsh_history")).is_empty());
        assert_eq!(
            home.paths(&entry("~/.config/gh")),
            [".config/gh/config.yml"]
        );
    }

    #[test]
    fn symlinks_are_reported_as_links_not_followed() {
        let home = Home::new();
        home.put("real/settings.json", "{}");
        home.link(".config/app/settings.json", "../../real/settings.json");
        home.link(".config/app/linked-dir", "../../real");

        let scan = home.scan(&entry("~/.config/app"));

        let kinds: Vec<_> = scan
            .items
            .iter()
            .map(|item| (item.path.relative(), &item.kind))
            .collect();
        assert_eq!(kinds.len(), 2, "{kinds:?}");
        assert!(matches!(
            kinds[1],
            (".config/app/settings.json", ItemKind::Symlink { target, .. })
                if target == "../../real/settings.json"
        ));
        assert!(matches!(
            kinds[0],
            (".config/app/linked-dir", ItemKind::Symlink { .. })
        ));
    }

    #[test]
    fn a_target_that_is_a_link_is_one_link() {
        let home = Home::new();
        home.put("dotfiles/zshrc", "hello");
        home.link(".zshrc", "dotfiles/zshrc");

        let scan = home.scan(&entry("~/.zshrc"));

        assert_eq!(scan.items.len(), 1);
        let ItemKind::Symlink { target, sha256 } = &scan.items[0].kind else {
            panic!("{:?}", scan.items[0]);
        };
        assert_eq!(target, "dotfiles/zshrc");
        assert_ne!(sha256, HELLO);
    }

    #[test]
    fn symlink_loops_are_links_and_dont_hang() {
        let home = Home::new();
        home.link(".config/loop/a", "b");
        home.link(".config/loop/b", "a");
        home.link(".config/loop/self", ".");

        let paths = home.paths(&entry("~/.config/loop"));

        assert_eq!(
            paths,
            [".config/loop/a", ".config/loop/b", ".config/loop/self"]
        );
    }

    #[test]
    fn unreadable_files_and_folders_are_issues_and_the_rest_still_scans() {
        let home = Home::new();
        home.put_all(&[
            ".config/app/ok.toml",
            ".config/app/locked.toml",
            ".config/app/closed/inner.toml",
        ]);
        let chmod = |relative: &str, mode| {
            fs::set_permissions(home.path().join(relative), fs::Permissions::from_mode(mode))
                .unwrap()
        };
        chmod(".config/app/locked.toml", 0o000);
        chmod(".config/app/closed", 0o000);

        let scan = home.scan(&entry("~/.config/app"));
        chmod(".config/app/closed", 0o755);

        let paths: Vec<_> = scan.items.iter().map(|i| i.path.relative()).collect();
        assert_eq!(paths, [".config/app/ok.toml"]);
        assert_eq!(scan.issues.len(), 2, "{:?}", scan.issues);
        assert!(
            scan.issues
                .iter()
                .all(|issue| matches!(issue, Issue::Unreadable { .. }))
        );
    }

    // A target read as missing would be offered as deleted.
    #[test]
    fn a_target_in_a_folder_that_cant_be_opened_is_an_issue_not_missing() {
        let home = Home::new();
        home.put(".config/app/settings.json", "{}");
        let folder = home.path().join(".config/app");

        fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
        let scan = home.scan(&entry("~/.config/app/settings.json"));
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();

        assert!(
            matches!(&scan.issues[..], [Issue::Unreadable { path, .. }] if *path == folder.join("settings.json")),
            "{:?}",
            scan.issues
        );
    }

    #[test]
    fn non_utf8_relative_paths_are_rejected() {
        let home = Path::new("/h");
        let bad = home.join(OsStr::from_bytes(b".config/caf\xe9.toml"));

        assert_eq!(home_path(home, &bad), None);
        assert_eq!(
            home_path(home, &home.join(".config/café.toml"))
                .unwrap()
                .relative(),
            ".config/café.toml"
        );
    }

    // macOS (APFS) refuses non-UTF-8 names, so the end-to-end case runs on Linux only.
    #[cfg(target_os = "linux")]
    #[test]
    fn non_utf8_names_are_issues_and_the_rest_still_scans() {
        let home = Home::new();
        home.put(".config/app/ok.toml", "x");
        fs::write(
            home.path()
                .join(".config/app")
                .join(OsStr::from_bytes(b"caf\xe9.toml")),
            "x",
        )
        .unwrap();

        let scan = home.scan(&entry("~/.config/app"));

        assert_eq!(scan.items.len(), 1);
        assert!(matches!(scan.issues[..], [Issue::NonUtf8Name(_)]));
    }

    #[test]
    fn sockets_are_issues() {
        let home = Home::new();
        home.put(".config/app/ok.toml", "x");
        let _listener =
            std::os::unix::net::UnixListener::bind(home.path().join(".config/app/agent")).unwrap();

        let scan = home.scan(&entry("~/.config/app"));

        assert_eq!(scan.items.len(), 1);
        assert!(matches!(scan.issues[..], [Issue::NotAFile(_)]));
    }

    #[test]
    fn a_bad_ignore_pattern_is_an_error() {
        let home = Home::new();
        home.put(".config/app/ok.toml", "x");
        let mut app = entry("~/.config/app");
        app.ignore = strings(&["a{b"]);

        let err = scan(&app, home.path()).unwrap_err();

        assert!(err.to_string().contains("a{b"), "{err}");
    }
}
