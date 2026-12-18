//! What the right pane says about the selected row: its diff, both sides of a conflict, why a
//! file is held back, or for a folder, what's in it. Prose wraps to the pane; diffs never do.

use dotlens_core::view::{Choice, ChoiceSummary, Mark};
use dotlens_core::{
    BaseKind, FileDiff, HomePath, LeftOutEntry, LeftOutReason, LineKind, Row, Side, State,
    mixed_files,
};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use crate::app::{App, Panel, UndecidedRow};
use crate::theme::Palette;
use crate::ui::{bold, fg, row_text};

/// One line of the pane or a dialog: prose wraps, a diff line is cut at the edge.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PaneLine {
    line: Line<'static>,
    wraps: bool,
}

pub(crate) fn prose(line: impl Into<Line<'static>>) -> PaneLine {
    PaneLine {
        line: line.into(),
        wraps: true,
    }
}

pub(crate) fn blank() -> PaneLine {
    prose("")
}

/// A line that's never wrapped: a diff's, or a file list's.
pub(crate) fn cut(line: impl Into<Line<'static>>) -> PaneLine {
    PaneLine {
        line: line.into(),
        wraps: false,
    }
}

/// The pane's title and its lines at `width` cells, prose wrapped.
pub(crate) fn lines(app: &App, width: u16) -> (String, Vec<Line<'static>>) {
    let (title, lines) = content(app);
    (title, flow(lines, width))
}

/// Lines at `width` cells: prose wrapped, the rest as they are.
pub(crate) fn flow(lines: impl IntoIterator<Item = PaneLine>, width: u16) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .flat_map(|line| {
            if line.wraps {
                wrap(line.line, width as usize)
            } else {
                vec![line.line]
            }
        })
        .collect()
}

