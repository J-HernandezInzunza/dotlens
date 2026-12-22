//! Draws the `App` into a frame: header, the four panels, the right pane, the notice line and
//! two rows of key hints. Reads the state; never changes it.

use dotlens_core::view::Upstream;
use dotlens_core::view::{Choice, ChoiceSummary, Mark};
use dotlens_core::{Row, State};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Widget};

use crate::app::{App, NoticeKind, Panel, UndecidedRow};
use crate::dialog::{self, Dialog};
use crate::layout::{self, Areas};
use crate::pane;
use crate::theme::Palette;

pub(crate) fn draw(app: &App, frame: &mut Frame) {
    let Some(areas) = layout::areas(app, frame.area()) else {
        return;
    };
    let screen = frame.area();
    let buf = frame.buffer_mut();
    header(app, buf, areas.header);
    match layout::tree(screen) {
        Some(tree_areas) if app.tree.is_some() => tree::draw(app, buf, tree_areas),
        _ => {
            panels(app, buf, &areas);
            pane(app, buf, areas.pane);
        }
    }
    notice(app, buf, areas.notice);
    hints(app, buf, areas.hints);
    dialog::draw(app, buf, screen);
}

pub(crate) fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

pub(crate) fn fg(color: Color) -> Style {
    Style::new().fg(color)
}

fn width(spans: &[Span]) -> u16 {
    spans.iter().map(|s| s.width() as u16).sum()
}

