//! Draws the `App` into a frame: header, the four panels, the right pane, the notice line and
//! two rows of key hints. Reads the state; never changes it.

use dotlens_core::{FileDiff, LineKind, Row, Side, State};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Widget};

use crate::app::{App, NoticeKind, Panel, UndecidedRow};
use crate::theme::Palette;

pub(crate) fn draw(app: &App, frame: &mut Frame) {
    let area = frame.area();
    let buf = frame.buffer_mut();
    if area.height < 5 || area.width < 20 {
        return;
    }
    header(app, buf, Rect { height: 1, ..area });
    let middle = Rect {
        y: area.y + 1,
        height: area.height - 4,
        ..area
    };
    let left_width = (area.width * 42 / 100).clamp(32, 48);
    let left = Rect {
        width: left_width,
        ..middle
    };
    let right = Rect {
        x: middle.x + left_width,
        width: middle.width - left_width,
        ..middle
    };
    panels(app, buf, left);
    pane(app, buf, right);
    notice(
        app,
        buf,
        Rect {
            y: area.bottom() - 3,
            height: 1,
            ..area
        },
    );
    hints(app, buf, area);
}

fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

fn fg(color: Color) -> Style {
    Style::new().fg(color)
}

fn width(spans: &[Span]) -> u16 {
    spans.iter().map(|s| s.width() as u16).sum()
}

fn header(app: &App, buf: &mut Buffer, area: Rect) {
    let p = &app.palette;
    let header = &app.data.overview.header;
    let profiles: Vec<&str> = header.profiles.iter().map(|p| p.as_str()).collect();
    let left = vec![
        Span::styled(" dotlens ", bold().fg(Color::Black).bg(p.focus)),
        Span::styled("  this machine: ", fg(p.muted)),
        Span::styled(header.machine.to_string(), bold()),
        Span::styled(
            if profiles.len() == 1 {
                " · profile: "
            } else {
                " · profiles: "
            },
            fg(p.muted),
        ),
        Span::styled(profiles.join(", "), bold()),
    ];
    let used = width(&left);
    Line::from(left).render(area, buf);

    let in_sync = format!(" · {} in sync ", app.data.overview.in_sync.len());
    let count = |n: usize, arrow: &str, long: &str, nothing: &str, short: bool| {
        let style = if n > 0 { bold().fg(p.key) } else { fg(p.muted) };
        let text = match (short, n) {
            (true, _) => format!("{arrow}{n}"),
            (false, 0) => nothing.to_string(),
            (false, _) => format!("{arrow}{n} {long}"),
        };
        Span::styled(text, style)
    };
    let forms: Vec<Vec<Span>> = match app.data.upstream {
        Some(up) => [false, true]
            .into_iter()
            .map(|short| {
                vec![
                    count(up.ahead, "↑", "to push", "nothing to push", short),
                    Span::styled(if short { " " } else { " · " }, fg(p.muted)),
                    count(up.behind, "↓", "to pull", "nothing to pull", short),
                    Span::styled(in_sync.clone(), fg(p.muted)),
                ]
            })
            .collect(),
        None => vec![vec![Span::styled(
            format!("not shared yet{in_sync}"),
            fg(p.muted),
        )]],
    };
    // The long form when it fits, the short one when it doesn't, nothing when neither does.
    if let Some(form) = forms
        .into_iter()
        .find(|form| area.width.saturating_sub(width(form)) > used + 1)
    {
        let w = width(&form);
        Line::from(form).render(
            Rect {
                x: area.right() - w,
                width: w,
                ..area
            },
            buf,
        );
    }
}

/// Each panel's height: what it lists plus borders, with the focused one taking what's spare.
/// When they don't all fit, the others shrink first.
fn panel_heights(app: &App, total: u16) -> [u16; 4] {
    let want = Panel::ALL.map(|p| app.len(p).max(1) as u16 + 2);
    let focus = app.focus.index();
    let sum: u16 = want.iter().sum();
    let mut heights = want;
    if sum <= total {
        heights[focus] += total - sum;
        return heights;
    }
    let cap = (total / 6).max(3);
    for (i, h) in heights.iter_mut().enumerate() {
        *h = if i == focus { 0 } else { want[i].min(cap) };
    }
    let mut rest = total.saturating_sub(heights.iter().sum());
    if rest < 3 {
        for (i, h) in heights.iter_mut().enumerate() {
            *h = if i == focus { 0 } else { 3 };
        }
        rest = total.saturating_sub(heights.iter().sum());
    }
    heights[focus] = rest.max(3);
    heights
}

