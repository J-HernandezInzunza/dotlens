//! New files in tracked folders, from Capture: captured or ignored, each in one commit, against
//! real data repos.

use dotlens_core::Context;

use super::tests::{confirm, notice, plan, plan_text};
use crate::app::{App, NoticeKind, Panel};
use crate::world::{World, keys, live, screen, set_live, snapshot};

/// mini tracks ~/.config/herdr whole and ~/.claude with its recipe. Then new files appear:
/// herdr's keys.toml and themes/{dawn,dusk}.toml, and claude's CLAUDE.md, on its recipe's list.
fn new_files() -> (World, Context) {
    let (world, mini, _laptop) = World::tracking(
        &[
            (".config/herdr/config.toml", "theme = \"dusk\"\n"),
            (".claude/settings.json", "{}\n"),
        ],
        &[".config/herdr", ".claude"],
    );
    set_live(&mini, ".config/herdr/keys.toml", "[keys]\n");
    set_live(&mini, ".config/herdr/themes/dawn.toml", "bg = \"light\"\n");
    set_live(&mini, ".config/herdr/themes/dusk.toml", "bg = \"dark\"\n");
    set_live(&mini, ".claude/CLAUDE.md", "Be brief.\n");
    (world, mini)
}

fn paths(app: &App) -> Vec<String> {
    app.lines(Panel::Capture)
        .iter()
        .filter_map(|line| line.path())
        .map(|path| path.to_string())
        .collect()
}

#[test]
fn new_files_wait_in_capture_and_choosing_all_takes_the_ones_named_themselves() {
    let (world, mut mini) = new_files();
    let (mut app, mut engine) = screen(&mut mini);
    assert_eq!(app.focus, Panel::Capture);
    assert_eq!(
        paths(&app),
        [
            "~/.claude/CLAUDE.md",
            "~/.config/herdr/keys.toml",
            "~/.config/herdr/themes",
        ]
    );
    keys(&mut app, &mut engine, "Ac⏎");
    drop(engine);
    assert_eq!(
        world.subjects(&mini)[0],
        "Capture `~/.claude/CLAUDE.md` from mini"
    );
    assert_eq!(paths(&app).len(), 2);
}

#[test]
fn c_on_a_folder_captures_every_file_in_it_in_one_commit() {
    let (world, mut mini) = new_files();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "jjc");
    assert_eq!(confirm(&app), Some(("capture 2 files", false)));
    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    assert_eq!(world.subjects(&mini)[0], "Capture 2 files from mini");
    assert!(snapshot(&mini, ".config/herdr/themes/dawn.toml").is_some());
    assert_eq!(snapshot(&mini, ".config/herdr/keys.toml"), None);
}

#[test]
fn i_ignores_a_folder_of_new_files_in_one_commit_and_they_stay_here() {
    let (world, mut mini) = new_files();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "jji");
    assert_eq!(plan(&app).title, "Ignore");
    assert_eq!(confirm(&app), Some(("ignore 2 files", false)));
    let text = plan_text(&app);
    assert!(text.contains("Ignore on every machine:"), "{text}");
    assert!(text.contains("~/.config/herdr/themes"), "{text}");
    assert!(text.contains("+ignore = [\"/themes/\"]"), "{text}");
    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    assert_eq!(world.subjects(&mini)[0], "Ignore ~/.config/herdr/themes");
    assert!(live(&mini, ".config/herdr/themes/dawn.toml").is_some());
    assert_eq!(
        paths(&app),
        ["~/.claude/CLAUDE.md", "~/.config/herdr/keys.toml"]
    );
    assert_eq!(
        notice(&app),
        (NoticeKind::Done, "Ignoring 2 on every machine.".into())
    );
}

#[test]
fn a_change_and_the_new_file_it_needs_go_in_one_commit() {
    let (world, mut mini) = new_files();
    set_live(&mini, ".config/herdr/config.toml", "theme = \"dawn\"\n");
    let (mut app, mut engine) = screen(&mut mini);
    // CLAUDE.md, config.toml, keys.toml, themes/.
    keys(&mut app, &mut engine, "j␣jj␣c⏎");
    drop(engine);
    assert_eq!(world.subjects(&mini)[0], "Capture 3 files from mini");
    assert_eq!(
        snapshot(&mini, ".config/herdr/config.toml").as_deref(),
        Some("theme = \"dawn\"\n")
    );
    assert!(snapshot(&mini, ".config/herdr/themes/dusk.toml").is_some());
}

#[test]
fn a_secret_in_a_new_file_says_so_before_its_captured() {
    let (_world, mini) = new_files();
    let token = format!("ghp_{}", "a1B2c3D4e5".repeat(4));
    set_live(
        &mini,
        ".config/herdr/keys.toml",
        &format!("key = \"{}\"\n", &token[..40]),
    );
    let mut mini = mini;
    let (app, _engine) = screen(&mut mini);
    let held: Vec<String> = app.data.held.keys().map(|path| path.to_string()).collect();
    assert_eq!(held, ["~/.config/herdr/keys.toml"]);
}

#[test]
fn a_new_file_chosen_in_the_tree_is_captured_with_the_save() {
    let (world, mut mini) = new_files();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "+");
    // ~/.config, herdr, keys.toml.
    keys(&mut app, &mut engine, "/keys.toml⏎␣s⏎");
    drop(engine);
    assert_eq!(
        world.subjects(&mini)[0],
        "Capture `~/.config/herdr/keys.toml` from mini"
    );
}

#[test]
fn a_new_file_another_profile_has_too_is_chosen_by_itself() {
    let (world, mut mini) = new_files();
    let work = dotlens_core::ProfileName::try_from("work".to_string()).unwrap();
    mini.add_profile(&work, true).unwrap();
    for path in [
        ".claude/CLAUDE.md",
        ".config/herdr/keys.toml",
        ".config/herdr/themes/dawn.toml",
        ".config/herdr/themes/dusk.toml",
    ] {
        crate::world::write(&mini.repo().join("work").join(path), "theirs\n");
    }
    world.git_at(mini.repo(), &["add", "-A"]);
    world.git_at(mini.repo(), &["commit", "-qm", "By hand"]);
    let (mut app, mut engine) = screen(&mut mini);

    keys(&mut app, &mut engine, "A");
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Info,
            "4 new files are in another profile too: choose those one by one.".into()
        )
    );
    let (title, pane) = crate::pane::lines(&app, 60);
    assert_eq!(title, " ~/.claude/CLAUDE.md · new here; work has it too ");
    let said: Vec<String> = pane.iter().map(|line| line.to_string()).collect();
    assert_eq!(said[0], "New here, and work has it too.");

    keys(&mut app, &mut engine, "c⏎");
    drop(engine);
    assert_eq!(
        world.subjects(&mini)[0],
        "Capture `~/.claude/CLAUDE.md` from mini"
    );
}
