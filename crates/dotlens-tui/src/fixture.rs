//! A main screen's data built by hand, shaped like the scenario the screens were designed on:
//! two files to capture, three to apply, one conflict, new files in a tracked folder and a
//! folder of new files.

use std::collections::BTreeMap;

use dotlens_core::secrets::Finding;
use dotlens_core::view::{Elsewhere, Header, Inventory, Upstream};
use dotlens_core::{
    AllowedSecret, BaseKind, ConflictDiff, FileDiff, FileState, FileStatus, Found, HomePath, Hunk,
    Inside, LeftOutEntry, LeftOutReason, Line, LineKind, Listing, Membership, Mode, Node, NodeKind,
    NodeStatus, Outcome, Overview, PathChoices, Preview, RepoState, Row, Side, State,
};

use crate::app::{Data, Settings};
use crate::dialog::{Confirm, Plan};
use crate::pane::{blank, cut, prose};

pub(crate) fn path(path: &str) -> HomePath {
    HomePath::try_from(path.to_string()).unwrap()
}

fn file(path_: &str, state: State, changed_by: Option<&str>) -> FileStatus {
    let present = || {
        Some(FileState::File {
            sha256: "0".repeat(64),
            mode: Mode::try_from("0644".to_string()).unwrap(),
        })
    };
    let (live, snapshot) = match state {
        State::Untracked => (present(), None),
        State::MissingHere | State::DeletedHere => (None, present()),
        State::DeletedThere => (present(), None),
        _ => (present(), present()),
    };
    FileStatus {
        profile: "base".to_string().try_into().unwrap(),
        path: path(path_),
        repo_path: format!("base/{}", &path_[2..]),
        live,
        snapshot,
        state,
        changed_by: changed_by.map(str::to_string),
        also_in: None,
    }
}

pub(crate) fn row(path: &str, state: State, changed_by: Option<&str>) -> Row {
    let file = file(path, state, changed_by);
    Row {
        actions: file.state.actions().to_vec(),
        capture: None,
        restore: None,
        folder: None,
        file,
    }
}

/// A new file that came with the tracked `~/.config/herdr`, `folder` the one it's in there.
fn new_file(path_: &str, folder: Option<&str>) -> Row {
    Row {
        folder: folder.map(path),
        ..row(path_, State::Untracked, None)
    }
}

/// A diff from `lines`, each starting with ` `, `-` or `+`.
pub(crate) fn diff(repo_path: &str, start: (usize, usize), lines: &[&str]) -> FileDiff {
    let text = Side::Text {
        mode: Mode::try_from("0644".to_string()).unwrap(),
    };
    let lines: Vec<Line> = lines
        .iter()
        .map(|line| {
            let (mark, text) = line.split_at(1);
            Line {
                kind: match mark {
                    "-" => LineKind::Removed,
                    "+" => LineKind::Added,
                    _ => LineKind::Context,
                },
                text: text.to_string(),
            }
        })
        .collect();
    let old_len = lines.iter().filter(|l| l.kind != LineKind::Added).count();
    let new_len = lines.iter().filter(|l| l.kind != LineKind::Removed).count();
    FileDiff {
        repo_path: repo_path.to_string(),
        old: if start.0 == 0 {
            Side::Absent
        } else {
            text.clone()
        },
        new: if start.1 == 0 { Side::Absent } else { text },
        hunks: vec![Hunk {
            old_start: start.0,
            old_len,
            new_start: start.1,
            new_len,
            lines,
        }],
    }
}

