//! What the tree says in every situation, word for word, against a real home and data repo: a
//! row's labels and outcome, the details beside it, and what an empty list says.

use dotlens_core::{Action, Context, HomePath, Pick, State};

use crate::app::App;
use crate::engine::Engine;
use crate::ui::tree::{details, nothing_listed, words};
use crate::world::{World, keys, screen, set_live, write};

const MANIFEST: &str = r#"version = 1

[limits]
max_file_kib = 1

[profiles.base]

[[entry]]
profile = "base"
target = "~/.npmrc"

[[entry]]
profile = "base"
target = "~/.whole"

[[entry]]
profile = "base"
target = "~/.grown"

[[entry]]
profile = "base"
target = "~/.mostly"
ignore = ["/scratch/", "/keep/", "!/keep/one", "/scratch.md"]

[[entry]]
profile = "base"
target = "~/.picked"
include = ["config", "deep/one"]

[[entry]]
profile = "base"
target = "~/.pi/agent"

[[entry]]
profile = "base"
target = "~/.claude"
recipe = { name = "claude", version = 1 }
include = ["CLAUDE.md", "settings.json", "keybindings.json", "statusline*.sh"]
added = ["skills/"]
ignore = ["/settings.json", "/projects-old/"]
"#;

/// One machine with every kind of folder and file. What's in `CAPTURED` is in the data repo;
/// the rest came after.
fn home() -> (World, Context) {
    const CAPTURED: &[&str] = &[
        ".npmrc",
        ".whole/config.toml",
        ".whole/themes/dusk",
        ".whole/run.sh",
        ".grown/config.toml",
        ".grown/themes/dusk",
        ".mostly/config.toml",
        ".mostly/themes/dusk",
        ".mostly/keep/one",
        ".picked/config",
        ".picked/deep/one",
        ".pi/agent/a",
        ".claude/CLAUDE.md",
        ".claude/skills/s.md",
    ];
    let (world, mut mini, _laptop) = World::tracking(&[], &[]);
    write(&mini.repo().join("dotlens.toml"), MANIFEST);
    world.git_at(mini.repo(), &["commit", "-qam", "track"]);
    for path in CAPTURED {
        set_live(&mini, path, "x\n");
    }
    mini.refresh().unwrap();
    let picks: Vec<Pick> = mini
        .status()
        .unwrap()
        .files
        .iter()
        .filter(|file| file.state == State::Untracked)
        .map(|file| Pick {
            repo_path: file.repo_path.clone(),
            action: Action::Track,
        })
        .collect();
    assert_eq!(picks.len(), CAPTURED.len());
    let plan = mini.plan_capture(&picks).unwrap();
    mini.apply_capture(plan).unwrap();
    for path in [
        ".plain/config.json",
        ".scripts/run.sh",
        ".scripts/notes.md",
        ".deploy/notes.md",
        ".deploy/run.sh",
        ".deploy/auth.json",
        ".grown/NEW.md",
        ".mostly/scratch/x",
        ".mostly/scratch.md",
        ".mostly/keep/a",
        ".mostly/keep/b",
        ".mostly/keep/c",
        ".mostly/keep/d",
        ".mostly/keep/e",
        ".picked/other",
        ".picked/deep/two",
        ".pi/other",
        ".claude/settings.json",
        ".claude/commands/c.md",
        ".claude/other.json",
        ".claude/projects/p.jsonl",
        ".cargo/config.toml",
        ".Trash/old",
        ".zshrc.orig",
        ".hidden-only/cache/x",
        ".hidden-only/a.log",
        ".script.sh",
    ] {
        set_live(&mini, path, "x\n");
    }
    for path in [".huge.txt", ".deploy/huge.txt"] {
        set_live(&mini, path, &"a".repeat(1500));
    }
    let live = mini.env().home.clone();
    std::fs::create_dir_all(live.join(".empty")).unwrap();
    std::os::unix::fs::symlink("/etc/hosts", live.join(".link")).unwrap();
    (world, mini)
}

/// The same home before `~/.claude` was tracked.
fn home_without_claude() -> (World, Context) {
    let (world, mut mini) = home();
    let claude = HomePath::try_from("~/.claude".to_string()).unwrap();
    let plan = mini.plan_untrack(&claude).unwrap();
    mini.apply_untrack(plan).unwrap();
    (world, mini)
}

struct Tree<'a> {
    app: App,
    engine: Engine<'a>,
}

