use dotlens_core::Theme;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::*;
use crate::fixture;

fn key(code: KeyCode) -> Msg {
    Msg::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

#[test]
fn starts_on_the_first_panel_with_rows() {
    let app = App::new(fixture::scenario(), Theme::Dark);
    assert_eq!(app.focus, Panel::Capture);

    let mut data = fixture::scenario();
    data.overview.capture.clear();
    let app = App::new(data, Theme::Dark);
    assert_eq!(app.focus, Panel::Restore);

    let app = App::new(fixture::quiet(), Theme::Dark);
    assert_eq!(app.focus, Panel::Capture);
}

#[test]
fn q_quits() {
    let mut app = App::new(fixture::scenario(), Theme::Dark);
    assert!(!app.quit);
    app.update(key(KeyCode::Char('q')));
    assert!(app.quit);
}

#[test]
fn undecided_lists_files_then_folders_open_and_suggestions_folded() {
    let app = App::new(fixture::scenario(), Theme::Dark);
    let rows: Vec<String> = app
        .undecided_rows()
        .iter()
        .map(|row| match row {
            UndecidedRow::File { row, inside } => format!("file {} {inside}", row.file.path),
            UndecidedRow::Folder { group, open } => {
                format!(
                    "folder {} {open}",
                    app.data.overview.undecided[*group].folder.as_ref().unwrap()
                )
            }
            UndecidedRow::Suggested { index, open } => {
                format!("suggested {} {open}", app.data.suggested[*index].folder)
            }
            UndecidedRow::SuggestedFile { path } => format!("suggested file {path}"),
        })
        .collect();
    assert_eq!(
        rows,
        [
            "file ~/.config/herdr/keys.toml false",
            "folder ~/.config/herdr/themes true",
            "file ~/.config/herdr/themes/dawn.toml true",
            "file ~/.config/herdr/themes/dusk.toml true",
            "suggested ~/.claude/commands false",
        ]
    );
}
