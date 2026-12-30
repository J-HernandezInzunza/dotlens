//! What the right pane says about the selected row: its diff, both sides of a conflict, why a
//! file is held back, or for a folder, what's in it. Prose wraps to the pane; diffs never do.

use dotlens_core::view::{CantCompare, WhyNot};
use dotlens_core::{
    BaseKind, FileDiff, LeftOutEntry, LeftOutReason, LineKind, Preview, Row, Side, State,
    UncommittedMode, mixed_files,
};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use crate::app::{App, Panel, PanelRow, came_along};
use crate::dialog::not_shown;
use crate::theme::Palette;
use crate::ui::{below, bold, fg, row_text};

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

/// Wraps a line at spaces to `width` cells, keeping its style and each word's. A line that starts with
/// spaces (a list item) keeps that indent on every line it wraps to.
pub(crate) fn wrap(line: Line<'static>, width: usize) -> Vec<Line<'static>> {
    if line.width() <= width || width == 0 {
        return vec![line];
    }
    let style = line.style;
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
    for (word, word_style) in words {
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
        current.push(Span::styled(word, word_style));
        used += len;
    }
    if !current.is_empty() {
        out.push(Line::from(current));
    }
    // Spaces a line broke after are trailing; drop them.
    for line in &mut out {
        line.style = style;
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
            Panel::Tracked => "Nothing tracked yet. Press + to start.",
        };
        (
            " Diff ".to_string(),
            vec![prose(Line::styled(empty, fg(p.muted)))],
        )
    };
    match app.lines(app.focus).get(selected) {
        Some(PanelRow::File { row, .. }) if app.focus == Panel::Tracked => tracked_pane(app, row),
        Some(PanelRow::File { row, .. }) => file_pane(app, row),
        Some(PanelRow::Folder { path, rows, .. }) if app.focus == Panel::Tracked => {
            let lines = rows.iter().map(|row| {
                let text = row_text(p, row);
                cut(Line::from(vec![
                    Span::raw(format!("{} · ", below(path, &row.file.path))),
                    Span::styled(text.note, fg(text.note_color)),
                ]))
            });
            (format!(" {path}/ · {} files ", rows.len()), lines.collect())
        }
        Some(PanelRow::CantCompare(cant)) => cant_compare_pane(app, cant),
        Some(PanelRow::Recipe { path, name }) => (
            format!(" {path}/ · {name} recipe "),
            note(
                p,
                "dotlens has a recipe for this folder.".into(),
                p.recipe,
                "Nothing in it is tracked. Press enter to see what it takes.",
            )
            .to_vec(),
        ),
        Some(PanelRow::Elsewhere(elsewhere)) => {
            let profile = &elsewhere.profile;
            let mut lines = note(
                p,
                format!("This machine doesn't use the {profile} profile."),
                Color::Reset,
                "The data repo keeps its files for machines that do.",
            )
            .to_vec();
            lines.extend(elsewhere.files.iter().map(|path| cut(path.to_string())));
            (format!(" {profile} · not used here "), lines)
        }
        Some(PanelRow::Folder { path, rows, .. }) => {
            let count = rows.len();
            let mut lines = note(
                p,
                format!("{count} new files, in a folder you track."),
                p.fresh,
                "c captures them, i ignores the folder. Choosing all skips them.",
            )
            .to_vec();
            lines.extend(
                rows.iter()
                    .map(|row| cut(format!("  {}", below(path, &row.file.path)))),
            );

            (format!(" {path}/ · {count} new "), lines)
        }
        None => nothing(),
    }
}

/// Why a path can't be compared, then what to do about it.
fn cant_compare_pane(app: &App, cant: &CantCompare) -> (String, Vec<PaneLine>) {
    let p = &app.palette;
    let line = crate::ui::line_text(app, Panel::Tracked, &PanelRow::CantCompare(cant));
    let folder = if cant.folder { "/" } else { "" };
    let title = format!(" {}{folder} · {} ", cant.path, line.note);
    let (fact, then) = match &cant.why {
        WhyNot::Unreadable { reason, in_repo } => {
            let what = match (cant.folder, in_repo) {
                (true, false) => "open this folder",
                (true, true) => "open the data repo's copy of this folder",
                (false, false) => "read this file",
                (false, true) => "read the data repo's copy",
            };
            let then = if cant.folder {
                "Its files aren't compared until it can be opened."
            } else {
                "dotlens skips it until it can."
            };
            (format!("Can't {what}: {reason}."), then.to_string())
        }
        WhyNot::Uncommitted => (
            "The data repo has changes to this file that aren't committed.".into(),
            format!(
                "Commit or discard them with git, in {}.",
                app.data.settings.repo
            ),
        ),
        WhyNot::LinkedFolder => {
            let path = match cant.path.contains(char::is_whitespace) {
                true => format!("'{}'", cant.path),
                false => cant.path.clone(),
            };
            (
                "This folder is a link here, and a folder in the data repo.".into(),
                format!(
                    "Put a folder back, or run dotlens ignore {path} to stop syncing it on every machine."
                ),
            )
        }
        WhyNot::NameNotUtf8 => (
            "This name isn't UTF-8, so it can't be tracked.".into(),
            "Rename it to track it.".into(),
        ),
    };
    (title, note(p, fact, p.conflict, &then).to_vec())
}

