//! Draws the `App` into a frame: header, the four panels, the right pane, the notice line and
//! two rows of key hints. Reads the state; never changes it.

use std::collections::BTreeMap;

use dotlens_core::view::{Upstream, WhyNot};
use dotlens_core::{HomePath, Row, State};
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Widget};

use crate::app::{App, NoticeKind, Panel, PanelRow, left_to_choose};
use crate::dialog::{self, Dialog};
use crate::layout::{self, Areas, Rule, Slot};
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
    // In reverse, so the text is the terminal's own background: some light themes' black is a
    // gray that can't be read on their green.
    let name = Span::styled(" dotlens ", bold().fg(p.focus).reversed());
    let long = vec![
        name.clone(),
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
        name,
        Span::raw("  "),
        Span::styled(header.machine.to_string(), bold()),
        Span::styled(" · ", fg(p.muted)),
        Span::styled(names, bold()),
    ];
    // In sync against every tracked file, so the count has something to move against: files
    // in the panels (new ones that came with a folder aren't tracked yet) and the ones in sync.
    let overview = &app.data.overview;
    let synced = overview.in_sync.len();
    let to_capture = overview.capture.iter().filter(|row| !left_to_choose(row));
    let tracked = synced + to_capture.count() + overview.restore.len() + overview.conflicts.len();
    let cant = overview.cant_compare.len();
    let in_sync = match (synced, tracked) {
        (_, 0) if cant > 0 => String::new(),
        (_, 0) => " · nothing tracked yet".to_string(),
        (1, 1) => " · 1 file in sync".to_string(),
        // Not known of every file while some can't be compared.
        (n, t) if n == t && cant > 0 => format!(" · {n} files in sync"),
        (n, t) if n == t => format!(" · all {t} files in sync"),
        (n, 1) => format!(" · {n} of 1 file in sync"),
        (n, t) => format!(" · {n} of {t} files in sync"),
    };
    let cant = (cant > 0).then(|| {
        let text = format!(" · {cant} can't compare");
        Span::styled(text, bold().fg(p.conflict))
    });
    // The last of them leaves a cell at the screen's edge.
    let counts = |before: &str| {
        let edge = if cant.is_none() { " " } else { "" };
        let synced = Span::styled(format!("{before}{in_sync}{edge}"), fg(p.muted));
        let edge = cant.is_some().then(|| Span::raw(" "));
        [Some(synced), cant.clone(), edge].into_iter().flatten()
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
                let mut form = vec![
                    ahead(up, short),
                    Span::styled(if short { " " } else { " · " }, fg(p.muted)),
                    behind(up, short),
                ];
                form.extend(counts(""));
                form
            })
            .collect(),
        None => vec![counts("not shared yet").collect()],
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
        // Files, not lines: a folder of new ones is one line.
        let count = app.rows(panel).len();
        let marked = match app.marked[panel.index()].len() {
            0 => String::new(),
            n => format!(" · {n} chosen"),
        };
        let title = format!(
            " {} {} ({count}){marked} ",
            panel.index() + 1,
            panel.title()
        );
        let inner = layout::inner(rect);
        let (scroll, visible) = layout::scrolling(app, panel, inner.height);
        let len = scroll.len();
        let offset = app.offset[panel.index()].saturating_sub(scroll.start);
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
        let lines = app.lines(panel);
        let mut rows: Vec<(Slot, Option<Placed>)> = layout::slots(app, panel, inner.height)
            .into_iter()
            .map(|slot| match slot {
                Slot::Line(index) => {
                    let text = line_text(app, panel, &lines[index]);
                    (slot, Some(Placed::new(text, inner.width)))
                }
                _ => (slot, None),
            })
            .collect();
        tell_apart(&mut rows);
        for (k, (slot, row)) in rows.into_iter().enumerate() {
            let at = Rect {
                y: inner.y + k as u16,
                height: 1,
                ..inner
            };
            match (slot, row) {
                (Slot::Line(index), Some(row)) => {
                    draw_row(p, buf, at, &row, index == selected, focused);
                }
                (Slot::Rule(rule), _) => {
                    let label = match rule {
                        Rule::CantCompare => " ─ can't compare ",
                        Rule::Files => " ",
                        Rule::NotTracked => " ─ not tracked here ",
                    };
                    let room = (at.width as usize).saturating_sub(label.chars().count() + 1);
                    let rule = format!("{label}{}", "─".repeat(room));
                    buf.set_stringn(at.x, at.y, rule, at.width as usize, fg(p.muted));
                }
                (Slot::Nothing, _) => {
                    let empty = match panel {
                        Panel::Capture => "Nothing to capture.",
                        Panel::Apply => "Nothing to apply.",
                        Panel::Conflicts => "No conflicts.",
                        Panel::Tracked => "Nothing tracked yet. Press + to start.",
                    };
                    let room = at.width.saturating_sub(1) as usize;
                    buf.set_stringn(at.x + 1, at.y, empty, room, fg(p.muted));
                }
                _ => {}
            }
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
    pub note_color: Color,
}