fn panels(app: &App, buf: &mut Buffer, area: Rect) {
    let p = &app.palette;
    let heights = panel_heights(app, area.height);
    let mut y = area.y;
    for (panel, height) in Panel::ALL.into_iter().zip(heights) {
        let height = height.min(area.bottom().saturating_sub(y));
        if height < 2 {
            break;
        }
        let rect = Rect { y, height, ..area };
        y += height;
        let focused = app.focus == panel;
        let count = match panel {
            Panel::Undecided => {
                let (new, suggested) = app.undecided_counts();
                let parts: Vec<String> = [(new, "new"), (suggested, "suggested")]
                    .into_iter()
                    .filter(|(n, _)| *n > 0)
                    .map(|(n, what)| format!("{n} {what}"))
                    .collect();
                if parts.is_empty() {
                    "0".to_string()
                } else {
                    parts.join(" · ")
                }
            }
            _ => app.len(panel).to_string(),
        };
        let title = format!(" {} {} ({count}) ", panel.index() + 1, panel.title());
        let len = app.len(panel);
        let inner_height = height.saturating_sub(2) as usize;
        let selected = app.selected[panel.index()];
        // Keep the selection in view.
        let offset = (selected + 1).saturating_sub(inner_height);
        let mut block = framed(p, focused, title);
        if len > inner_height {
            block = block.title_bottom(
                Line::styled(
                    format!(
                        " {}–{} of {len} ",
                        offset + 1,
                        (offset + inner_height).min(len)
                    ),
                    fg(if focused { p.focus } else { p.muted }),
                )
                .right_aligned(),
            );
        }
        let inner = block.inner(rect);
        block.render(rect, buf);
        if len == 0 {
            let empty = match panel {
                Panel::Capture => "Nothing to capture.",
                Panel::Restore => "Nothing to restore.",
                Panel::Conflicts => "No conflicts.",
                Panel::Undecided => "Nothing new to track.",
            };
            Span::styled(empty, fg(p.muted)).render(
                Rect {
                    x: inner.x + 1,
                    width: inner.width.saturating_sub(1),
                    height: 1,
                    ..inner
                },
                buf,
            );
            continue;
        }
        let lines: Vec<RowText> = match panel {
            Panel::Undecided => app
                .undecided_rows()
                .iter()
                .map(|row| undecided_text(app, row))
                .collect(),
            _ => app
                .rows(panel)
                .iter()
                .map(|row| row_text(p, panel, row))
                .collect(),
        };
        for (k, line) in lines.iter().skip(offset).take(inner_height).enumerate() {
            let at = Rect {
                y: inner.y + k as u16,
                height: 1,
                ..inner
            };
            let is_selected = offset + k == selected;
            draw_row(p, buf, at, line, is_selected, focused);
        }
    }
}

/// A rounded box, its border and title in the focus color when focused.
fn framed(p: &Palette, focused: bool, title: String) -> Block<'static> {
    let (border, title_style) = if focused {
        (bold().fg(p.focus), bold().fg(p.focus))
    } else {
        (fg(p.border), bold().fg(Color::Reset))
    };
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(border)
        .title(Line::styled(title, title_style))
}

/// A row's parts: the mark, a fold arrow or indent, the path, and the note at the right edge.
struct RowText {
    lead: &'static str,
    lead_color: Color,
    /// Never cut, unlike the path after it.
    prefix: &'static str,
    label: String,
    note: String,
    note_color: Color,
}

/// Where the other side's change came from: a machine, or the data repo when it was this
/// machine's own commit.
fn there(row: &Row) -> String {
    match &row.file.changed_by {
        Some(machine) => format!("on {machine}"),
        None => "in the repo".into(),
    }
}