/// Wraps a line at spaces to `width` cells, keeping each word's style. A line that starts with
/// spaces (a list item) keeps that indent on every line it wraps to.
pub(crate) fn wrap(line: Line<'static>, width: usize) -> Vec<Line<'static>> {
    if line.width() <= width || width == 0 {
        return vec![line];
    }
    let plain: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    let indent = plain.len() - plain.trim_start_matches(' ').len();
    // A word longer than a line (a long path) breaks at the edge instead of being cut.
    let longest = width.saturating_sub(indent).max(1);
    let mut words: Vec<(String, Style)> = Vec::new();
    for span in &line.spans {
        for word in span.content.split_inclusive(' ') {
            if word.trim_end().chars().count() <= longest {
                words.push((word.to_string(), span.style));
            } else {
                let chars: Vec<char> = word.chars().collect();
                for piece in chars.chunks(longest) {
                    words.push((piece.iter().collect(), span.style));
                }
            }
        }
    }
    let mut out = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut used = 0;
    for (word, style) in words {
        let len = word.chars().count();
        let fits = used + word.trim_end().chars().count() <= width;
        if !fits && used > indent {
            out.push(Line::from(std::mem::take(&mut current)));
            current.push(Span::raw(" ".repeat(indent)));
            used = indent;
            if word.trim().is_empty() {
                continue;
            }
        }
        current.push(Span::styled(word, style));
        used += len;
    }
    if !current.is_empty() {
        out.push(Line::from(current));
    }
    // Spaces a line broke after are trailing; drop them.
    for line in &mut out {
        if let Some(last) = line.spans.last_mut() {
            last.content = last.content.trim_end().to_string().into();
        }
    }
    out
}

fn content(app: &App) -> (String, Vec<PaneLine>) {
    let p = &app.palette;
    let selected = app.selected[app.focus.index()];
    let nothing = || {
        let empty = match app.focus {
            Panel::Capture => "Nothing to capture.",
            Panel::Apply => "Nothing to apply.",
            Panel::Conflicts => "No conflicts.",
            Panel::Undecided => "Nothing new to track.",
        };
        (
            " Diff ".to_string(),
            vec![prose(Line::styled(empty, fg(p.muted)))],
        )
    };
    match app.focus {
        Panel::Undecided => match app.undecided_rows().get(selected) {
            Some(UndecidedRow::File { row, .. }) => {
                let (title, lines) = file_pane(app, row);
                (title, chosen(app, &row.file.path, true, lines))
            }
            Some(UndecidedRow::Folder { group, .. }) => {
                let group = &app.data.overview.undecided[*group];
                let folder = group.folder.as_ref().expect("a folder group");
                let folder_name = folder.to_string();
                let (tracked, name) = folder_name.rsplit_once('/').unwrap_or(("~", &folder_name));
                let mut lines = vec![prose(Line::styled(
                    format!(
                        "New files in {name}/, inside the tracked folder {tracked}/, waiting for a track or ignore decision:"
                    ),
                    fg(p.muted),
                ))];
                lines.extend(
                    group.files.iter().map(|row| {
                        prose(Line::styled(format!("  {}", row.file.path), fg(p.fresh)))
                    }),
                );
                let paths: Vec<&HomePath> = group.files.iter().map(|row| &row.file.path).collect();
                let lines = folder_chosen(app, &paths, lines);
                (format!(" {folder}/ · {} new ", group.files.len()), lines)
            }
            Some(UndecidedRow::Suggested { index, .. }) => {
                let suggested = &app.data.suggested[*index];
                let summary = ChoiceSummary::of(&suggested.files, &app.choices);
                let intro = if summary.mark() == Mark::None {
                    "suggests this folder: it holds plain config. Nothing in it is tracked until you choose."
                } else {
                    "suggests this folder: it holds plain config."
                };
                let mut lines = vec![
                    prose(Line::styled(
                        format!(
                            "The {} recipe (dotlens's built-in setup for that app's folder) {intro}",
                            suggested.recipe
                        ),
                        fg(p.muted),
                    )),
                    blank(),
                    prose(Line::styled("Its files here:", fg(p.muted))),
                ];
                lines.extend(suggested.files.iter().map(|path| {
                    let path = path.to_string();
                    prose(format!("  {}", path.rsplit('/').next().unwrap_or(&path)))
                }));
                let paths: Vec<&HomePath> = suggested.files.iter().collect();
                let lines = folder_chosen(app, &paths, lines);
                (
                    format!(
                        " {}/ · suggested by the {} recipe ",
                        suggested.folder, suggested.recipe
                    ),
                    lines,
                )
            }
            Some(UndecidedRow::SuggestedFile { path }) => {
                // Once chosen, the choice says what happens; "not tracked" would contradict it.
                let rest = if app.choices.contains_key(*path) {
                    Vec::new()
                } else {
                    vec![prose(Line::styled(
                        "Not tracked. Tracking its folder, or just this file, captures it.",
                        fg(p.muted),
                    ))]
                };
                (
                    format!(" {path} · suggested "),
                    chosen(app, path, false, rest),
                )
            }
            None => nothing(),
        },
        panel => match app.rows(panel).get(selected) {
            Some(row) => file_pane(app, row),
            None => nothing(),
        },
    }
}

/// A file chosen in Undecided: the choice, and what saving does, above the rest of the pane.
/// `new` is a new file in a tracked folder (always captured when tracked); otherwise a suggested
/// folder's file, captured with `capture_on_track`.
fn chosen(app: &App, path: &HomePath, new: bool, rest: Vec<PaneLine>) -> Vec<PaneLine> {
    let p = &app.palette;
    let (fact, then) = match app.choices.get(path) {
        Some(Choice::Track) if new || app.data.settings.capture_on_track => (
            "Chosen: track.",
            "s saves it with your other choices: tracked, and captured in the same commit.",
        ),
        Some(Choice::Track) => (
            "Chosen: track.",
            "s saves it with your other choices: tracked; it then waits in Capture.",
        ),
        Some(Choice::Ignore) => (
            "Chosen: ignore.",
            "s saves it with your other choices: left out on every machine from now on.",
        ),
        None => return rest,
    };
    let mut lines = note(p, fact.into(), p.mark, then).to_vec();
    lines.extend(rest);
    lines
}

/// A folder in Undecided with choices inside: what's chosen, above the rest of the pane.
fn folder_chosen(app: &App, files: &[&HomePath], rest: Vec<PaneLine>) -> Vec<PaneLine> {
    let p = &app.palette;
    let summary = ChoiceSummary::of(files.iter().copied(), &app.choices);
    let all = |what: &str| match files.len() {
        1 => format!("Chosen: {what} its file."),
        n => format!("Chosen: {what} all {n} files."),
    };
    let fact = match summary.mark() {
        Mark::None => return rest,
        Mark::Track => all("track"),
        Mark::Ignore => all("ignore"),
        Mark::Mixed => {
            let parts: Vec<String> = [
                (summary.track, "track"),
                (summary.ignore, "ignore"),
                (summary.open, "not chosen"),
            ]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, what)| format!("{n} {what}"))
            .collect();
            format!("Chosen inside: {}.", parts.join(" · "))
        }
    };
    let mut lines = note(p, fact, p.mark, "s saves the choices, all in one commit.").to_vec();
    lines.extend(rest);
    lines
}