pub(crate) fn scenario() -> Data {
    let changed = State::ChangedHere { mode_only: false };
    let there = State::ChangedThere { mode_only: false };
    let conflict = State::Conflict {
        first_sync: false,
        mode_only: false,
        mergeable: true,
    };
    let themes = Some("~/.config/herdr/themes");
    let overview = Overview {
        header: Header {
            machine: "mini".to_string().try_into().unwrap(),
            profiles: vec!["base".to_string().try_into().unwrap()],
        },
        capture: vec![
            row("~/.config/gh/config.yml", changed, None),
            new_file("~/.config/herdr/keys.toml", None),
            new_file("~/.config/herdr/themes/dawn.toml", themes),
            new_file("~/.config/herdr/themes/dusk.toml", themes),
            row("~/.gitconfig", changed, None),
        ],
        restore: vec![
            row("~/.claude/settings.json", there, Some("laptop")),
            row(
                "~/.config/herdr/config.toml",
                State::MissingHere,
                Some("laptop"),
            ),
            row("~/.npmrc", State::DeletedThere, Some("laptop")),
        ],
        conflicts: vec![row("~/.zshrc", conflict, Some("laptop"))],
        cant_compare: Vec::new(),
        in_sync: [
            "~/.bashrc",
            "~/.claude/CLAUDE.md",
            "~/.config/starship.toml",
        ]
        .into_iter()
        .map(|p| row(p, State::Clean { record_base: false }, None))
        .collect(),
    };
    let mut diffs = BTreeMap::new();
    let mut add = |p: &str, d: FileDiff| {
        diffs.insert(path(p), Ok(d));
    };
    add(
        "~/.gitconfig",
        diff(
            "base/.gitconfig",
            (1, 1),
            &[
                " [core]",
                "     pager = delta",
                "+[pull]",
                "+    rebase = true",
            ],
        ),
    );
    add(
        "~/.config/gh/config.yml",
        diff(
            "base/.config/gh/config.yml",
            (1, 1),
            &[
                " git_protocol: ssh",
                "-editor: nvim",
                "+editor: hx",
                "+hosts:",
                "+    oauth_token: ****",
            ],
        ),
    );
    add(
        "~/.claude/settings.json",
        diff(
            "base/.claude/settings.json",
            (1, 1),
            &[
                " {",
                "-  \"model\": \"sonnet\",",
                "+  \"model\": \"opus\",",
                "   \"theme\": \"dark\"",
                " }",
            ],
        ),
    );
    add(
        "~/.npmrc",
        diff(
            "base/.npmrc",
            (1, 0),
            &["-registry=https://registry.npmjs.org/", "-save-exact=true"],
        ),
    );
    add(
        "~/.config/herdr/config.toml",
        diff(
            "base/.config/herdr/config.toml",
            (0, 1),
            &["+[ui]", "+theme = \"dusk\"", "+sidebar = \"right\""],
        ),
    );
    add(
        "~/.zshrc",
        diff(
            "base/.zshrc",
            (1, 1),
            &[
                "-export EDITOR=hx",
                "+export EDITOR=code",
                " alias gs=\"git status\"",
                "+alias gl=\"git log --oneline\"",
            ],
        ),
    );
    add(
        "~/.config/herdr/keys.toml",
        diff(
            "base/.config/herdr/keys.toml",
            (0, 1),
            &["+[keys]", "+next_tab = \"ctrl-tab\""],
        ),
    );
    for name in ["dawn", "dusk"] {
        diffs.insert(
            path(&format!("~/.config/herdr/themes/{name}.toml")),
            Ok(diff(
                &format!("base/.config/herdr/themes/{name}.toml"),
                (0, 1),
                &[&format!("+name = \"{name}\"")],
            )),
        );
    }
    let mut conflicts = BTreeMap::new();
    conflicts.insert(
        path("~/.zshrc"),
        Ok(ConflictDiff {
            here: diff(
                "base/.zshrc",
                (1, 1),
                &[
                    "-export EDITOR=nvim",
                    "+export EDITOR=hx",
                    " alias gs=\"git status\"",
                ],
            ),
            there: diff(
                "base/.zshrc",
                (1, 1),
                &[
                    "-export EDITOR=nvim",
                    "+export EDITOR=code",
                    " alias gs=\"git status\"",
                    "+alias gl=\"git log --oneline\"",
                ],
            ),
            base: BaseKind::Recorded,
        }),
    );
    let gh = overview.capture[0].file.clone();
    let fingerprint = "sha256:4be1c0".to_string();
    let mut held = BTreeMap::new();
    held.insert(
        gh.path.clone(),
        LeftOutEntry {
            reason: LeftOutReason::Secrets {
                findings: vec![Finding {
                    rule: "github-token",
                    line: 4,
                    fingerprint: fingerprint.clone(),
                    masked: "    oauth_token: ****".into(),
                }],
            },
            allow: vec![AllowedSecret {
                file: gh.repo_path.clone(),
                rule: "github-token".into(),
                fingerprint,
            }],
            file: gh,
        },
    );
    let tracked = overview
        .rows()
        .into_iter()
        .filter(|row| !crate::app::left_to_choose(row))
        .cloned()
        .collect();
    let inventory = Inventory {
        folders: vec![path("~/.claude"), path("~/.config/herdr")],
        recipes: vec![(path("~/.pi/agent"), "pi".into())],
        elsewhere: vec![Elsewhere {
            profile: "work".to_string().try_into().unwrap(),
            files: vec![
                path("~/.config/vpn/one.conf"),
                path("~/.config/vpn/two.conf"),
            ],
        }],
    };
    Data {
        overview,
        tracked,
        inventory,
        upstream: Some(Upstream {
            ahead: 1,
            behind: 0,
        }),
        diffs,
        conflicts,
        held,
        repo_state: RepoState::Ready,
        settings: Settings {
            repo: "~/dotfiles".into(),
            config: "~/.config/dotlens/config.toml".into(),
            capture_on_track: true,
            theme: "dark",
        },
    }
}

