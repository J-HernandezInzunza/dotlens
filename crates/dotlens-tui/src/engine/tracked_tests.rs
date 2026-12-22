//! The Tracked panel word for word, against real data repos: each row, and the pane beside it.

use dotlens_core::Context;

use super::tests::notice;
use crate::app::{App, Panel, PanelRow};
use crate::engine::Engine;
use crate::world::{World, keys, screen, set_live, write};

/// mini tracks a file, two folders and one more file, all in sync with laptop; ~/.claude is here
/// and not tracked; the data repo holds a work profile mini doesn't use.
fn home() -> (World, Context, Context) {
    let (world, mut mini, laptop) = World::tracking(
        &[
            (".zshrc", "alias ll=ls\n"),
            (".npmrc", "fund=false\n"),
            (".config/herdr/config.toml", "theme = \"dusk\"\n"),
            (".config/herdr/keys.toml", "[keys]\n"),
            (".config/ghostty/config", "font-size = 13\n"),
            (".config/ghostty/themes/dusk", "bg = 0\n"),
        ],
        &[".zshrc", ".npmrc", ".config/herdr", ".config/ghostty"],
    );
    set_live(&mini, ".claude/settings.json", "{}\n");
    let repo = mini.repo().to_path_buf();
    let toml = std::fs::read_to_string(repo.join("dotlens.toml")).unwrap();
    let work = "\n[profiles.work]\n\n[[entry]]\nprofile = \"work\"\ntarget = \"~/.vpn\"\n";
    // After the profiles there are, before the entries.
    let at = toml.find("[[entry]]").unwrap();
    let (head, tail) = toml.split_at(at);
    let (profile, entry) = work.split_once("\n[[entry]]").unwrap();
    let text = format!("{head}{}\n\n{tail}\n[[entry]]{entry}", profile.trim());
    write(&repo.join("dotlens.toml"), &text);
    write(&repo.join("work/.vpn/one.conf"), "1\n");
    write(&repo.join("work/.vpn/two.conf"), "2\n");
    world.git_at(&repo, &["add", "-A"]);
    world.git_at(&repo, &["commit", "-qm", "Add work"]);
    mini.refresh().unwrap();
    (world, mini, laptop)
}

/// Each line of the panel as it's drawn: its name and its note.
fn rows(app: &App) -> Vec<String> {
    let lines = app.lines(Panel::Tracked);
    lines
        .iter()
        .map(|line| {
            let text = crate::ui::line_text(app, Panel::Tracked, line);
            format!("{} · {}", text.name(), text.note)
        })
        .collect()
}

/// Selects the panel's line for `path`, and its pane as text.
fn pane(app: &mut App, engine: &mut Engine, path: &str) -> Vec<String> {
    keys(app, engine, "4g");
    let at = app
        .lines(Panel::Tracked)
        .iter()
        .position(|line| match line {
            PanelRow::Elsewhere(other) => other.profile.as_str() == path,
            _ => line.path().unwrap().to_string() == path,
        })
        .unwrap_or_else(|| panic!("{path} isn't listed"));
    keys(app, engine, &"j".repeat(at));
    let (title, lines) = crate::pane::lines(app, 80);
    std::iter::once(title.trim().to_string())
        .chain(lines.iter().map(|line| line.to_string()))
        .collect()
}

#[test]
fn everything_in_sync_is_the_first_thing_shown() {
    let (_world, mut mini, _laptop) = home();
    let (app, _engine) = screen(&mut mini);
    assert_eq!(app.focus, Panel::Tracked);
    assert_eq!(
        rows(&app),
        [
            "▸ ~/.config/ghostty/ · 2 in sync",
            "▸ ~/.config/herdr/ · 2 in sync",
            "~/.npmrc · in sync",
            "~/.zshrc · in sync",
            "~/.claude/ · claude recipe · not tracked",
            "2 files in work · not used here",
        ]
    );
}

#[test]
fn a_change_shows_on_its_row_and_its_folders() {
    let (_world, mut mini, _laptop) = home();
    set_live(&mini, ".zshrc", "alias ll='ls -l'\n");
    set_live(&mini, ".config/herdr/keys.toml", "[keys]\nnext = 1\n");
    set_live(&mini, ".config/ghostty/new", "x\n");
    let (mut app, mut engine) = screen(&mut mini);
    let shown = rows(&app);
    assert_eq!(
        shown[0], "▸ ~/.config/ghostty/ · 2 in sync",
        "a new file isn't tracked yet"
    );
    assert_eq!(shown[1], "▸ ~/.config/herdr/ · 1 of 2 in sync");
    assert_eq!(shown[3], "~/.zshrc · changed here");
    assert_eq!(
        pane(&mut app, &mut engine, "~/.config/herdr"),
        [
            "~/.config/herdr/ · 2 files",
            "config.toml · in sync",
            "keys.toml · changed here"
        ]
    );
}

#[test]
fn a_file_says_when_and_where_it_was_captured_then_what_it_holds() {
    let (_world, mut mini, _laptop) = home();
    set_live(&mini, ".npmrc", "fund=true\n");
    let (mut app, mut engine) = screen(&mut mini);
    let captured = pane(&mut app, &mut engine, "~/.zshrc");
    assert_eq!(captured[..2], ["~/.zshrc · in sync", "In sync."]);
    assert!(captured[2].starts_with("Last captured "), "{captured:?}");
    assert!(captured[2].ends_with(", from mini."), "{captured:?}");
    assert_eq!(captured[3..], ["", "alias ll=ls"]);

    let changed = pane(&mut app, &mut engine, "~/.npmrc");
    assert_eq!(
        changed[..2],
        [
            "~/.npmrc · changed here",
            "Waiting in Capture, with its diff."
        ]
    );
    assert_eq!(changed.last().unwrap(), "fund=true");
}

#[test]
fn what_isnt_tracked_here_says_why_its_listed() {
    let (_world, mut mini, _laptop) = home();
    let (mut app, mut engine) = screen(&mut mini);
    assert_eq!(
        pane(&mut app, &mut engine, "~/.claude"),
        [
            "~/.claude/ · claude recipe",
            "dotlens has a recipe for this folder.",
            "Nothing in it is tracked. Press enter to see what it takes.",
            ""
        ]
    );
    assert_eq!(
        pane(&mut app, &mut engine, "work"),
        [
            "work · not used here",
            "This machine doesn't use the work profile.",
            "The data repo keeps its files for machines that do.",
            "",
            "~/.vpn/one.conf",
            "~/.vpn/two.conf"
        ]
    );
}

#[test]
fn enter_on_the_recipe_opens_the_tree_there_and_tracking_it_lists_its_files() {
    let (_world, mut mini, _laptop) = home();
    let (mut app, mut engine) = screen(&mut mini);
    pane(&mut app, &mut engine, "~/.claude");
    keys(&mut app, &mut engine, "⏎");
    let tree = app.tree.as_ref().unwrap();
    let selected = tree.selected_row().unwrap().node.path.to_string();
    assert_eq!(selected, "~/.claude");
    keys(&mut app, &mut engine, "␣s⏎⎋");
    assert!(app.tree.is_none(), "{:?}", notice(&app));
    let shown = rows(&app);
    assert!(
        shown.contains(&"~/.claude/settings.json · in sync".to_string()),
        "{shown:?}"
    );
    assert!(!shown.iter().any(|row| row.contains("recipe")), "{shown:?}");
}
