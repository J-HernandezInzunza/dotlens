//! What the right pane says about the selected row: its diff, or for a folder, what's in it.

use dotlens_core::{FileDiff, LineKind, Row, Side};
use ratatui::style::Style;
use ratatui::text::Line;

use crate::app::{App, Panel, UndecidedRow};
use crate::theme::Palette;
use crate::ui::{fg, row_text};

/// The pane's title and lines for the focused panel's selection.
pub(crate) fn content(app: &App) -> (String, Vec<Line<'static>>) {
    let p = &app.palette;
    let selected = app.selected[app.focus.index()];
    let file_pane = |row: &Row| {
        let note = row_text(p, row).note;
        let title = format!(" {} · {note} ", row.file.path);
        let lines = match app.data.diffs.get(&row.file.path) {
            Some(Ok(diff)) => diff_lines(p, diff),
            Some(Err(err)) => vec![Line::styled(
                format!("Couldn't read it: {err}"),
                fg(p.error),
            )],
            None => Vec::new(),
        };
        (title, lines)
    };
    match app.focus {
        Panel::Undecided => match app.undecided_rows().get(selected) {
            Some(UndecidedRow::File { row, .. }) => file_pane(row),
            Some(UndecidedRow::Folder { group, .. }) => {
                let group = &app.data.overview.undecided[*group];
                let folder = group.folder.as_ref().expect("a folder group");
                let mut lines = vec![Line::styled("New files in a tracked folder:", fg(p.muted))];
                lines.extend(
                    group
                        .files
                        .iter()
                        .map(|row| Line::styled(format!("  {}", row.file.path), fg(p.fresh))),
                );
                (
                    format!(" {folder}/ · {} new files ", group.files.len()),
                    lines,
                )
            }
            Some(UndecidedRow::Suggested { index, .. }) => {
                let suggested = &app.data.suggested[*index];
                let mut lines = vec![
                    Line::styled(
                        format!(
                            "The {} recipe suggests this folder. Nothing in it is tracked until you choose.",
                            suggested.recipe
                        ),
                        fg(p.muted),
                    ),
                    Line::styled("Its files here:", fg(p.muted)),
                ];
                lines.extend(suggested.files.iter().map(|path| {
                    let path = path.to_string();
                    Line::raw(format!("  {}", path.rsplit('/').next().unwrap_or(&path)))
                }));
                (
                    format!(
                        " {}/ · suggested by the {} recipe ",
                        suggested.folder, suggested.recipe
                    ),
                    lines,
                )
            }
            Some(UndecidedRow::SuggestedFile { path }) => {
                (format!(" {path} · suggested "), Vec::new())
            }
            None => (
                " Diff ".into(),
                vec![Line::styled("Nothing selected.", fg(p.muted))],
            ),
        },
        panel => match app.rows(panel).get(selected) {
            Some(row) => file_pane(row),
            None => (
                " Diff ".into(),
                vec![Line::styled("Nothing selected.", fg(p.muted))],
            ),
        },
    }
}

fn diff_lines(p: &Palette, diff: &FileDiff) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    match (&diff.old, &diff.new) {
        (Side::Text { mode: old }, Side::Text { mode: new }) if old != new => {
            lines.push(Line::styled(
                format!("mode {} → {}", String::from(*old), String::from(*new)),
                fg(p.muted),
            ));
        }
        (Side::Text { .. } | Side::Absent, Side::Text { .. } | Side::Absent) => {}
        (old, new) => {
            lines.push(Line::styled(format!("before: {}", side(old)), fg(p.muted)));
            lines.push(Line::styled(format!("after:  {}", side(new)), fg(p.muted)));
        }
    }
    for hunk in &diff.hunks {
        let range = |start: usize, len: usize| {
            if len == 1 {
                start.to_string()
            } else {
                format!("{start},{len}")
            }
        };
        lines.push(Line::styled(
            format!(
                "@@ -{} +{} @@",
                range(hunk.old_start, hunk.old_len),
                range(hunk.new_start, hunk.new_len)
            ),
            fg(p.hunk),
        ));
        for line in &hunk.lines {
            let (mark, style) = match line.kind {
                LineKind::Context => (' ', Style::new()),
                LineKind::Removed => ('-', fg(p.removed)),
                LineKind::Added => ('+', fg(p.added)),
            };
            lines.push(Line::styled(format!("{mark}{}", line.text), style));
        }
    }
    lines
}

fn side(side: &Side) -> String {
    match side {
        Side::Absent => "nothing".into(),
        Side::Text { mode } => format!("a text file, mode {}", String::from(*mode)),
        Side::Binary { mode, bytes } => format!(
            "a binary file of {bytes} bytes, mode {} (no diff shown)",
            String::from(*mode)
        ),
        Side::Link { target } => format!("a link to {target}"),
    }
}