/// Nothing tracked changed: every panel empty.
pub(crate) fn quiet() -> Data {
    let mut data = scenario();
    data.overview.capture.clear();
    data.overview.restore.clear();
    data.overview.conflicts.clear();
    data.tracked = data.overview.in_sync.clone();
    data.upstream = None;
    data
}

fn node(
    path_: &str,
    kind: NodeKind,
    status: NodeStatus,
    entry: Option<&str>,
    recipe: Option<&str>,
) -> Node {
    let membership = match status {
        NodeStatus::Tracked | NodeStatus::New if entry.is_some() => Membership::Taken,
        NodeStatus::Tracked | NodeStatus::New => Membership::Entry,
        NodeStatus::HasTracked if recipe.is_some() => Membership::Entry,
        NodeStatus::HasTracked => Membership::HoldsTaken,
        NodeStatus::Ignored => Membership::Ignored,
        NodeStatus::LeftOut { .. } | NodeStatus::NotTracked => Membership::Outside,
    };
    let rest = status == NodeStatus::HasTracked && membership == Membership::Entry;
    Node {
        path: path(path_),
        kind,
        hidden: matches!(status, NodeStatus::LeftOut { .. }),
        status,
        membership,
        entry: entry.map(path),
        recipe: recipe.map(str::to_string),
        recommended: false,
        why_hidden: None,
        script: false,
        too_large: None,
        link_to: None,
        leads_into: None,
        rest,
    }
}

fn left_out(label: &str) -> NodeStatus {
    NodeStatus::LeftOut {
        label: label.to_string(),
    }
}

/// Hidden though not left out: a toolchain, a backup copy.
fn hidden(mut node: Node, why: &str) -> Node {
    node.hidden = true;
    node.why_hidden = Some(why.to_string());
    node
}

/// Home's top, as the engine lists it for the scenario.
pub(crate) fn home() -> Listing {
    use NodeKind::{File, Folder};
    use NodeStatus::*;
    let nodes = vec![
        hidden(
            node("~/.cargo", Folder, NotTracked, None, None),
            "toolchain",
        ),
        node("~/.claude", Folder, HasTracked, None, Some("claude")),
        node("~/.config", Folder, HasTracked, None, None),
        node("~/.gitconfig", File, Tracked, None, None),
        node("~/.npmrc", File, Tracked, None, None),
        node("~/.ssh", Folder, left_out("app data"), None, None),
        node("~/.Trash", Folder, left_out("trash"), None, None),
        node("~/.zshrc", File, Tracked, None, None),
        hidden(
            node("~/.zshrc.orig", File, NotTracked, None, None),
            "backup copy",
        ),
    ];
    Listing { count: 7, nodes }
}