fn row_text(p: &Palette, panel: Panel, row: &Row) -> RowText {
    let mode = |mode_only: bool| if mode_only { "mode " } else { "" };
    let (note, note_color) = match row.file.state {
        State::ChangedHere { mode_only } => (format!("{}changed here", mode(mode_only)), p.capture),
        State::DeletedHere => ("deleted here".into(), p.gone),
        State::Untracked => ("new".into(), p.fresh),
        State::ChangedThere { mode_only } => (
            format!("{}changed {}", mode(mode_only), there(row)),
            p.restore,
        ),
        State::DeletedThere => (format!("deleted {}", there(row)), p.gone),
        State::MissingHere => ("not here yet".into(), p.restore),
        State::Conflict {
            first_sync: true, ..
        } => ("differs · first sync here".into(), p.conflict),
        State::Conflict { mode_only, .. } => (
            format!("{}changed here and {}", mode(mode_only), there(row)),
            p.conflict,
        ),
        State::Clean { .. } => ("in sync".into(), p.muted),
    };
    let _ = panel;
    RowText {
        lead: "  ",
        lead_color: p.mark,
        prefix: "",
        label: row.file.path.to_string(),
        note,
        note_color,
    }
}

fn undecided_text(app: &App, row: &UndecidedRow) -> RowText {
    let p = &app.palette;
    let fold = |open: bool| if open { "▾ " } else { "▸ " };
    let name = |path: &dotlens_core::HomePath| {
        let path = path.to_string();
        path.rsplit('/').next().unwrap_or(&path).to_string()
    };
    const INSIDE: &str = "    ";
    let (prefix, label, note, note_color) = match *row {
        UndecidedRow::File { row, inside: true } => {
            (INSIDE, name(&row.file.path), "new".to_string(), p.muted)
        }
        UndecidedRow::File { row, inside: false } => {
            ("", row.file.path.to_string(), "new".to_string(), p.muted)
        }
        UndecidedRow::Folder { group, open } => {
            let group = &app.data.overview.undecided[group];
            let folder = group.folder.as_ref().expect("a folder group");
            (
                fold(open),
                format!("{folder}/"),
                format!("{} new", group.files.len()),
                p.fresh,
            )
        }
        UndecidedRow::Suggested { index, open } => {
            let suggested = &app.data.suggested[index];
            (
                fold(open),
                format!("{}/", suggested.folder),
                format!("{} files · suggested", suggested.files.len()),
                p.muted,
            )
        }
        UndecidedRow::SuggestedFile { path } => {
            (INSIDE, name(path), "suggested".to_string(), p.muted)
        }
    };
    RowText {
        lead: "  ",
        lead_color: p.mark,
        prefix,
        label,
        note,
        note_color,
    }
}

fn draw_row(p: &Palette, buf: &mut Buffer, at: Rect, row: &RowText, selected: bool, focused: bool) {
    let highlight = selected && focused;
    let over = |style: Style| {
        if highlight {
            style.fg(p.selected_fg).bg(p.selected_bg)
        } else {
            style
        }
    };
    if highlight {
        buf.set_style(at, Style::new().bg(p.selected_bg));
    }
    let label_style = over(if selected && !focused {
        bold()
    } else {
        Style::new()
    });
    buf.set_stringn(at.x, at.y, row.lead, 2, over(bold().fg(row.lead_color)));
    buf.set_string(at.x + 2, at.y, row.prefix, label_style);
    let x = at.x + 2 + row.prefix.chars().count() as u16;
    let note_len = row.note.chars().count() as u16;
    let note_x = at.right().saturating_sub(1 + note_len);
    let room = note_x.saturating_sub(1 + x) as usize;
    let label_len = row.label.chars().count();
    // The note sits one cell in from the right edge; the label gets the rest, at least 12
    // cells. When both don't fit, the note goes and the label takes the line.
    if note_len > 0 && room >= label_len.min(12) {
        buf.set_string(x, at.y, fit_path(&row.label, room), label_style);
        buf.set_string(note_x, at.y, &row.note, over(fg(row.note_color)));
    } else {
        let room = at.right().saturating_sub(1 + x) as usize;
        buf.set_string(x, at.y, fit_path(&row.label, room), label_style);
    }
}

