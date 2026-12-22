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
        (Panel::Capture, 6),
        (Panel::Apply, 3),
        (Panel::Conflicts, 1),
    ] {
        for row in 0..rows {
            let mut app = at(fixture::scenario(), panel, row);
            app.open.insert(path("~/.config/herdr/themes"));
            panes.push(text(&app, 54));
        }
    }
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
fn wrapped_prose_keeps_the_lines_style_on_every_line() {
    use ratatui::style::{Color, Modifier};
    let muted = Style::new().fg(Color::DarkGray);
    let line = Line::from(vec![
        Span::raw("or, if it isn't a secret, "),
        Span::styled("allow it", Style::new().fg(Color::Blue)),
        Span::raw(" in dotlens.toml"),
    ])
    .style(muted.add_modifier(Modifier::ITALIC));

    let wrapped = super::wrap(line, 20);

    assert!(wrapped.len() > 1);
    for line in &wrapped {
        for span in &line.spans {
            // As it's drawn: the line's style, then the word's own over it.
            let drawn = line.style.patch(span.style);
            let word = span.content.trim();
            let own = ["allow", "it"].contains(&word) && span.style.fg == Some(Color::Blue);
            let color = if own { Color::Blue } else { Color::DarkGray };
            assert_eq!(drawn.fg, Some(color), "{word:?} in {line}");
            assert!(drawn.add_modifier.contains(Modifier::ITALIC), "{word:?}");
        }
    }
}

#[test]
fn diff_lines_never_wrap() {
    let app = at(fixture::scenario(), Panel::Apply, 0);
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
    let app = at(fixture::scenario(), Panel::Apply, 2);
    let (_, lines) = super::lines(&app, 54);
    let style = |line: &Line| line.spans[0].style.patch(line.style);
    assert_eq!(lines[0].to_string(), "Deleted on laptop.");
    assert!(style(&lines[0]).add_modifier.contains(Modifier::BOLD));
    assert_eq!(style(&lines[0]).fg, Some(app.palette.gone));
    assert_eq!(
        lines[1].to_string(),
        "Apply deletes it here, after a backup."
    );
    assert_eq!(style(&lines[1]).fg, Some(app.palette.muted));
    assert!(!style(&lines[1]).add_modifier.contains(Modifier::BOLD));
    assert_eq!(lines[2].to_string(), "");
}