/// `~/.claude`, a folder tracked with its recipe.
pub(crate) fn claude() -> Listing {
    use NodeKind::{File, Folder};
    use NodeStatus::*;
    let entry = Some("~/.claude");
    let mut nodes = vec![
        node(
            "~/.claude/.credentials.json",
            File,
            left_out("secret"),
            entry,
            None,
        ),
        node(
            "~/.claude/.DS_Store",
            File,
            left_out("log or cache"),
            entry,
            None,
        ),
        node("~/.claude/CLAUDE.md", File, Tracked, entry, None),
        node("~/.claude/commands", Folder, NotTracked, entry, None),
        node("~/.claude/settings.json", File, Tracked, entry, None),
        node("~/.claude/skills", Folder, NotTracked, entry, None),
        node("~/.claude/statusline.sh", File, Tracked, entry, None),
    ];
    for k in [2, 3, 4, 6] {
        nodes[k].recommended = true;
    }
    nodes[6].script = true;
    Listing { count: 5, nodes }
}

/// `~/.claude/skills`, not tracked, inside the tracked `~/.claude`.
pub(crate) fn skills() -> Listing {
    use NodeKind::File;
    use NodeStatus::*;
    let mut run = node(
        "~/.claude/skills/deploy-to-production.sh",
        File,
        NotTracked,
        Some("~/.claude"),
        None,
    );
    run.script = true;
    Listing {
        count: 2,
        nodes: vec![
            run,
            node(
                "~/.claude/skills/review.md",
                File,
                NotTracked,
                Some("~/.claude"),
                None,
            ),
        ],
    }
}

/// Every folder the scenario's tree can list, by folder (home is `None`).
pub(crate) fn listing(dir: Option<&str>) -> Option<Listing> {
    Some(match dir {
        None => home(),
        Some("~/.claude") => claude(),
        Some("~/.claude/skills") => skills(),
        Some("~/.config") => config(),
        Some("~/.config/herdr") => herdr(),
        Some(_) => return None,
    })
}

/// What a folder of the scenario's holds, as the engine looks at it: of its top alone.
pub(crate) fn inside(at: &HomePath) -> Inside {
    let mut nodes = listing(Some(&at.to_string())).map_or(Vec::new(), |listing| listing.nodes);
    nodes.retain(|node| match node.status {
        NodeStatus::NotTracked => node.recommended || node.script,
        NodeStatus::LeftOut { .. } => false,
        _ => true,
    });
    nodes.sort_by_key(|node| node.status == NodeStatus::NotTracked);
    Inside {
        nodes,
        ..Inside::default()
    }
}

/// What saving `choices` does to `node`, as the engine works it out for the scenario, where
/// folders are tracked and ignored whole.
pub(crate) fn outcome(choices: &PathChoices, node: &Node) -> Option<Outcome> {
    let holds = |paths: &[HomePath]| {
        paths
            .iter()
            .any(|path| *path == node.path || path.contains(&node.path))
    };
    let tracked = node.status == NodeStatus::Tracked;
    match node.status {
        NodeStatus::LeftOut { .. } => None,
        _ if choices.ignores.contains(&node.path) => Some(Outcome::Ignore),
        _ if holds(&choices.tracks) || holds(&choices.wholes) => {
            (!tracked).then_some(Outcome::Track)
        }
        _ if holds(&choices.untracks) || (tracked && holds(&choices.ignores)) => {
            Some(Outcome::StopTracking)
        }
        _ => holds(&choices.ignores).then_some(Outcome::Ignore),
    }
}