#[cfg(test)]
impl RowText {
    /// The line's name as it's drawn, with its fold arrow.
    pub(crate) fn name(&self) -> String {
        format!("{}{}", self.prefix, self.label)
    }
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
            // Tight: only this machine's changes say it without a machine.
            (note, format!("{}changed", mode(mode_only)), p.capture)
        }
        State::DeletedHere => ("deleted here".into(), "deleted".into(), p.gone),
        State::Untracked => match &row.file.also_in {
            Some(profile) => (
                format!("new here; {profile} has it too"),
                "new".into(),
                p.fresh,
            ),
            None => ("new".into(), "new".into(), p.fresh),
        },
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
            "differs · can't tell which is newer".into(),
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

/// A panel's line: a file, or a folder of new ones, with how many of them are chosen.
pub(crate) fn line_text(app: &App, panel: Panel, line: &PanelRow) -> RowText {
    let p = &app.palette;
    let marked = &app.marked[panel.index()];
    match line {
        PanelRow::File { row, inside } => {
            let mut text = row_text(p, row);
            if marked.contains(&row.file.path) {
                text.lead = "● ";
            }
            if let Some(folder) = inside {
                text.prefix = "    ";
                text.label = below(folder, &row.file.path);
            }
            text
        }
        PanelRow::Folder { path, rows, open } if panel == Panel::Tracked => {
            let all = rows.len();
            let synced = rows
                .iter()
                .filter(|row| matches!(row.file.state, State::Clean { .. }))
                .count();
            let (note, note_color) = if synced == all {
                (format!("{all} in sync"), p.muted)
            } else {
                (format!("{synced} of {all} in sync"), Color::Reset)
            };
            RowText {
                lead: "  ",
                lead_color: p.mark,
                prefix: if *open { "▾ " } else { "▸ " },
                label: format!("{path}/"),
                short: format!("{synced} of {all}"),
                note,
                note_color,
            }
        }
        PanelRow::CantCompare(cant) => {
            let (note, short) = match &cant.why {
                WhyNot::Unreadable { .. } if cant.folder => ("can't open", "can't open"),
                WhyNot::Unreadable { .. } => ("can't read", "can't read"),
                WhyNot::Uncommitted => ("uncommitted in the repo", "uncommitted"),
                WhyNot::LinkedFolder => ("link here", "link here"),
                WhyNot::NameNotUtf8 => ("name not UTF-8", "not UTF-8"),
            };
            RowText {
                lead: "  ",
                lead_color: p.mark,
                prefix: "",
                label: format!("{}{}", cant.path, if cant.folder { "/" } else { "" }),
                note: note.into(),
                short: short.into(),
                note_color: p.conflict,
            }
        }
        PanelRow::Recipe { path, name } => RowText {
            lead: "  ",
            lead_color: p.mark,
            prefix: "",
            label: format!("{path}/"),
            note: format!("{name} recipe"),
            short: format!("{name} recipe"),
            note_color: p.recipe,
        },
        PanelRow::Elsewhere(elsewhere) => RowText {
            lead: "  ",
            lead_color: p.mark,
            prefix: "",
            label: format!(
                "{} in {}",
                crate::plans::count(elsewhere.files.len(), "file"),
                elsewhere.profile
            ),
            note: "not used here".into(),
            short: "not used".into(),
            note_color: p.muted,
        },
        PanelRow::Folder { path, rows, open } => {
            let all = rows.len();
            let chosen = rows
                .iter()
                .filter(|row| marked.contains(&row.file.path))
                .count();
            let (note, note_color) = match chosen {
                0 => (format!("{all} new"), p.fresh),
                n if n == all => (format!("{all} chosen"), p.mark),
                n => (format!("{n} of {all} chosen"), p.mark),
            };
            RowText {
                lead: if chosen == all { "● " } else { "  " },
                lead_color: p.mark,
                prefix: if *open { "▾ " } else { "▸ " },
                label: format!("{path}/"),
                short: note.clone(),
                note,
                note_color,
            }
        }
    }
}