/// A note above a file's contents: the fact in bold in the state's color, then what capture or
/// apply does about it, muted, so neither reads as a line of the file.
fn note(p: &Palette, fact: String, color: Color, then: &str) -> [PaneLine; 3] {
    [
        prose(Line::styled(fact, bold().fg(color))),
        prose(Line::styled(then.to_string(), fg(p.muted))),
        blank(),
    ]
}

/// A tracked file: whether it's in sync, when it was last captured and from where, and what it
/// holds.
fn tracked_pane(app: &App, row: &Row) -> (String, Vec<PaneLine>) {
    let p = &app.palette;
    let text = row_text(p, row);
    let title = format!(" {} · {} ", row.file.path, text.note);
    let panel = match row.file.state {
        State::Clean { .. } => None,
        State::ChangedHere { .. } | State::DeletedHere | State::Untracked => Some("Capture"),
        State::ChangedThere { .. } | State::DeletedThere | State::MissingHere => Some("Apply"),
        State::Conflict { .. } => Some("Conflicts"),
    };
    let fact = match panel {
        None => Line::styled("In sync.", bold().fg(p.fresh)),
        Some(panel) => Line::styled(
            format!("Waiting in {panel}, with its diff."),
            bold().fg(text.note_color),
        ),
    };
    let mut lines = vec![prose(fact)];
    let Some(Some(read)) = app.read.get(&row.file.path) else {
        return (title, lines);
    };
    let captured = match &read.captured {
        Ok(Some((when, Some(machine)))) => format!("Last captured {when}, from {machine}."),
        Ok(Some((when, None))) => format!("Last changed in the data repo {when}, not by dotlens."),
        Ok(None) => "Not captured yet.".to_string(),
        Err(err) => format!("Couldn't read its history: {err}"),
    };
    lines.push(prose(Line::styled(captured, fg(p.muted))));
    // Not here, so there's nothing to show.
    if row.file.live.is_none() {
        return (title, lines);
    }
    lines.push(blank());
    match &read.preview {
        Ok(Preview::Text {
            lines: text,
            masked,
        }) => {
            if *masked > 0 {
                lines.push(prose(Line::styled(
                    "Secret-looking values show as ****.",
                    fg(p.muted),
                )));
            }
            lines.extend(text.iter().map(|line| cut(line.clone())));
        }
        other => lines.push(prose(Line::styled(not_shown(other), fg(p.muted)))),
    }
    (title, lines)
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
        State::Untracked if came_along(row) => lines.extend(note(
            p,
            "New, in a folder you track.".into(),
            p.fresh,
            "c captures it, i ignores it. Choosing all skips it.",
        )),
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
        lines.extend(held_back(p, held, &app.data.settings.repo));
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
    if let Some(held) = app.data.held.get(&row.file.path) {
        lines.push(blank());
        lines.extend(held_back(p, held, &app.data.settings.repo));
    }
    lines
}

/// Why capture leaves the file out, and the ways forward.
fn held_back(p: &Palette, held: &LeftOutEntry, repo: &str) -> Vec<PaneLine> {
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
        LeftOutReason::RepoLink { repo } => {
            lines.push(prose(Line::styled(
                format!("A link into {repo}, another git repo."),
                bold().fg(p.gone),
            )));
            lines.push(muted(
                "Capture leaves it out: on another machine it would lead nowhere.".into(),
            ));
            lines.push(blank());
            lines.push(muted(format!(
                "dotlens track {} replaces the link with a real copy, and captures it.",
                held.file.path
            )));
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
        LeftOutReason::Mode { why } => {
            let (fact, then) = match why {
                UncommittedMode::Edited => (
                    "Its permission in dotlens.toml isn't committed.",
                    "Capture and apply leave it out. Commit it or discard it with git",
                ),
                UncommittedMode::Unreadable => (
                    "The last commit in the data repo has no dotlens.toml that can be read.",
                    "So its permission can't be checked, and capture and apply leave it out. Commit one that works",
                ),
            };
            lines.push(prose(Line::styled(fact, bold().fg(p.gone))));
            lines.push(muted(format!("{then}, in {repo}.")));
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
