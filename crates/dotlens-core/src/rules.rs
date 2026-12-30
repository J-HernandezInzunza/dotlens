//! Which paths under a tracked entry the engine looks at: the built-in deny lists,
//! then the entry's own `ignore`, then its `include` allowlist.
//!
//! Built-in deny lists always win; an entry's patterns can't bring a denied file back.

use std::path::{Path, PathBuf};

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::manifest::Entry;
use crate::paths::HomePath;
use crate::{Error, Result};

/// A named group of patterns: one category of the lists every tracked folder gets, or of the
/// names the track-more tree hides.
pub struct DenyGroup {
    /// What the patterns are, for showing the user.
    pub what: &'static str,
    /// What one path they match is, in a few words, for a row in a list.
    pub label: &'static str,
    pub patterns: &'static [&'static str],
}

/// Applied under every tracked folder (or next to a tracked file), at any depth. Order matters
/// across groups: a `!` pattern brings back what an earlier one left out.
pub const GENERIC_DENY: &[DenyGroup] = &[
    DenyGroup {
        what: "Secrets",
        label: "secret",
        patterns: &[
            ".env",
            ".env.*",
            "!.env.example",
            "*.pem",
            "*.key",
            "*.p12",
            "*.pfx",
            "*.keystore",
            "*.jks",
            "id_rsa*",
            "id_ed25519*",
            "id_ecdsa*",
            "id_dsa*",
            "*credentials*",
            "auth.json",
            "*-auth.json",
            ".netrc",
            ".pgpass",
            "*secret*",
        ],
    },
    DenyGroup {
        what: "A nested repo's own data (its files are tracked as plain files)",
        label: "git data",
        patterns: &[".git"],
    },
    DenyGroup {
        what: "Logs, caches and runtime files",
        label: "log or cache",
        patterns: &[
            "*.log",
            "*.log.[0-9]*",
            "logs/",
            "cache/",
            ".cache/",
            "tmp/",
            "node_modules/",
            "__pycache__/",
            "*.pyc",
            ".DS_Store",
        ],
    },
    DenyGroup {
        what: "State databases",
        label: "database",
        patterns: &[
            "*.sqlite",
            "*.sqlite3",
            "*.sqlite-*",
            "*.db",
            "*.db-shm",
            "*.db-wal",
            "*.vscdb*",
        ],
    },
    DenyGroup {
        what: "Locks and temp files (bun.lock pins packages, so it stays)",
        label: "temp file",
        patterns: &[
            "*.lock",
            "!bun.lock",
            "*.pid",
            "*.sock",
            "*.tmp",
            "*.tmp.*",
            "*~",
            "*.swp",
            "*.swo",
            "*.bak",
        ],
    },
];

/// A tool's deny list, rooted at the folder the tool owns. Patterns starting with `/` match only
/// at that folder's top level, so a skill's own `projects/` folder isn't caught by Claude's.
pub struct ToolDeny {
    pub tool: &'static str,
    /// See [`DenyGroup::label`].
    pub label: &'static str,
    /// Home-relative folders the patterns are rooted at; `""` is home itself.
    pub roots: &'static [&'static str],
    pub patterns: &'static [&'static str],
}

pub const TOOL_DENY: &[ToolDeny] = &[
    ToolDeny {
        tool: "Claude Code",
        label: "app data",
        roots: &[".claude"],
        patterns: &[
            "/.credentials.json",
            "/projects/",
            "/history.jsonl",
            "/file-history/",
            "/paste-cache/",
            "/image-cache/",
            "/uploads/",
            "/shell-snapshots/",
            "/session-env/",
            "/sessions/",
            "/todos/",
            "/statsig/",
            "/logs/",
            "/tasks/",
            "/plans/",
            "/debug/",
            "/child-logs/",
            "/feedback*/",
            "/usage-data/",
            "/backups/",
            "/cache/",
            "/stats-cache.json",
            "/remote-settings*.json*",
            "/policy-limits.json*",
            "/jobs/",
            "/daemon/",
            "/daemon-auth-cooldown",
            "/daemon-auth-status.json",
            "/plugins/",
            "/skills/.trash/",
            "/ide/",
            "/telemetry/",
            "/state/",
            "/transcripts/",
            "/teams/",
            "/.last-cleanup",
            "/.last-update-result.json",
            "/gh-pr-status-cache.json",
            "**/*.tmp.*",
            "/settings.json.bak*",
            "**/*.heapsnapshot",
        ],
    },
    ToolDeny {
        tool: "pi",
        label: "app data",
        roots: &[".pi/agent"],
        patterns: &[
            "/auth.json",
            "/mcp-auth.json",
            "/sessions/",
            "/trust.json",
            "/mcp.log*",
            "/tmp/",
            "/install/",
            "/npm/",
            "/bin/",
            "/cache/",
            "/models-store.json",
            "/extensions/**/node_modules/",
        ],
    },
    ToolDeny {
        tool: "VS Code",
        label: "app data",
        roots: &["Library/Application Support/Code/User", ".config/Code/User"],
        patterns: &[
            "/globalStorage/",
            "/workspaceStorage/",
            "/History/",
            "/sync/",
            "/profiles/*/globalStorage/",
            "/profiles/*/workspaceStorage/",
        ],
    },
    ToolDeny {
        tool: "shell, git, gh, npm, ssh, gpg",
        label: "app data",
        roots: &[""],
        patterns: &[
            "/.zsh_history",
            "/.bash_history",
            "/.zsh_sessions/",
            "/.zcompdump*",
            "/.zshrc.bak*",
            "/.git-credentials",
            "/.config/git/credentials",
            "/.config/gh/hosts.yml",
            "/.npm/",
            "/.ssh/id_*",
            "/.ssh/*_key",
            "/.ssh/known_hosts*",
            "/.gnupg/*",
            "!/.gnupg/gpg.conf",
            "!/.gnupg/gpg-agent.conf",
        ],
    },
    ToolDeny {
        tool: "Trash",
        label: "trash",
        roots: &[""],
        patterns: &["/.Trash/"],
    },
    ToolDeny {
        tool: "dotlens's own config and state",
        label: "dotlens's own",
        roots: &[""],
        patterns: &["/.config/dotlens/", "/.local/state/dotlens/"],
    },
];