/// A note above a file's contents: the fact in bold in the state's color, then what capture or
/// restore does about it, muted, so neither reads as a line of the file.
fn note(p: &Palette, fact: String, color: Color, then: &str) -> [PaneLine; 3] {
    [
        prose(Line::styled(fact, bold().fg(color))),
        prose(Line::styled(then.to_string(), fg(p.muted))),
        blank(),
    ]
}

/// A file row: prose for what the change means where it isn't plain, then its diff.
fn file_pane(app: &App, row: &Row) -> (String, Vec<PaneLine>) {
    let p = &app.palette;
    let title = format!(" {} · {} ", row.file.path, row_text(p, row).note);
    let machine = app.data.overview.header.machine.to_string();
    let there = row.file.changed_by.clone();
    if let State::Conflict { .. } = row.file.state {
        return (title, conflict_pane(app, row, &machine));
    }
    let mut lines = Vec::new();
    let on = |machine: &Option<String>| {
        machine
            .as_deref()
            .map_or("in the data repo".to_string(), |m| format!("on {m}"))
    };
    match row.file.state {
        State::DeletedHere => lines.extend(note(
            p,
            "Deleted here.".into(),
            p.gone,
            "Capture removes it from the data repo; other machines delete it on their next apply.",
        )),
        State::DeletedThere => lines.extend(note(
            p,
            format!("Deleted {}.", on(&there)),
            p.gone,
            "Apply deletes it here, after a backup.",
        )),
        State::MissingHere => lines.extend(note(
            p,
            there
                .as_deref()
                .map_or("In the data repo, not on this machine yet.".into(), |m| {
                    format!("New on {m}.")
                }),
            p.restore,
            "Apply writes it here; there's nothing here to back up.",
        )),
        _ => {}
    }
    lines.extend(diff_of(app, &row.file.path));
    if let Some(held) = app.data.held.get(&row.file.path) {
        lines.push(blank());
        lines.extend(held_back(p, held));
    }
    (title, lines)
}

fn diff_of(app: &App, path: &dotlens_core::HomePath) -> Vec<PaneLine> {
    let p = &app.palette;
    match app.data.diffs.get(path) {
        Some(Ok(diff)) => diff_lines(p, diff, ""),
        Some(Err(err)) => vec![prose(Line::styled(
            format!("Couldn't read it: {err}"),
            fg(p.error),
        ))],
        None => Vec::new(),
    }
}