/// Cuts a path from the left so the file name stays, at a folder boundary when there is one:
/// `…/herdr/config.toml`.
pub(crate) fn fit_path(path: &str, max: usize) -> String {
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= max {
        return path.to_string();
    }
    if max <= 1 {
        return "…".chars().take(max).collect();
    }
    let tail: String = chars[chars.len() - (max - 1)..].iter().collect();
    match tail.find('/') {
        Some(slash) if slash < tail.len() - 1 => format!("…{}", &tail[slash..]),
        _ => format!("…{tail}"),
    }
}

/// The row the right pane describes: the focused panel's selection.
fn pane(app: &App, buf: &mut Buffer, area: Rect) {
    let p = &app.palette;
    let (title, lines) = pane_content(app);
    let block = framed(p, false, title);
    let inner = block.inner(area);
    block.render(area, buf);
    let text = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(1),
        ..inner
    };
    for (k, line) in lines.into_iter().take(text.height as usize).enumerate() {
        line.render(
            Rect {
                y: text.y + k as u16,
                height: 1,
                ..text
            },
            buf,
        );
    }
}

fn pane_content(app: &App) -> (String, Vec<Line<'static>>) {
    let p = &app.palette;
    let selected = app.selected[app.focus.index()];
    let file_pane = |row: &Row| {
        let note = row_text(p, app.focus, row).note;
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

fn notice(app: &App, buf: &mut Buffer, area: Rect) {
    let p = &app.palette;
    let Some(notice) = &app.notice else {
        return;
    };
    let (glyph, color) = match notice.kind {
        NoticeKind::Done => ("✓ ", p.ok),
        NoticeKind::Error => ("✗ ", p.error),
        NoticeKind::Info => ("↻ ", p.info),
    };
    let mut spans = vec![
        Span::styled(glyph, bold().fg(color)),
        Span::styled(notice.text.clone(), fg(color)),
    ];
    if let Some(warning) = &notice.warning {
        spans.push(Span::styled(format!(" · {warning}"), fg(p.conflict)));
    }
    Line::from(spans).render(
        Rect {
            x: area.x + 1,
            width: area.width.saturating_sub(2),
            ..area
        },
        buf,
    );
}

/// The focused panel's keys, then the keys that work everywhere. Labels pad to one width so
/// the keys line up; a row that doesn't fit drops hints from its end, never cutting a key.
fn hints(app: &App, buf: &mut Buffer, area: Rect) {
    let p = &app.palette;
    let names = [
        "Capture",
        "Restore",
        "Conflicts",
        "Undecided",
        "Diff",
        "Global",
        "Tree",
    ];
    let pad = names.iter().map(|n| n.len()).max().unwrap_or(0) + 2;
    let rows = [
        (app.focus.title(), app.hints()),
        ("Global", app.global_hints()),
    ];
    for (k, (name, mut hints)) in rows.into_iter().enumerate() {
        let label = format!("{:<pad$}", format!("{name}:"));
        let room = area.width.saturating_sub(2) as usize;
        let len = |hints: &[(&str, &str)]| {
            label.len()
                + hints
                    .iter()
                    .enumerate()
                    .map(|(i, (key, what))| if i > 0 { 3 } else { 0 } + key.chars().count() + 1 + what.chars().count())
                    .sum::<usize>()
        };
        while hints.len() > 1 && len(&hints) > room {
            hints.pop();
        }
        if hints.is_empty() {
            continue;
        }
        let mut spans = vec![Span::styled(label, fg(p.muted))];
        for (i, (key, what)) in hints.iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled(" · ", fg(p.muted)));
            }
            spans.push(Span::styled(key.to_string(), bold().fg(p.key)));
            spans.push(Span::raw(format!(" {what}")));
        }
        Line::from(spans).render(
            Rect {
                x: area.x + 1,
                y: area.bottom() - 2 + k as u16,
                width: area.width.saturating_sub(2),
                height: 1,
            },
            buf,
        );
    }
}

#[cfg(test)]
mod tests;