/// Folders in home that hold a toolchain: hidden in the track-more tree until it shows
/// everything, but still trackable (`~/.cargo/config.toml` is config). Kept short on purpose.
pub const TOOLCHAINS: &[&str] = &[".cargo", ".rustup"];

/// Names that are never config by intent, hidden in the track-more tree at any depth until it
/// shows everything, but still trackable. `what` is how a row names them.
pub const HIDDEN_PATTERNS: &[DenyGroup] = &[
    DenyGroup {
        what: "backup copy",
        label: "backup copy",
        patterns: &["*.backup", "*.backup.*", "*.orig"],
    },
    DenyGroup {
        what: "macOS file",
        label: "macOS file",
        patterns: &[".CFUserTextEncoding", ".cups/"],
    },
];

/// [`HIDDEN_PATTERNS`], compiled.
pub(crate) struct HiddenNames {
    home: PathBuf,
    groups: Vec<(Gitignore, &'static str)>,
}

impl HiddenNames {
    pub(crate) fn new(home: &Path) -> Result<HiddenNames> {
        let groups = HIDDEN_PATTERNS
            .iter()
            .map(|group| Ok((compile(home, group.patterns)?, group.what)))
            .collect::<Result<_>>()?;
        Ok(HiddenNames {
            home: home.to_path_buf(),
            groups,
        })
    }

    /// What the file at `path` is when its name, or a folder's above it, is one the tree hides
    /// (`.cups/lpoptions` is a macOS file).
    pub(crate) fn why_file(&self, path: &Path) -> Option<&'static str> {
        let relative = relative_to(&self.home, path)?;
        self.groups
            .iter()
            .find(|(matcher, _)| {
                matcher
                    .matched_path_or_any_parents(relative, false)
                    .is_ignore()
            })
            .map(|(_, what)| *what)
    }

    /// What `path` is when its own name is one the tree hides; what's inside such a folder isn't.
    pub(crate) fn why(&self, path: &Path, is_dir: bool) -> Option<&'static str> {
        let relative = relative_to(&self.home, path)?;
        self.groups
            .iter()
            .find(|(matcher, _)| matcher.matched(relative, is_dir).is_ignore())
            .map(|(_, what)| *what)
    }
}

/// The compiled rules for one entry. Each matcher sees paths relative to its own root.
pub(crate) struct Rules {
    /// Built-in deny lists, then the entry's `ignore`.
    excludes: Vec<(PathBuf, Gitignore)>,
    /// How many of `excludes` are built-in lists, which no exception overrides.
    built_in: usize,
    /// Each built-in group and tool list on its own, with what it is, to say why a path is left
    /// out. The decision itself is `excludes`'.
    reasons: Reasons,
    target: PathBuf,
    /// The entry's `!` patterns, without the `!`.
    exceptions: Vec<String>,
    include: Option<(PathBuf, Gitignore)>,
}