impl<'a> Tree<'a> {
    /// The tree open with everything shown.
    fn open(ctx: &'a mut Context) -> Tree<'a> {
        let (app, engine) = screen(ctx);
        let mut tree = Tree { app, engine };
        tree.press("+.");
        tree
    }

    fn press(&mut self, pressed: &str) {
        keys(&mut self.app, &mut self.engine, pressed);
    }

    /// Selects `at`, going into the folders above it.
    fn go(&mut self, at: &str) {
        while self.app.tree.as_ref().unwrap().zoom.is_some() {
            self.press("h");
        }
        let target = HomePath::try_from(at.to_string()).unwrap();
        let parts: Vec<&str> = target.relative().split('/').collect();
        for depth in 1..=parts.len() {
            let path = HomePath::try_from(format!("~/{}", parts[..depth].join("/"))).unwrap();
            let tree = self.app.tree.as_mut().unwrap();
            tree.select_path(&path);
            let selected = tree.selected_row().unwrap().node.path.clone();
            assert_eq!(selected, path, "{path} isn't listed");
            // The selection moved without a key: ask for its details.
            self.app.update(crate::app::Msg::Nothing);
            self.engine.answer_all(&mut self.app, |_| Ok(())).unwrap();
            if depth < parts.len() {
                self.press("l");
            }
        }
    }

    /// The row's words, and the details as lines: a list's label after ` :: `.
    fn says(&mut self, at: &str) -> (String, Vec<String>) {
        self.go(at);
        let node = self
            .app
            .tree
            .as_ref()
            .unwrap()
            .selected_row()
            .unwrap()
            .node
            .clone();
        let row: Vec<String> = words(&self.app, &node).into_iter().map(|w| w.0).collect();
        let (title, lines) = details(&self.app, 200);
        assert!(title.starts_with(at), "{title}");
        let lines = lines
            .iter()
            .map(|line| line.to_string())
            .take_while(|line| !line.contains("─ contents"))
            .filter(|line| !line.is_empty())
            .map(|line| match line.trim().split_once("  ") {
                Some((name, label)) => format!("{name} :: {}", label.trim()),
                None => line.trim().to_string(),
            })
            .collect();
        (row.join(" · "), lines)
    }

    fn expect(&mut self, what: &str, at: &str, row: &str, details: &[&str]) {
        let (said, lines) = self.says(at);
        assert_eq!(said, row, "{what}: {at}'s row");
        assert_eq!(lines, details, "{what}: {at}'s details");
    }

    /// Chooses `at`, pressing `space` `times` times.
    fn space(&mut self, at: &str, times: usize) {
        self.go(at);
        self.press(&"␣".repeat(times));
    }
}

#[test]
fn a_folder_says_what_is_true_of_its_files_now() {
    let (_world, mut mini) = home();
    let mut tree = Tree::open(&mut mini);
    tree.expect(
        "nothing tracked",
        "~/.plain",
        "not tracked",
        &["Not tracked."],
    );
    tree.expect(
        "nothing tracked, scripts in it",
        "~/.scripts",
        "has scripts · not tracked",
        &["Not tracked.", "run.sh :: script"],
    );
    tree.expect(
        "every file tracked",
        "~/.whole",
        "✓ tracked",
        &["Tracked: every file in this folder."],
    );
    tree.expect(
        "then a new file appears",
        "~/.grown",
        "has tracked files",
        &["✓ config.toml", "✓ themes/", "NEW.md :: new"],
    );
    tree.expect(
        "all but what the user ignores",
        "~/.mostly",
        "has tracked files",
        &[
            "✓ config.toml",
            "✓ keep/one",
            "✓ themes/",
            "× scratch/ :: ignored",
            "× scratch.md :: ignored",
            "× 5 others in keep/ :: ignored",
        ],
    );
    tree.expect(
        "some of it tracked",
        "~/.picked",
        "has tracked files",
        &["✓ config", "✓ deep/one"],
    );
    tree.expect(
        "a folder above a tracked one",
        "~/.pi",
        "has tracked files",
        &["✓ agent/"],
    );
    tree.expect(
        "some tracked, with a recipe",
        "~/.claude",
        "claude recipe · has tracked files",
        &[
            "✓ CLAUDE.md :: recommended",
            "✓ skills/",
            "× settings.json :: recommended · ignored",
            "commands/ :: recommended",
        ],
    );
    tree.expect(
        "never tracked",
        "~/.Trash",
        "trash · left out",
        &["dotlens never tracks this."],
    );
    tree.expect(
        "an app's own data",
        "~/.claude/projects",
        "app data · left out",
        &["dotlens never tracks this."],
    );
    tree.expect(
        "hidden by default",
        "~/.cargo",
        "toolchain · not tracked",
        &["Not tracked."],
    );
    tree.expect(
        "recommended by its parent's recipe",
        "~/.claude/commands",
        "recommended · not tracked",
        &["Not tracked."],
    );
    tree.expect(
        "every file ignored",
        "~/.mostly/scratch",
        "× ignored",
        &["You ignore this folder, on every machine."],
    );
    tree.expect(
        "ignored but for one tracked file",
        "~/.mostly/keep",
        "has tracked files",
        &["✓ one", "× 5 others :: ignored"],
    );
}

#[test]
fn a_recipes_folder_says_so_whatever_is_tracked_in_it() {
    let (_world, mut mini) = home_without_claude();
    let mut tree = Tree::open(&mut mini);
    tree.expect(
        "nothing tracked",
        "~/.claude",
        "claude recipe · not tracked",
        &[
            "Not tracked. Tracking it takes:",
            "CLAUDE.md :: recommended",
            "settings.json :: recommended",
        ],
    );
    tree.space("~/.claude", 1);
    let chosen = &[
        "Saving tracks:",
        "→ CLAUDE.md :: recommended",
        "→ settings.json :: recommended",
    ];
    tree.expect("chosen", "~/.claude", "claude recipe · → track", chosen);
    // Inside, only what saving takes is marked.
    for (at, row) in [
        ("~/.claude/CLAUDE.md", "recommended · → track"),
        ("~/.claude/settings.json", "recommended · → track"),
        ("~/.claude/commands", "recommended · not tracked"),
        ("~/.claude/other.json", "not tracked"),
        ("~/.claude/skills", "not tracked"),
    ] {
        assert_eq!(tree.says(at).0, row, "{at}");
    }

    let (_world, mut mini) = home_without_claude();
    for gone in ["commands", "skills", "projects"] {
        std::fs::remove_dir_all(mini.env().home.join(".claude").join(gone)).unwrap();
    }
    std::fs::remove_file(mini.env().home.join(".claude/other.json")).unwrap();
    let mut tree = Tree::open(&mut mini);
    tree.space("~/.claude", 1);
    tree.press("s⏎");
    tree.expect(
        "every file tracked",
        "~/.claude",
        "claude recipe · ✓ tracked",
        &["Tracked: every file in this folder."],
    );
}

#[test]
fn a_file_says_what_it_is_and_whether_its_tracked() {
    let (_world, mut mini) = home();
    let mut tree = Tree::open(&mut mini);
    for (what, at, row, details) in [
        (
            "tracked by itself",
            "~/.npmrc",
            "✓ tracked",
            &["Tracked."][..],
        ),
        (
            "tracked with its folder",
            "~/.whole/config.toml",
            "✓ tracked",
            &["Tracked."],
        ),
        (
            "tracked and recommended",
            "~/.claude/CLAUDE.md",
            "recommended · ✓ tracked",
            &["Tracked."],
        ),
        ("new", "~/.grown/NEW.md", "new", &["New: not captured yet."]),
        (
            "not tracked",
            "~/.plain/config.json",
            "not tracked",
            &["Not tracked."],
        ),
        (
            "ignored",
            "~/.mostly/scratch.md",
            "× ignored",
            &["You ignore this file, on every machine."],
        ),
        (
            "tracked in a folder otherwise ignored",
            "~/.mostly/keep/one",
            "✓ tracked",
            &["Tracked."],
        ),
        (
            "a secret",
            "~/.deploy/auth.json",
            "secret · left out",
            &["dotlens never tracks this."],
        ),
        (
            "a backup copy",
            "~/.zshrc.orig",
            "backup copy · not tracked",
            &["Not tracked."],
        ),
        (
            "a script",
            "~/.script.sh",
            "script · not tracked",
            &["Not tracked.", "A script: other machines get it as it is."],
        ),
        (
            "a script, tracked",
            "~/.whole/run.sh",
            "script · ✓ tracked",
            &["Tracked.", "A script: other machines get it as it is."],
        ),
        (
            "over the size limit",
            "~/.huge.txt",
            "too large · not tracked",
            &[
                "Too large to track: 2 KiB, the limit is 1 KiB. max_file_kib in dotlens.toml raises it.",
            ],
        ),
        (
            "a link",
            "~/.link",
            "link · not tracked",
            &[
                "Not tracked.",
                "A link to /etc/hosts. dotlens copies links as links.",
            ],
        ),
    ] {
        tree.expect(what, at, row, details);
    }
}

#[test]
fn a_file_not_tracked_yet_that_its_folders_recipe_recommends() {
    let (_world, mut mini) = home_without_claude();
    let mut tree = Tree::open(&mut mini);
    tree.expect(
        "recommended",
        "~/.claude/settings.json",
        "recommended · not tracked",
        &["Not tracked."],
    );
}

#[test]
fn one_choice_says_what_saving_does_from_every_starting_point() {
    let ignores: &[&str] = &[
        "Saving ignores this file on every machine.",
        "Each keeps its own copy.",
    ];
    let stops: &[&str] = &[
        "Saving stops tracking this file on every machine.",
        "Each keeps its own copy.",
    ];
    let tracks: &[&str] = &["Saving tracks this file."];
    let (_world, mut mini) = home();
    let mut tree = Tree::open(&mut mini);
    for (what, at, times, row, details) in [
        ("not tracked", "~/.plain/config.json", 1, "→ track", tracks),
        ("new", "~/.grown/NEW.md", 1, "→ track", tracks),
        ("new, ignored", "~/.grown/NEW.md", 1, "→ ignore", ignores),
        (
            "ignored",
            "~/.mostly/scratch.md",
            1,
            "→ track",
            &["Saving tracks this file.", "You ignore it now."],
        ),
        (
            "not tracked, in a tracked folder, ignored",
            "~/.claude/other.json",
            2,
            "→ ignore",
            ignores,
        ),
        (
            "tracked with its folder",
            "~/.whole/config.toml",
            1,
            "→ stop tracking",
            stops,
        ),
        ("picked", "~/.picked/config", 1, "→ stop tracking", stops),
        ("tracked by itself", "~/.npmrc", 1, "→ stop tracking", stops),
        (
            "a folder",
            "~/.plain",
            0,
            "1 chosen inside · not tracked",
            &["Not tracked.", "→ config.json"],
        ),
        (
            "a folder, ignored",
            "~/.claude/commands",
            2,
            "recommended · → ignore",
            &[
                "Saving ignores this folder on every machine.",
                "Each keeps its own files.",
            ],
        ),
        (
            "a folder with tracked files",
            "~/.grown",
            1,
            "1 chosen inside · → stop tracking",
            &[
                "Saving stops tracking:",
                "× NEW.md :: → ignore",
                "− config.toml",
                "− themes/",
            ],
        ),
        (
            "a tracked folder inside one",
            "~/.mostly/themes",
            1,
            "→ stop tracking",
            &["Saving stops tracking:", "− dusk"],
        ),
    ] {
        tree.space(at, times);
        tree.expect(what, at, row, details);
    }
}

#[test]
fn a_folder_chosen_to_track_says_what_happens_to_each_file_in_it() {
    let (_world, mut mini) = home();
    let mut tree = Tree::open(&mut mini);
    tree.space("~/.deploy", 1);
    tree.expect(
        "the folder",
        "~/.deploy",
        "has scripts · → track",
        &["Saving tracks every file in this folder."],
    );
    tree.expect(
        "a file marked with it",
        "~/.deploy/run.sh",
        "script · → track",
        &["Chosen with .deploy/."],
    );
    tree.expect(
        "a file dotlens never tracks",
        "~/.deploy/auth.json",
        "secret · left out",
        &["dotlens never tracks this."],
    );
    tree.expect(
        "a file too large",
        "~/.deploy/huge.txt",
        "too large · not tracked",
        &["Too large to track: 2 KiB, the limit is 1 KiB. max_file_kib in dotlens.toml raises it."],
    );
    tree.space("~/.deploy/notes.md", 1);
    tree.expect(
        "a file ignored in it",
        "~/.deploy/notes.md",
        "→ ignore",
        &[
            "Saving ignores this file on every machine.",
            "Each keeps its own copy.",
        ],
    );
    // And it saves what it says.
    tree.press("s⏎");
    assert_eq!(tree.says("~/.deploy/run.sh").0, "script · ✓ tracked");
    assert_eq!(tree.says("~/.deploy/notes.md").0, "× ignored");
    assert_eq!(tree.says("~/.deploy/huge.txt").0, "too large · not tracked");
}

#[test]
fn a_file_tracked_already_stays_so_in_a_folder_chosen_to_track() {
    let (_world, mut mini) = home();
    let mut tree = Tree::open(&mut mini);
    // Opted in whole, over the one file picked in it.
    let deep = HomePath::try_from("~/.picked/deep".to_string()).unwrap();
    tree.go("~/.picked/deep/two");
    let node = {
        let listing = &tree.app.tree.as_ref().unwrap().listings[&deep.parent()];
        listing
            .nodes
            .iter()
            .find(|n| n.path == deep)
            .unwrap()
            .clone()
    };
    let choice = Some(crate::tree::TreeChoice::Track);
    tree.app.tree.as_mut().unwrap().choose(&node, choice);
    tree.expect("tracked", "~/.picked/deep/one", "✓ tracked", &["Tracked."]);
    assert_eq!(tree.says("~/.picked/deep/two").0, "→ track");
}

#[test]
fn a_file_kept_in_a_folder_chosen_to_ignore() {
    let (_world, mut mini) = home();
    let mut tree = Tree::open(&mut mini);
    tree.space("~/.claude/commands", 2);
    tree.expect(
        "a file ignored with it",
        "~/.claude/commands/c.md",
        "→ ignore",
        &["Chosen with commands/."],
    );
    tree.space("~/.claude/commands/c.md", 1);
    tree.expect(
        "a file kept",
        "~/.claude/commands/c.md",
        "→ track",
        &["Saving tracks this file."],
    );
}

#[test]
fn a_folder_with_choices_inside_names_them() {
    let (_world, mut mini) = home();
    let mut tree = Tree::open(&mut mini);
    tree.space("~/.scripts/run.sh", 1);
    tree.expect(
        "not chosen itself",
        "~/.scripts",
        "1 chosen inside · has scripts · not tracked",
        &["Not tracked.", "→ run.sh :: script"],
    );
}

#[test]
fn saved_choices_say_how_it_is_now() {
    let (_world, mut mini) = home();
    let mut tree = Tree::open(&mut mini);
    for at in [
        "~/.picked/config",
        "~/.whole/config.toml",
        "~/.mostly/scratch.md",
    ] {
        tree.space(at, 1);
    }
    tree.press("s⏎");
    assert_eq!(tree.says("~/.picked/config").0, "not tracked", "was picked");
    assert_eq!(
        tree.says("~/.whole/config.toml").0,
        "× ignored",
        "only a rule keeps it out of its folder"
    );
    assert_eq!(tree.says("~/.mostly/scratch.md").0, "✓ tracked");
}

#[test]
fn an_empty_list_says_why_and_which_key_helps() {
    let (_world, mut mini) = home();
    let locked = mini.env().home.join(".locked");
    std::fs::create_dir_all(&locked).unwrap();
    let mode = |mode| std::os::unix::fs::PermissionsExt::from_mode(mode);
    std::fs::set_permissions(&locked, mode(0o000)).unwrap();
    let mut tree = Tree::open(&mut mini);
    let said = |tree: &Tree| {
        let shown = tree.app.tree.as_ref().unwrap();
        assert!(shown.rows().is_empty());
        let lines = nothing_listed(&tree.app, shown);
        lines.iter().map(|l| l.to_string()).collect::<Vec<_>>()
    };
    tree.go("~/.empty");
    tree.press("⏎");
    assert_eq!(
        said(&tree),
        ["This folder is empty.", "Press esc to go back."]
    );
    tree.go("~/.locked");
    tree.press("⏎");
    let locked_says = said(&tree);
    std::fs::set_permissions(&locked, mode(0o755)).unwrap();
    assert_eq!(
        locked_says,
        [
            "Can't read this folder: permission denied.",
            "Press esc to go back."
        ]
    );
    assert!(tree.app.notice.is_none(), "said once");
    tree.go("~/.hidden-only");
    tree.press("⏎.");
    assert_eq!(said(&tree), ["2 hidden files.", "Press . to show them."]);

    // A search: from that folder, then from home.
    tree.press("/zzz");
    assert_eq!(
        said(&tree),
        ["No matches in ~/.hidden-only/."],
        "the keys that help are text while typing"
    );
    tree.press("⏎");
    assert_eq!(
        said(&tree),
        [
            "No matches in ~/.hidden-only/.",
            "Press / to change the search, esc to clear it."
        ]
    );
    tree.press("⎋h/zzz⏎");
    assert_eq!(said(&tree)[0], "No matches in home.");
    tree.press("⎋/auth.json⏎");
    assert_eq!(
        said(&tree),
        ["1 match, left out by dotlens.", "Press . to show it."]
    );
    tree.press("⎋/zzz⏎");
    let filter = tree.app.tree.as_mut().unwrap().filter.as_mut().unwrap();
    filter.capped = true;
    assert_eq!(
        said(&tree),
        [
            "No matches in the nearest 50,000 paths.",
            "Go into a folder to search deeper."
        ]
    );
}