/// Both sides since the last sync, each under the machine it's from.
fn conflict_pane(app: &App, row: &Row, machine: &str) -> Vec<PaneLine> {
    let p = &app.palette;
    let other = row.file.changed_by.as_deref();
    let diff = match app.data.conflicts.get(&row.file.path) {
        Some(Ok(diff)) => diff,
        Some(Err(err)) => {
            return vec![prose(Line::styled(
                format!("Couldn't read it: {err}"),
                fg(p.error),
            ))];
        }
        None => return Vec::new(),
    };
    let mut lines = Vec::new();
    let whole = match &diff.base {
        BaseKind::Recorded => None,
        BaseKind::FirstSync => Some(format!(
            "{machine} hasn't synced this file before, so there's no version both last agreed on: each side shows whole."
        )),
        BaseKind::Lost { .. } => Some(
            "The last sync's commit is gone from git (the history was rewritten), so each side shows whole."
                .to_string(),
        ),
    };
    if let Some(whole) = whole {
        lines.extend([prose(Line::styled(whole, fg(p.muted))), blank()]);
    }
    let since = if diff.base == BaseKind::Recorded {
        ", since the last sync"
    } else {
        ""
    };
    lines.push(prose(Line::styled(
        format!("This machine ({machine}){since}"),
        bold().fg(p.capture),
    )));
    lines.extend(diff_lines(p, &diff.here, ""));
    lines.push(blank());
    lines.push(prose(Line::styled(
        match other {
            Some(other) => format!("{other}'s version, in the data repo"),
            None => "The data repo's version".to_string(),
        },
        bold().fg(p.restore),
    )));
    lines.extend(diff_lines(p, &diff.there, ""));
    lines
}

/// Why capture leaves the file out, and the ways forward.
fn held_back(p: &Palette, held: &LeftOutEntry) -> Vec<PaneLine> {
    let mut lines = Vec::new();
    let muted = |text: String| prose(Line::styled(text, fg(p.muted)));
    match &held.reason {
        LeftOutReason::Secrets { findings } => {
            for finding in findings {
                lines.push(prose(Line::styled(
                    format!(
                        "Line {} looks like a secret ({}).",
                        finding.line, finding.rule
                    ),
                    bold().fg(p.gone),
                )));
            }
            lines.push(muted("Capture leaves this file out.".into()));
            lines.push(blank());
            lines.push(prose(Line::styled("Ways forward:", bold().fg(p.muted))));
            let relative = held.file.path.relative();
            let advice = mixed_files()
                .iter()
                .find(|mixed| mixed.path == relative)
                .map_or("move the secret out of the file".to_string(), |mixed| {
                    format!("move the secret out: {}", mixed.safe_setup)
                });
            lines.push(muted(format!("  {advice}")));
            lines.push(muted(
                "  or, if it isn't a secret, allow it: capture shows the [[secrets.allow]] lines to add"
                    .into(),
            ));
            lines.push(muted("  or stop tracking the file".into()));
        }
        LeftOutReason::TooLarge { bytes, limit } => {
            lines.push(prose(Line::styled(
                format!(
                    "It's {} KiB, over the {} KiB limit.",
                    bytes.div_ceil(1024),
                    limit / 1024
                ),
                bold().fg(p.gone),
            )));
            lines.push(muted("Capture leaves it out.".into()));
        }
    }
    lines
}

pub(crate) fn diff_lines(p: &Palette, diff: &FileDiff, indent: &str) -> Vec<PaneLine> {
    let mut lines = Vec::new();
    match (&diff.old, &diff.new) {
        (Side::Text { mode: old }, Side::Text { mode: new }) if old != new => {
            lines.push(prose(Line::styled(
                format!("mode {} → {}", String::from(*old), String::from(*new)),
                fg(p.muted),
            )));
        }
        (Side::Text { .. } | Side::Absent, Side::Text { .. } | Side::Absent) => {}
        (old, new) => {
            lines.push(prose(Line::styled(
                format!("before: {}", side(old)),
                fg(p.muted),
            )));
            lines.push(prose(Line::styled(
                format!("after:  {}", side(new)),
                fg(p.muted),
            )));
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
        lines.push(cut(Line::styled(
            format!(
                "{indent}@@ -{} +{} @@",
                range(hunk.old_start, hunk.old_len),
                range(hunk.new_start, hunk.new_len)
            ),
            fg(p.hunk),
        )));
        for line in &hunk.lines {
            let (mark, style) = match line.kind {
                LineKind::Context => (' ', Style::new()),
                LineKind::Removed => ('-', fg(p.removed)),
                LineKind::Added => ('+', fg(p.added)),
            };
            lines.push(cut(Line::styled(
                format!("{indent}{mark}{}", line.text),
                style,
            )));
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

#[cfg(test)]
mod tests;