fn header(app: &App, buf: &mut Buffer, area: Rect) {
    let p = &app.palette;
    let header = &app.data.overview.header;
    let profiles: Vec<&str> = header.profiles.iter().map(|p| p.as_str()).collect();
    let names = profiles.join(", ");
    let long = vec![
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
        Span::styled(names.clone(), bold()),
    ];
    // Tight: the labels go before the names or the counts do.
    let compact = vec![
        Span::styled(" dotlens ", bold().fg(Color::Black).bg(p.focus)),
        Span::raw("  "),
        Span::styled(header.machine.to_string(), bold()),
        Span::styled(" · ", fg(p.muted)),
        Span::styled(names, bold()),
    ];
    // In sync against every tracked file, so the count has something to move against: files
    // in the panels (Undecided's aren't tracked yet) and the ones in sync.
    let overview = &app.data.overview;
    let synced = overview.in_sync.len();
    let tracked =
        synced + overview.capture.len() + overview.restore.len() + overview.conflicts.len();
    let in_sync = match (synced, tracked) {
        (_, 0) => " · nothing tracked yet ".to_string(),
        (1, 1) => " · 1 file in sync ".to_string(),
        (n, t) if n == t => format!(" · all {t} files in sync "),
        (n, 1) => format!(" · {n} of 1 file in sync "),
        (n, t) => format!(" · {n} of {t} files in sync "),
    };
    // Counts of commits, not files: the panels list files.
    let ahead = |up: Upstream, short: bool| {
        let style = if up.ahead > 0 {
            bold().fg(p.key)
        } else {
            fg(p.muted)
        };
        let text = match (short, up.ahead) {
            (true, n) => format!("↑{n}"),
            (false, 0) => "no commits to push".to_string(),
            (false, 1) => "↑1 commit to push".to_string(),
            (false, n) => format!("↑{n} commits to push"),
        };
        Span::styled(text, style)
    };
    let behind = |up: Upstream, short: bool| {
        let style = if up.behind > 0 {
            bold().fg(p.key)
        } else {
            fg(p.muted)
        };
        let text = match (short, up.behind) {
            _ if app.fetching && short => "↓…".to_string(),
            _ if app.fetching => "checking…".to_string(),
            (true, n) => format!("↓{n}"),
            (false, 0) => "none to pull".to_string(),
            (false, n) => format!("↓{n} to pull"),
        };
        Span::styled(text, style)
    };
    let forms: Vec<Vec<Span>> = match app.data.upstream {
        Some(up) => [false, true]
            .into_iter()
            .map(|short| {
                vec![
                    ahead(up, short),
                    Span::styled(if short { " " } else { " · " }, fg(p.muted)),
                    behind(up, short),
                    Span::styled(in_sync.clone(), fg(p.muted)),
                ]
            })
            .collect(),
        None => vec![vec![Span::styled(
            format!("not shared yet{in_sync}"),
            fg(p.muted),
        )]],
    };
    // Each form of the counts, longest first, with the labelled names, then the compact ones:
    // the labels go before the counts lose their words. With no room for even the shortest,
    // no counts.
    let fits =
        |left: &[Span], right: &[Span]| area.width.saturating_sub(width(right)) > width(left) + 1;
    let choice = forms.iter().find_map(|form| {
        [&long, &compact]
            .into_iter()
            .find(|left| fits(left, form))
            .map(|left| (left.clone(), form))
    });
    let (left, right) = match choice {
        Some((left, right)) => (left, Some(right.clone())),
        None => (long, None),
    };
    Line::from(left).render(area, buf);
    if let Some(form) = right {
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

fn panels(app: &App, buf: &mut Buffer, areas: &Areas) {
    let p = &app.palette;
    for (panel, rect) in Panel::ALL.into_iter().zip(areas.panels) {
        if rect.is_empty() {
            continue;
        }
        let focused = app.focus == panel && !app.diff;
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
        let marked = match (panel, app.marked[panel.index()].len(), app.choices.len()) {
            (Panel::Undecided, _, 0) => String::new(),
            (Panel::Undecided, _, n) => format!(" · {n} chosen"),
            (_, 0, _) => String::new(),
            (_, n, _) => format!(" · {n} marked"),
        };
        let title = |count: &str| {
            format!(
                " {} {} ({count}){marked} ",
                panel.index() + 1,
                panel.title()
            )
        };
        let mut title = title(&count);
        // Tight with choices made: Undecided's count loses its detail so "· N chosen" shows.
        // Without choices the detail stays (a bare count read as unclear), cut if need be.
        if panel == Panel::Undecided
            && !marked.is_empty()
            && title.chars().count() + 2 > rect.width as usize
        {
            // "(3)" beside "4 chosen" would mix rows with files.
            title = format!(" {} {}{marked} ", panel.index() + 1, panel.title());
        }
        let len = app.len(panel);
        let inner = layout::inner(rect);
        let visible = inner.height as usize;
        let offset = app.offset[panel.index()];
        let selected = app.selected[panel.index()];
        let mut block = framed(p, focused, title, rect.width);
        if len > visible && visible > 0 {
            block = block.title_bottom(
                Line::styled(
                    format!(" {}–{} of {len} ", offset + 1, (offset + visible).min(len)),
                    fg(if focused { p.focus } else { p.muted }),
                )
                .right_aligned(),
            );
        }
        block.render(rect, buf);
        if len == 0 {
            let empty = match panel {
                Panel::Capture => "Nothing to capture.",
                Panel::Apply => "Nothing to apply.",
                Panel::Conflicts => "No conflicts.",
                Panel::Undecided => "Nothing new to track.",
            };
            Span::styled(empty, fg(p.muted)).render(
                Rect {
                    x: inner.x + 1,
                    width: inner.width.saturating_sub(1),
                    height: inner.height.min(1),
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
                .map(|row| {
                    let mut text = row_text(p, row);
                    if app.marked[panel.index()].contains(&row.file.path) {
                        text.lead = "● ";
                    }
                    text
                })
                .collect(),
        };
        for (k, line) in lines.iter().skip(offset).take(visible).enumerate() {
            let at = Rect {
                y: inner.y + k as u16,
                height: 1,
                ..inner
            };
            draw_row(p, buf, at, line, offset + k == selected, focused);
        }
    }
}

/// A rounded box, its border and title in the focus color when focused. A title too long for
/// the box is cut, ending in "…".
pub(crate) fn framed(p: &Palette, focused: bool, title: String, width: u16) -> Block<'static> {
    let room = width.saturating_sub(2) as usize;
    let title = if title.chars().count() > room && room >= 2 {
        let kept: String = title.chars().take(room - 2).collect();
        format!("{kept}… ")
    } else {
        title
    };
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
pub(crate) struct RowText {
    pub lead: &'static str,
    lead_color: Color,
    /// Never cut, unlike the path after it.
    prefix: &'static str,
    label: String,
    pub note: String,
    /// The note without its detail, for a tight row.
    short: String,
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

pub(crate) fn row_text(p: &Palette, row: &Row) -> RowText {
    let mode = |mode_only: bool| if mode_only { "mode " } else { "" };
    let (note, short, note_color) = match row.file.state {
        State::ChangedHere { mode_only } => {
            let note = format!("{}changed here", mode(mode_only));
            (note.clone(), note, p.capture)
        }
        State::DeletedHere => ("deleted here".into(), "deleted".into(), p.gone),
        State::Untracked => ("new".into(), "new".into(), p.fresh),
        State::ChangedThere { mode_only } => (
            format!("{}changed {}", mode(mode_only), there(row)),
            format!("{}changed", mode(mode_only)),
            p.restore,
        ),
        State::DeletedThere => (format!("deleted {}", there(row)), "deleted".into(), p.gone),
        State::MissingHere => ("not here yet".into(), "not here".into(), p.restore),
        State::Conflict {
            first_sync: true, ..
        } => (
            "differs · first sync here".into(),
            "differs".into(),
            p.conflict,
        ),
        State::Conflict { mode_only, .. } => (
            format!("{}changed here and {}", mode(mode_only), there(row)),
            "both sides".into(),
            p.conflict,
        ),
        State::Clean { .. } => ("in sync".into(), "in sync".into(), p.muted),
    };
    RowText {
        lead: "  ",
        lead_color: p.mark,
        prefix: "",
        label: row.file.path.to_string(),
        note,
        short,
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
    // A file's choice, as its note.
    let file_note = |path: &dotlens_core::HomePath, otherwise: &str, color: Color| match app
        .choices
        .get(path)
    {
        Some(Choice::Track) => ("→ track".to_string(), p.mark),
        Some(Choice::Ignore) => ("→ ignore".to_string(), p.mark),
        None => (otherwise.to_string(), color),
    };
    // A folder's choices, so they show folded too: "1 track · 1 ignore · 2 new".
    let folder_note = |summary: ChoiceSummary, open_word: &str, unchosen: (String, Color)| {
        if summary.mark() == Mark::None {
            return unchosen;
        }
        let parts: Vec<String> = [
            (summary.track, "track"),
            (summary.ignore, "ignore"),
            (summary.open, open_word),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        let color = match summary.mark() {
            Mark::Track => p.fresh,
            Mark::Ignore => p.gone,
            _ => p.mark,
        };
        (parts.join(" · "), color)
    };
    let files = |paths: Vec<&dotlens_core::HomePath>| ChoiceSummary::of(paths, &app.choices);
    let (prefix, label, (note, note_color), summary) = match *row {
        UndecidedRow::File { row, inside } => (
            if inside { INSIDE } else { "" },
            if inside {
                name(&row.file.path)
            } else {
                row.file.path.to_string()
            },
            file_note(&row.file.path, "new", p.muted),
            files(vec![&row.file.path]),
        ),
        UndecidedRow::Folder { group, open } => {
            let group = &app.data.overview.undecided[group];
            let folder = group.folder.as_ref().expect("a folder group");
            let summary = files(group.files.iter().map(|row| &row.file.path).collect());
            (
                fold(open),
                format!("{folder}/"),
                folder_note(
                    summary,
                    "new",
                    (format!("{} new", group.files.len()), p.fresh),
                ),
                summary,
            )
        }
        UndecidedRow::Suggested { index, open } => {
            let suggested = &app.data.suggested[index];
            let summary = files(suggested.files.iter().collect());
            (
                fold(open),
                format!("{}/", suggested.folder),
                folder_note(
                    summary,
                    "suggested",
                    (
                        format!("{} files · suggested", suggested.files.len()),
                        p.muted,
                    ),
                ),
                summary,
            )
        }
        UndecidedRow::SuggestedFile { path } => (
            INSIDE,
            name(path),
            file_note(path, "suggested", p.muted),
            files(vec![path]),
        ),
    };
    // + all chosen to track, × all to ignore, ± a mix.
    let (lead, lead_color) = match summary.mark() {
        Mark::None => ("  ", p.mark),
        Mark::Track => ("+ ", p.fresh),
        Mark::Ignore => ("× ", p.gone),
        Mark::Mixed => ("± ", p.mark),
    };
    // Tight: a file keeps its choice; a folder keeps what's chosen and drops what isn't.
    let short = match summary.mark() {
        Mark::Track => "→ track".to_string(),
        Mark::Ignore => "→ ignore".to_string(),
        Mark::Mixed => [(summary.track, "track"), (summary.ignore, "ignore")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, what)| format!("{n} {what}"))
            .collect::<Vec<_>>()
            .join(" · "),
        Mark::None => note.split(" · ").last().unwrap_or(&note).to_string(),
    };
    RowText {
        lead,
        lead_color,
        prefix,
        label,
        note,
        short,
        note_color,
    }
}

fn draw_row(p: &Palette, buf: &mut Buffer, at: Rect, row: &RowText, selected: bool, focused: bool) {
    let highlight = selected && focused;
    let over = |style: Style| {
        if highlight {
            style.patch(p.selected())
        } else {
            style
        }
    };
    if highlight {
        buf.set_style(at, p.selected());
    }
    let label_style = over(if selected && !focused {
        bold()
    } else {
        Style::new()
    });
    // Two cells: the row's mark (● + × − ±), then a space. The selected row shows in reverse
    // video, which needs no color.
    buf.set_stringn(at.x, at.y, row.lead, 2, over(bold().fg(row.lead_color)));
    buf.set_string(at.x + 2, at.y, row.prefix, label_style);
    let x = at.x + 2 + row.prefix.chars().count() as u16;
    let label_len = row.label.chars().count();
    // The note sits one cell in from the right edge; the path gets the rest. When the whole
    // path doesn't fit, the note drops its detail first, then the path is cut down to 12 cells,
    // then the note goes and the path takes the line.
    let place = |note: &str| {
        let note_x = at.right().saturating_sub(1 + note.chars().count() as u16);
        (note_x, note_x.saturating_sub(1 + x) as usize)
    };
    let (long_x, long_room) = place(&row.note);
    let (short_x, short_room) = place(&row.short);
    let chosen = if long_room >= label_len {
        Some((long_x, long_room, &row.note))
    } else if short_room >= label_len.min(12) {
        Some((short_x, short_room, &row.short))
    } else {
        None
    };
    match chosen {
        Some((note_x, room, note)) => {
            buf.set_string(x, at.y, fit_path(&row.label, room), label_style);
            buf.set_string(note_x, at.y, note, over(fg(row.note_color)));
        }
        None => {
            let room = at.right().saturating_sub(1 + x) as usize;
            buf.set_string(x, at.y, fit_path(&row.label, room), label_style);
        }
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

/// The selected row's diff or description, scrolled; framed in the focus color when focused.
fn pane(app: &App, buf: &mut Buffer, area: Rect) {
    let p = &app.palette;
    let text = layout::pane_text(area);
    let (title, lines) = pane::lines(app, text.width);
    let visible = text.height as usize;
    let mut block = framed(p, app.diff, title, area.width);
    if lines.len() > visible {
        block = block.title_bottom(
            Line::styled(
                format!(
                    " {}–{} of {} ",
                    app.diff_scroll + 1,
                    (app.diff_scroll + visible).min(lines.len()),
                    lines.len()
                ),
                fg(if app.diff { p.focus } else { p.muted }),
            )
            .right_aligned(),
        );
    }
    block.render(area, buf);
    for (k, line) in lines
        .into_iter()
        .skip(app.diff_scroll)
        .take(visible)
        .enumerate()
    {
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
fn hints(app: &App, buf: &mut Buffer, rows_at: [Rect; 2]) {
    let p = &app.palette;
    let names = [
        "Capture",
        "Apply",
        "Conflicts",
        "Undecided",
        "Diff",
        "Global",
        "Tree",
    ];
    let pad = names.iter().map(|n| n.len()).max().unwrap_or(0) + 2;
    let here = if let Some(Dialog::Plan(plan)) = &app.dialog {
        plan.title.as_str()
    } else if let Some(Dialog::Undo { .. }) = &app.dialog {
        "Undo"
    } else if let Some(Dialog::Quit(_)) = &app.dialog {
        "Quit"
    } else if app.dialog.is_some() {
        "Keys"
    } else if app.tree.is_some() {
        "Tree"
    } else if app.diff {
        "Diff"
    } else {
        app.focus.title()
    };
    let global = app
        .global_hints()
        .into_iter()
        .map(|(key, what)| (key, what.to_string()))
        .collect();
    let rows = [(here, app.hints()), ("Global", global)];
    for ((name, mut hints), area) in rows.into_iter().zip(rows_at) {
        // A plan's title can be longer than the panel names: it still gets a space.
        let pad = pad.max(name.chars().count() + 2);
        let label = format!("{:<pad$}", format!("{name}:"));
        let room = area.width.saturating_sub(2) as usize;
        let len = |hints: &[(&str, String)]| {
            label.len()
                + hints
                    .iter()
                    .enumerate()
                    .map(|(i, (key, what))| if i > 0 { 3 } else { 0 } + key.chars().count() + 1 + what.chars().count())
                    .sum::<usize>()
        };
        // Short of room, the last hint goes first, but never the way out (`esc`), nor the save
        // while there's something to save.
        let unsaved = app.unsaved() > 0;
        let stays = |key: &str| key.starts_with("esc") || (key == "s" && unsaved);
        while hints.len() > 1 && len(&hints) > room {
            match hints.iter().rposition(|(key, _)| !stays(key)) {
                Some(last) => hints.remove(last),
                None => hints.pop().expect("more than one"),
            };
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
                width: area.width.saturating_sub(2),
                ..area
            },
            buf,
        );
    }
}

pub(crate) mod tree;

#[cfg(test)]
pub(crate) mod tests;