/// What the scenario's files hold, as the engine previews them.
pub(crate) fn preview(at: &HomePath) -> Preview {
    let text = |lines: &[&str]| Preview::Text {
        lines: lines.iter().map(|l| l.to_string()).collect(),
        masked: lines.iter().filter(|l| l.contains("****")).count(),
    };
    match at.to_string().as_str() {
        "~/.claude/settings.json" => {
            text(&["{", "  \"model\": \"opus\",", "  \"key\": \"****\"", "}"])
        }
        "~/.claude/statusline.sh" => Preview::Text {
            lines: (1..=40).map(|n| format!("echo line {n}")).collect(),
            masked: 0,
        },
        "~/.zshrc.orig" => Preview::Binary,
        "~/.gitconfig" => Preview::TooLarge {
            bytes: 3_200_000,
            limit: 2 * 1024 * 1024,
        },
        other => text(&[&format!("# {other}")]),
    }
}

/// A search over the scenario's listings, as the engine answers it: one batch per folder with
/// matches, home's first; every path below `from` holding each word, left-out ones counted
/// unless showing everything.
pub(crate) fn search(from: Option<&HomePath>, query: &str, show_hidden: bool) -> Vec<Found> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let skip = from.map_or(0, |from| from.relative().len() + 1);
    let mut batches = Vec::new();
    for dir in [
        None,
        Some("~/.claude"),
        Some("~/.config"),
        Some("~/.claude/skills"),
        Some("~/.config/herdr"),
    ] {
        let mut found = Found {
            nodes: Vec::new(),
            left_out: 0,
        };
        for node in listing(dir).unwrap().nodes {
            if from.is_some_and(|from| !from.contains(&node.path)) {
                continue;
            }
            let below = node.path.relative()[skip..].to_lowercase();
            if words.is_empty() || !words.iter().all(|w| below.contains(w.as_str())) {
                continue;
            }
            if matches!(node.status, NodeStatus::LeftOut { .. }) && !show_hidden {
                found.left_out += 1;
            } else {
                found.nodes.push(node);
            }
        }
        if !found.nodes.is_empty() || found.left_out > 0 {
            batches.push(found);
        }
    }
    batches
}

/// `~/.config`, holding tracked entries.
pub(crate) fn config() -> Listing {
    use NodeKind::{File, Folder};
    use NodeStatus::*;
    Listing {
        count: 3,
        nodes: vec![
            node("~/.config/gh", Folder, HasTracked, None, None),
            node("~/.config/herdr", Folder, Tracked, None, None),
            node("~/.config/starship.toml", File, Tracked, None, None),
        ],
    }
}

/// `~/.config/herdr`, a folder tracked whole, with a new file.
pub(crate) fn herdr() -> Listing {
    use NodeKind::{File, Folder};
    use NodeStatus::*;
    let entry = Some("~/.config/herdr");
    let mut themes = node("~/.config/herdr/themes", Folder, NotTracked, entry, None);
    // Only new files in it.
    themes.membership = Membership::Taken;
    Listing {
        count: 2,
        nodes: vec![
            node("~/.config/herdr/keys.toml", File, New, entry, None),
            themes,
        ],
    }
}

/// An apply's plan, long enough to scroll: a heading, a file with its diff (one line wider than
/// any screen), and prose that wraps.
pub(crate) fn plan(confirm: Option<Confirm>) -> Plan {
    let mut lines = vec![
        prose(ratatui::text::Line::raw(
            "Write onto this machine, after a backup:",
        )),
        blank(),
        prose(ratatui::text::Line::raw("  ~/.zshrc · changed on laptop")),
        cut(ratatui::text::Line::raw("  @@ -1,30 +1,30 @@")),
        cut(ratatui::text::Line::raw(format!(
            "   export PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:{}:$PATH\"",
            "/opt/homebrew/bin".repeat(8)
        ))),
        cut(ratatui::text::Line::raw("  -alias g=git")),
        cut(ratatui::text::Line::raw("  +alias g='git status'")),
    ];
    lines.extend((1..=24).map(|n| cut(ratatui::text::Line::raw(format!("   # line {n}")))));
    lines.push(blank());
    lines.push(prose(ratatui::text::Line::raw(
        "Afterwards ~/.zshrc matches laptop's version. The file it replaces goes into a backup first, so u puts it back if this turns out wrong.",
    )));
    Plan {
        title: "Apply".into(),
        lines,
        confirm,
        scroll: 0,
    }
}
