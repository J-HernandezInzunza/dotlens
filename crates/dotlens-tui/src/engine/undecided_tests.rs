//! Undecided: choosing track or ignore per file and folder, and saving the choices as one
//! commit.

use dotlens_core::view::Choice;
use dotlens_core::{Context, HomePath};

use super::tests::{confirm, notice, plan, plan_text};
use crate::app::{App, NoticeKind, Panel};
use crate::world::{self, World, keys, screen, set_live, snapshot};

/// mini tracks ~/.config/herdr and ~/.claude as folders. Then new files appear: herdr's
/// keys.toml and themes/{dawn,dusk}.toml. Claude's commands/ (review.md, ship.md) is a
/// suggested folder. Undecided: keys.toml, themes/ (open: dawn, dusk), commands/ (folded).
fn undecided() -> (World, Context) {
    let (world, mini, _laptop) = World::tracking(
        &[
            (".config/herdr/config.toml", "theme = \"dusk\"\n"),
            (".claude/settings.json", "{}\n"),
            (".claude/commands/review.md", "Review the diff.\n"),
            (".claude/commands/ship.md", "Ship it.\n"),
        ],
        &[".config/herdr", ".claude"],
    );
    set_live(&mini, ".config/herdr/keys.toml", "[keys]\n");
    set_live(&mini, ".config/herdr/themes/dawn.toml", "bg = \"light\"\n");
    set_live(&mini, ".config/herdr/themes/dusk.toml", "bg = \"dark\"\n");
    (world, mini)
}

fn chosen(app: &App) -> Vec<(String, Choice)> {
    app.choices
        .iter()
        .map(|(path, choice)| (path.to_string(), *choice))
        .collect()
}

fn path(text: &str) -> HomePath {
    HomePath::try_from(text.to_string()).unwrap()
}

#[test]
fn undecided_starts_focused_with_its_rows() {
    let (_world, mut mini) = undecided();
    let (app, _engine) = screen(&mut mini);
    assert_eq!(app.focus, Panel::Undecided);
    assert_eq!(app.len(Panel::Undecided), 5);
}

#[test]
fn space_cycles_a_file_through_track_ignore_and_clear_without_moving() {
    let (_world, mut mini) = undecided();
    let (mut app, mut engine) = screen(&mut mini);
    let keys_toml = "~/.config/herdr/keys.toml".to_string();
    keys(&mut app, &mut engine, "␣");
    assert_eq!(chosen(&app), [(keys_toml.clone(), Choice::Track)]);
    keys(&mut app, &mut engine, "␣");
    assert_eq!(chosen(&app), [(keys_toml, Choice::Ignore)]);
    keys(&mut app, &mut engine, "␣");
    assert!(chosen(&app).is_empty());
    assert_eq!(app.selected[Panel::Undecided.index()], 0);
}

#[test]
fn a_folder_row_chooses_every_file_in_it() {
    let (_world, mut mini) = undecided();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "ji");
    assert_eq!(
        chosen(&app),
        [
            ("~/.config/herdr/themes/dawn.toml".into(), Choice::Ignore),
            ("~/.config/herdr/themes/dusk.toml".into(), Choice::Ignore)
        ]
    );
    keys(&mut app, &mut engine, "t");
    assert!(chosen(&app).iter().all(|(_, c)| *c == Choice::Track));
    keys(&mut app, &mut engine, "j␣");
    assert_eq!(
        app.choices.get(&path("~/.config/herdr/themes/dawn.toml")),
        Some(&Choice::Ignore),
        "a file inside its folder"
    );
}

#[test]
fn shift_a_chooses_every_new_file_and_again_clears() {
    let (_world, mut mini) = undecided();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "A");
    assert_eq!(chosen(&app).len(), 3, "new files, not suggested ones");
    assert!(chosen(&app).iter().all(|(_, c)| *c == Choice::Track));
    keys(&mut app, &mut engine, "A");
    assert!(chosen(&app).is_empty());
}

#[test]
fn s_saves_every_choice_in_one_commit() {
    let (world, mut mini) = undecided();
    let (mut app, mut engine) = screen(&mut mini);
    // keys.toml: track. themes/: ignore. commands/ (the last row): track.
    keys(&mut app, &mut engine, "␣jiG␣");
    keys(&mut app, &mut engine, "s");
    assert_eq!(plan(&app).title, "Save choices");
    assert_eq!(confirm(&app), Some(("save 5 choices", false)));
    insta::assert_snapshot!(plan_text(&app));

    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    assert_eq!(
        world.subjects(&mini)[0],
        "Track ~/.claude/commands in base; capture 3 files from mini; ignore ~/.config/herdr/themes"
    );
    assert_eq!(
        snapshot(&mini, ".config/herdr/keys.toml").as_deref(),
        Some("[keys]\n")
    );
    assert_eq!(
        snapshot(&mini, ".claude/commands/review.md").as_deref(),
        Some("Review the diff.\n")
    );
    assert_eq!(snapshot(&mini, ".config/herdr/themes/dawn.toml"), None);
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Done,
            "Tracked and captured 3 files, ignoring 2 on every machine.".into()
        )
    );
    assert_eq!(app.len(Panel::Undecided), 0);
    assert!(app.choices.is_empty());
}

#[test]
fn with_capture_on_track_off_tracked_files_wait_in_capture() {
    let (world, mini) = undecided();
    let mut mini = world::capture_on_track(mini, false);
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "G␣s");
    assert!(
        plan_text(&app).contains("capture_on_track = false"),
        "{}",
        plan_text(&app)
    );
    assert!(
        !plan_text(&app).contains("! makes an exception"),
        "no ignore pattern changed: no legend"
    );
    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    assert_eq!(world.subjects(&mini)[0], "Track ~/.claude/commands in base");
    assert_eq!(snapshot(&mini, ".claude/commands/review.md"), None);
    let capture: Vec<String> = app
        .rows(Panel::Capture)
        .iter()
        .map(|row| row.file.path.to_string())
        .collect();
    assert_eq!(
        capture,
        ["~/.claude/commands/review.md", "~/.claude/commands/ship.md"]
    );
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Done,
            "Tracked 2 files; they wait in Capture.".into()
        )
    );
}

#[test]
fn s_with_nothing_chosen_and_c_here_say_what_to_do() {
    let (_world, mut mini) = undecided();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "s");
    assert!(app.dialog.is_none());
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Info,
            "Nothing chosen yet: space chooses track or ignore.".into()
        )
    );
    keys(&mut app, &mut engine, "c");
    assert_eq!(
        notice(&app),
        (NoticeKind::Info, "Choices here are saved with s.".into())
    );
}

#[test]
fn d_in_undecided_discards_the_choices_after_asking() {
    let (_world, mut mini) = undecided();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "␣d");
    assert_eq!(plan(&app).title, "Discard choices");
    keys(&mut app, &mut engine, "⏎");
    assert!(app.choices.is_empty());
}