impl Rules {
    pub(crate) fn for_entry(entry: &Entry, home: &Path, target_is_dir: bool) -> Result<Rules> {
        let target = entry.target.under(home);
        // A single file gets the generic list from the folder it sits in.
        let folder = if target_is_dir {
            target.clone()
        } else {
            target.parent().unwrap_or(home).to_path_buf()
        };

        let (mut excludes, reasons) = built_in(&folder, home)?;
        let built_in = excludes.len();
        let mut include = None;
        let mut exceptions = Vec::new();
        if target_is_dir {
            let ignore: Vec<&str> = entry.ignore.iter().map(String::as_str).collect();
            exceptions = ignore
                .iter()
                .filter_map(|p| p.strip_prefix('!'))
                .map(String::from)
                .collect();
            excludes.push((target.clone(), compile(&target, &ignore)?));
            if !entry.include.is_empty() {
                // An allowlist names paths from the target's top: `settings.json` means the one
                // at the top, not any `settings.json` below it. Opt-ins extend it.
                let anchored: Vec<String> = entry
                    .include
                    .iter()
                    .chain(&entry.added)
                    .map(|p| anchor(p))
                    .collect();
                let anchored: Vec<&str> = anchored.iter().map(String::as_str).collect();
                include = Some((target.clone(), compile(&target, &anchored)?));
            }
        }

        Ok(Rules {
            excludes,
            built_in,
            reasons,
            target,
            exceptions,
            include,
        })
    }

    /// The built-in lists alone, for paths in home outside every tracked folder; the generic
    /// list applies from home down.
    pub(crate) fn for_home(home: &Path) -> Result<Rules> {
        let (excludes, reasons) = built_in(home, home)?;
        Ok(Rules {
            built_in: excludes.len(),
            excludes,
            reasons,
            target: home.to_path_buf(),
            exceptions: Vec::new(),
            include: None,
        })
    }

    /// What the built-in list leaving this path out is (a generic group, or a tool's name);
    /// `None` when no built-in list leaves it out.
    pub(crate) fn built_in_reason(&self, path: &Path, is_dir: bool) -> Option<&'static str> {
        self.left_out_by(path, is_dir).map(|(what, _)| what)
    }

    /// [`Rules::built_in_reason`] in a few words: "secret", "log or cache".
    pub(crate) fn built_in_label(&self, path: &Path, is_dir: bool) -> Option<&'static str> {
        self.left_out_by(path, is_dir).map(|(_, label)| label)
    }

    /// What the built-in list leaving `path` out is, and its label.
    fn left_out_by(&self, path: &Path, is_dir: bool) -> Option<(&'static str, &'static str)> {
        if !matches_any(&self.excludes[..self.built_in], path, is_dir) {
            return None;
        }
        let reason = self.reasons.iter().find(|(root, matcher, ..)| {
            relative_to(root, path).is_some_and(|relative| {
                matcher
                    .matched_path_or_any_parents(relative, is_dir)
                    .is_ignore()
            })
        });
        // No list alone may leave out what they do together.
        Some(
            reason.map_or(("built-in lists", "app data"), |(_, _, what, label)| {
                (*what, *label)
            }),
        )
    }

    /// True when the entry's own `ignore` list leaves this path out, whatever the built-in lists
    /// say.
    pub(crate) fn ignored_by_entry(&self, path: &Path, is_dir: bool) -> bool {
        matches_any(&self.excludes[self.built_in..], path, is_dir)
    }

    /// True when a walk can skip `path` and everything below it: a built-in list leaves it out,
    /// or the entry's `ignore` does and no exception can sit below it. Like git, a path is
    /// judged by its closest match, but an excepted path inside an ignored folder is still found.
    pub(crate) fn prunes(&self, path: &Path, is_dir: bool) -> bool {
        if !self.excludes(path, is_dir) {
            return false;
        }
        let built_in = matches_any(&self.excludes[..self.built_in], path, is_dir);
        built_in || !is_dir || !self.may_hold_exception(path)
    }

    /// An exception names a path at or below the folder `dir`. One that isn't anchored at the
    /// target's top could match anywhere.
    fn may_hold_exception(&self, dir: &Path) -> bool {
        let Some(relative) = relative_to(&self.target, dir).and_then(Path::to_str) else {
            return false;
        };
        let below = format!("{}/", literal(relative));
        self.exceptions
            .iter()
            .any(|pattern| match pattern.strip_prefix('/') {
                Some(anchored) => anchored.starts_with(&below),
                None => true,
            })
    }

    /// True when a built-in list or the entry's `ignore` leaves this path out.
    pub(crate) fn excludes(&self, path: &Path, is_dir: bool) -> bool {
        matches_any(&self.excludes, path, is_dir)
    }

    /// True when the entry tracks the file or link at `path`, inside its folder.
    pub(crate) fn takes(&self, path: &Path) -> bool {
        !self.excludes(path, false) && self.includes(path)
    }

    /// True when the entry has no `include` list, or the file matches it.
    pub(crate) fn includes(&self, path: &Path) -> bool {
        self.includes_path(path, false)
    }

    /// [`Rules::includes`] for a file or a folder.
    pub(crate) fn includes_path(&self, path: &Path, is_dir: bool) -> bool {
        let Some((root, matcher)) = &self.include else {
            return true;
        };
        relative_to(root, path).is_some_and(|relative| {
            matcher
                .matched_path_or_any_parents(relative, is_dir)
                .is_ignore()
        })
    }
}

