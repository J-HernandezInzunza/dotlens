use dotlens_core::{BaseKind, Theme};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::app::{App, Panel};
use crate::fixture::{self, path};

fn text(app: &App, width: u16) -> String {
    let (title, lines) = super::lines(app, width);
    let body: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
    format!("[{title}]\n{}", body.join("\n"))
}

fn at(data: crate::app::Data, panel: Panel, row: usize) -> App {
    let mut app = App::new(data, Theme::Dark);
    app.focus = panel;
    app.selected[panel.index()] = row;
    app
}

#[test]
fn the_pane_for_every_kind_of_row() {
    let mut panes = Vec::new();
    for (panel, rows) in [
        (Panel::Capture, 2),
        (Panel::Restore, 3),
        (Panel::Conflicts, 1),
        (Panel::Undecided, 5),
    ] {
        for row in 0..rows {
            panes.push(text(&at(fixture::scenario(), panel, row), 54));
        }
    }
    let mut app = at(fixture::scenario(), Panel::Undecided, 0);
    app.folded.clear();
    app.selected[3] = 5;
    panes.push(text(&app, 54));
    insta::assert_snapshot!(panes.join("\n\n"));
}

#[test]
fn a_conflict_without_a_base_says_why_each_side_shows_whole() {
    for (base, says) in [
        (BaseKind::FirstSync, "mini hasn't synced this file before"),
        (
            BaseKind::Lost {
                commit: "abc123".into(),
            },
            "The last sync's commit is gone",
        ),
    ] {
        let mut data = fixture::scenario();
        if let Some(Ok(diff)) = data.conflicts.get_mut(&path("~/.zshrc")) {
            diff.base = base;
        }
        let pane = text(&at(data, Panel::Conflicts, 0), 55);
        assert!(pane.contains(says), "{pane}");
    }
}

#[test]
fn prose_wraps_at_spaces_and_keeps_its_indent() {
    let line = Line::from(vec![
        Span::raw("  "),
        Span::styled("move the secret out of the file", Style::new()),
        Span::raw(" then capture it"),
    ]);
    let wrapped: Vec<String> = super::wrap(line, 20)
        .iter()
        .map(|l| l.to_string())
        .collect();
    assert_eq!(
        wrapped,
        [
            "  move the secret",
            "  out of the file",
            "  then capture it"
        ]
    );
}

#[test]
fn diff_lines_never_wrap() {
    let app = at(fixture::scenario(), Panel::Restore, 0);
    let (_, narrow) = super::lines(&app, 12);
    let (_, wide) = super::lines(&app, 80);
    assert_eq!(narrow.len(), wide.len());
}

#[test]
fn a_word_longer_than_the_line_breaks_instead_of_being_cut() {
    let line = Line::raw(
        "Data repo  /private/var/folders/72/x3d_8xp901vfkt88kg67fwr40000gn/T/repo  ·  mini",
    );
    let wrapped: Vec<String> = super::wrap(line, 20)
        .iter()
        .map(|l| l.to_string())
        .collect();
    assert!(
        wrapped.iter().all(|l| l.chars().count() <= 20),
        "{wrapped:?}"
    );
    assert_eq!(
        wrapped.concat().replace(' ', ""),
        "Datarepo/private/var/folders/72/x3d_8xp901vfkt88kg67fwr40000gn/T/repo·mini"
    );
}

#[test]
fn a_note_states_the_fact_in_bold_then_what_happens_muted() {
    use ratatui::style::Modifier;
    let app = at(fixture::scenario(), Panel::Restore, 2);
    let (_, lines) = super::lines(&app, 54);
    let style = |line: &Line| line.spans[0].style.patch(line.style);
    assert_eq!(lines[0].to_string(), "Deleted on laptop.");
    assert!(style(&lines[0]).add_modifier.contains(Modifier::BOLD));
    assert_eq!(style(&lines[0]).fg, Some(app.palette.gone));
    assert_eq!(
        lines[1].to_string(),
        "Restore deletes it here, after a backup."
    );
    assert_eq!(style(&lines[1]).fg, Some(app.palette.muted));
    assert!(!style(&lines[1]).add_modifier.contains(Modifier::BOLD));
    assert_eq!(lines[2].to_string(), "");
}

#[test]
fn a_chosen_file_says_what_saving_does_with_it() {
    use dotlens_core::view::Choice;
    let mut app = at(fixture::scenario(), Panel::Undecided, 0);
    app.choices
        .insert(path("~/.config/herdr/keys.toml"), Choice::Track);
    let pane = text(&app, 54);
    assert!(
        pane.contains("Chosen: track.\ns saves it with your other choices"),
        "{pane}"
    );
    app.choices
        .insert(path("~/.config/herdr/keys.toml"), Choice::Ignore);
    let pane = text(&app, 54);
    assert!(
        pane.contains("Chosen: ignore.\ns saves it with your other choices"),
        "{pane}"
    );
}

#[test]
fn a_folder_says_what_is_chosen_inside_it() {
    use dotlens_core::view::Choice;
    // Undecided row 1 is ~/.config/herdr/themes/ (dawn, dusk); row 4 the suggested commands/.
    let mut app = at(fixture::scenario(), Panel::Undecided, 1);
    app.choices
        .insert(path("~/.config/herdr/themes/dawn.toml"), Choice::Track);
    let pane = text(&app, 54);
    assert!(
        pane.contains("Chosen inside: 1 track · 1 not chosen.\ns saves the choices"),
        "{pane}"
    );
    app.choices
        .insert(path("~/.config/herdr/themes/dusk.toml"), Choice::Ignore);
    app.choices
        .insert(path("~/.config/herdr/themes/dawn.toml"), Choice::Ignore);
    assert!(text(&app, 54).contains("Chosen: ignore all 2 files."));
    let mut app = at(fixture::scenario(), Panel::Undecided, 4);
    for file in app.data.suggested[0].files.clone() {
        app.choices.insert(file, Choice::Track);
    }
    let pane = text(&app, 54);
    assert!(pane.contains("Chosen: track all"), "{pane}");
    assert!(
        !pane.contains("Nothing in it is tracked until you choose"),
        "{pane}"
    );
}

#[test]
fn a_chosen_suggested_file_doesnt_also_say_it_isnt_tracked() {
    use dotlens_core::view::Choice;
    let mut app = at(fixture::scenario(), Panel::Undecided, 0);
    app.folded.clear();
    app.selected[3] = 5;
    let file = app.data.suggested[0].files[0].clone();
    app.choices.insert(file, Choice::Track);
    let pane = text(&app, 54);
    assert!(pane.contains("Chosen: track."), "{pane}");
    assert!(!pane.contains("Not tracked"), "{pane}");
}