/// `path` as it reads under `folder`: from there down.
pub(crate) fn below(folder: &HomePath, path: &HomePath) -> String {
    let rest = path.relative().strip_prefix(folder.relative());
    rest.map_or(path.relative(), |rest| rest.trim_start_matches('/'))
        .to_string()
}

/// A line as it fits its row: the path, cut if it must be, and the note after it.
struct Placed {
    row: RowText,
    label: String,
    /// Cells for the path.
    room: usize,
    /// Where the note starts, from the row's left edge, and the note; `None` without room.
    note: Option<(u16, String)>,
}

impl Placed {
    /// The note sits one cell in from the right edge; the path gets the rest. When the whole
    /// path doesn't fit, the note drops its detail first, then the path is cut down to 12 cells,
    /// then the note goes and the path takes the line.
    fn new(row: RowText, width: u16) -> Placed {
        // Two cells for the row's mark, then its fold arrow or indent.
        let x = 2 + row.prefix.chars().count() as u16;
        let label_len = row.label.chars().count();
        let place = |note: &str| {
            let note_x = width.saturating_sub(1 + note.chars().count() as u16);
            (note_x, note_x.saturating_sub(1 + x) as usize)
        };
        let (long_x, long_room) = place(&row.note);
        let (short_x, short_room) = place(&row.short);
        let (room, note) = if long_room >= label_len {
            (long_room, Some((long_x, row.note.clone())))
        } else if short_room >= label_len.min(12) {
            (short_room, Some((short_x, row.short.clone())))
        } else {
            (width.saturating_sub(1 + x) as usize, None)
        };
        Placed {
            label: fit_path(&row.label, room),
            room,
            note,
            row,
        }
    }
}

/// Paths that read the same once cut at a folder show their last cells instead, as far back as
/// there's room, so the folder that tells them apart shows in part.
fn tell_apart(rows: &mut [(Slot, Option<Placed>)]) {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for placed in rows.iter().filter_map(|(_, placed)| placed.as_ref()) {
        *seen.entry(placed.label.clone()).or_default() += 1;
    }
    for placed in rows.iter_mut().filter_map(|(_, placed)| placed.as_mut()) {
        let length = placed.row.label.chars().count();
        if seen[&placed.label] > 1 && length > placed.room && placed.room > 1 {
            let tail = placed.row.label.chars().skip(length + 1 - placed.room);
            placed.label = std::iter::once('…').chain(tail).collect();
        }
    }
}

fn draw_row(
    p: &Palette,
    buf: &mut Buffer,
    at: Rect,
    placed: &Placed,
    selected: bool,
    focused: bool,
) {
    let row = &placed.row;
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
    // Two cells: the row's mark (●), then a space. The selected row shows in reverse video, which
    // needs no color.
    buf.set_stringn(at.x, at.y, row.lead, 2, over(bold().fg(row.lead_color)));
    buf.set_string(at.x + 2, at.y, row.prefix, label_style);
    let x = at.x + 2 + row.prefix.chars().count() as u16;
    buf.set_string(x, at.y, &placed.label, label_style);
    if let Some((note_x, note)) = &placed.note {
        buf.set_string(at.x + note_x, at.y, note, over(fg(row.note_color)));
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
        "Tracked",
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