/// True when a pattern of `entry`'s allowlist is for the file `path` itself, not for a folder it's
/// in. A pattern that doesn't compile fails every scan already; it names nothing here.
pub(crate) fn names_file(entry: &Entry, home: &Path, path: &HomePath) -> bool {
    let patterns: Vec<String> = entry
        .include
        .iter()
        .chain(&entry.added)
        .map(|pattern| anchor(pattern))
        .collect();
    let patterns: Vec<&str> = patterns.iter().map(String::as_str).collect();
    let target = entry.target.under(home);
    let Ok(matcher) = compile(&target, &patterns) else {
        return false;
    };
    let live = path.under(home);
    relative_to(&target, &live).is_some_and(|inside| matcher.matched(inside, false).is_ignore())
}

/// The built-in lists for an entry whose generic list applies from `folder`: the combined
/// matchers that decide, and each group and tool list on its own with what it is.
type Matchers = Vec<(PathBuf, Gitignore)>;
/// Matchers with what each is, and in a few words, for saying why.
type Reasons = Vec<(PathBuf, Gitignore, &'static str, &'static str)>;
fn built_in(folder: &Path, home: &Path) -> Result<(Matchers, Reasons)> {
    let generic: Vec<&str> = GENERIC_DENY
        .iter()
        .flat_map(|group| group.patterns.iter().copied())
        .collect();
    let mut excludes = vec![(folder.to_path_buf(), compile(folder, &generic)?)];
    let mut reasons = Vec::new();
    for group in GENERIC_DENY {
        reasons.push((
            folder.to_path_buf(),
            compile(folder, group.patterns)?,
            group.what,
            group.label,
        ));
    }
    for list in TOOL_DENY {
        for root in list.roots {
            let root = home.join(root);
            let matcher = compile(&root, list.patterns)?;
            reasons.push((root.clone(), matcher.clone(), list.tool, list.label));
            excludes.push((root, matcher));
        }
    }
    Ok((excludes, reasons))
}

/// True when one of `matchers` leaves `path` out: its closest match is an ignore pattern.
fn matches_any(matchers: &[(PathBuf, Gitignore)], path: &Path, is_dir: bool) -> bool {
    matchers.iter().any(|(root, matcher)| {
        relative_to(root, path).is_some_and(|relative| {
            matcher
                .matched_path_or_any_parents(relative, is_dir)
                .is_ignore()
        })
    })
}

/// `path` below `root`, or `None` when it's `root` itself or outside it.
fn relative_to<'a>(root: &Path, path: &'a Path) -> Option<&'a Path> {
    path.strip_prefix(root)
        .ok()
        .filter(|relative| !relative.as_os_str().is_empty())
}

/// `path` as a pattern that means only itself: characters patterns give a meaning are escaped, a
/// leading `!` or `#` and a trailing space included.
pub(crate) fn literal(path: &str) -> String {
    let mut pattern = String::new();
    for (at, c) in path.char_indices() {
        let special = match c {
            '\\' | '*' | '?' | '[' | '{' | '}' => true,
            '!' | '#' => at == 0,
            ' ' => at + 1 == path.len(),
            _ => false,
        };
        if special {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern
}

pub(crate) fn anchor(pattern: &str) -> String {
    match pattern.strip_prefix('!') {
        Some(rest) => format!("!/{}", rest.trim_start_matches('/')),
        None => format!("/{}", pattern.trim_start_matches('/')),
    }
}

pub(crate) fn compile(root: &Path, patterns: &[&str]) -> Result<Gitignore> {
    let mut builder = GitignoreBuilder::new(root);
    for pattern in patterns {
        builder
            .add_line(None, pattern)
            .map_err(|source| Error::BadPattern {
                pattern: pattern.to_string(),
                source,
            })?;
    }
    builder.build().map_err(|source| Error::BadPattern {
        pattern: patterns.join(", "),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_lowercase_singular_and_short() {
        let labels = GENERIC_DENY
            .iter()
            .chain(HIDDEN_PATTERNS)
            .map(|group| group.label)
            .chain(TOOL_DENY.iter().map(|list| list.label));
        for label in labels {
            assert!(label.split(' ').count() <= 3, "{label}");
            // Only a product's name keeps its capitals.
            let words = label.replace("macOS", "macos");
            assert_eq!(words, words.to_lowercase());
        }
    }

    #[test]
    fn built_in_patterns_compile() {
        for group in GENERIC_DENY {
            compile(Path::new("/h"), group.patterns).unwrap();
        }
        for list in TOOL_DENY {
            compile(Path::new("/h"), list.patterns).unwrap();
        }
    }
}
