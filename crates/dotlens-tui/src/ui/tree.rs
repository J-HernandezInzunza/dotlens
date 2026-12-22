//! Draws the home tree: each row's name with what dotlens does with it at the right edge, and
//! beside the rows, details on the selected one.

use dotlens_core::{HomePath, Node, NodeKind, NodeStatus, Preview, SEARCH_CAP};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

use super::{bold, fg, framed};
use dotlens_core::view::Choice;

use crate::app::{App, choice_word, tree_options};
use crate::dialog::not_shown;
use crate::layout::TreeAreas;
use crate::pane::wrap;
use crate::tree::TreeRow;
use crate::tree::{Filter, TreeChoice};

pub(crate) fn draw(app: &App, buf: &mut Buffer, areas: TreeAreas) {
    let p = &app.palette;
    let Some(tree) = &app.tree else {
        return;
    };
    let title = match &tree.zoom {
        Some(zoom) => format!(" Track more · {zoom}/ "),
        None => " Track more · home's config ".into(),
    };
    let mut block = framed(p, true, title, areas.frame.width);
    let corner = match tree.filter.as_ref().filter(|f| f.active()) {
        Some(filter) if filter.left_out > 0 && !tree.show_hidden => {
            Some(format!(" {} left out · . shows them ", filter.left_out))
        }
        Some(_) => None,
        None => Some(tree.hidden_count())
            .filter(|hidden| *hidden > 0 && !tree.show_hidden)
            .map(|hidden| format!(" {hidden} hidden · . shows them ")),
    };
    if let Some(corner) = corner {
        block = block.title_bottom(Line::styled(corner, fg(p.focus)).right_aligned());
    }
    // Where the rows shown sit in a list longer than the box.
    let (total, room) = (
        tree.rows().len(),
        tree.rows_area(areas.list).height as usize,
    );
    if total > room && room > 0 {
        block = block.title_bottom(Line::styled(
            format!(
                " {}–{} of {total} ",
                tree.offset + 1,
                (tree.offset + room).min(total)
            ),
            fg(p.focus),
        ));
    }
    block.render(areas.frame, buf);
    let list = tree.rows_area(areas.list);
    if let Some(filter) = &tree.filter {
        draw_filter_line(
            app,
            buf,
            Rect {
                height: 1,
                ..areas.list
            },
            filter,
        );
    }
    let rows = tree.rows();
    if rows.is_empty() {
        let said = match &tree.filter {
            Some(filter) if filter.active() && filter.searching => "Searching…",
            Some(filter) if filter.active() => "No matches.",
            _ if tree.listings.contains_key(&tree.zoom) => "Empty.",
            _ if tree.zoom.is_none() => "Reading home…",
            _ => "Reading…",
        };
        Span::styled(said, fg(p.muted)).render(
            Rect {
                x: list.x + 2,
                height: 1,
                ..list
            },
            buf,
        );
    }
    let typing = tree.typing();
    for (k, row) in rows
        .iter()
        .skip(tree.offset)
        .take(list.height as usize)
        .enumerate()
    {
        let at = Rect {
            y: list.y + k as u16,
            height: 1,
            ..list
        };
        let selected = !typing && tree.offset + k == tree.selected;
        draw_row(app, buf, at, row, selected);
    }
    if let Some(details) = areas.details {
        for y in details.y..details.bottom() {
            buf.set_string(details.x, y, "│", fg(p.border));
        }
        let text = Rect {
            x: details.x + 2,
            width: details.width.saturating_sub(3),
            ..details
        };
        let (title, lines) = self::details(app, text.width);
        // A long path keeps its end, where the file is.
        let room = text.width as usize;
        let count = title.chars().count();
        let title = if count > room && room > 1 {
            std::iter::once('…')
                .chain(title.chars().skip(count + 1 - room))
                .collect()
        } else {
            title
        };
        buf.set_stringn(text.x, text.y, title, room, bold());
        for (k, line) in lines
            .into_iter()
            .take(text.height.saturating_sub(2) as usize)
            .enumerate()
        {
            line.render(
                Rect {
                    y: text.y + 2 + k as u16,
                    height: 1,
                    ..text
                },
                buf,
            );
        }
    }
}

/// The filter's line, on the list's first row: the query (with the cursor while typing), then
/// how many matches there are where. The query comes first: the count is shortened to the room
/// left, and dropped before it covers a letter.
fn draw_filter_line(app: &App, buf: &mut Buffer, at: Rect, filter: &Filter) {
    let p = &app.palette;
    let Some(tree) = &app.tree else {
        return;
    };
    let lead = " / ";
    let cursor = if filter.typing { "▏" } else { "" };
    let width = at.width as usize;
    let room = width.saturating_sub(lead.len() + 1 + cursor.chars().count());
    let (before, after) = around_cursor(filter, room);
    let left = Line::from(vec![
        // A filled badge at the edge: the list below is a search's, not a folder's.
        Span::styled(lead, bold().fg(p.key).add_modifier(Modifier::REVERSED)),
        Span::raw(" "),
        Span::styled(before, bold()),
        Span::styled(cursor, fg(p.key)),
        Span::styled(after, bold()),
    ]);
    // A cell at the edge, and two between the query and the count.
    let left_over = width.saturating_sub(left.width() + 3);
    left.render(at, buf);
    if !filter.active() {
        return;
    }
    let said = count_said(filter, tree.zoom.as_ref())
        .into_iter()
        .find(|said| said.chars().count() <= left_over);
    if let Some(said) = said {
        // The style goes on the words: on the line, it would gray the query too.
        Line::from(Span::styled(format!("{said} "), fg(p.muted)))
            .right_aligned()
            .render(at, buf);
    }
}

/// The query's text before the cursor and after it, cut to `room` cells: the part around the
/// cursor, with `…` where it goes on.
fn around_cursor(filter: &Filter, room: usize) -> (String, String) {
    let (before, after) = filter.around_cursor();
    let query: Vec<char> = before.chars().chain(after.chars()).collect();
    if query.len() <= room {
        return (before.to_string(), after.to_string());
    }
    let text = |part: &[char]| part.iter().collect::<String>();
    let cursor = filter.cursor;
    if cursor < room {
        let end = room - 1;
        return (
            text(&query[..cursor]),
            format!("{}…", text(&query[cursor..end])),
        );
    }
    let after = if cursor < query.len() { "…" } else { "" };
    let start = cursor + 1 + after.chars().count() - room;
    (
        format!("…{}", text(&query[start..cursor])),
        after.to_string(),
    )
}

/// How many matches a filter has, longest wording first. A search that stopped at its cap says
/// "77+" in every one, so no length passes for a whole count.
fn count_said(filter: &Filter, zoom: Option<&HomePath>) -> Vec<String> {
    let place = zoom.map_or("home".to_string(), |zoom| format!("{zoom}/"));
    let count = filter.found.len();
    let plus = if filter.capped { "+" } else { "" };
    let matches = if count == 1 && !filter.capped {
        "match"
    } else {
        "matches"
    };
    let counted = format!("{count}{plus} {matches}");
    let mut said = Vec::new();
    if filter.searching {
        said.push(format!("searching · {counted} so far in {place}"));
        said.push(format!("searching · {count}"));
        said.push(format!("{count}…"));
        return said;
    }
    if filter.capped {
        said.push(format!(
            "{counted} in {place} · stopped after {} paths",
            thousands(SEARCH_CAP)
        ));
    }
    said.push(format!("{counted} in {place}"));
    said.push(counted);
    said.push(format!("{count}{plus}"));
    said
}

/// `50000` as `50,000`.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (k, c) in digits.chars().enumerate() {
        if k > 0 && (digits.len() - k).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A match's path from the folder shown, with `/` for a folder.
fn result_label(node: &Node, zoom: Option<&HomePath>) -> String {
    let path = node.path.relative();
    let below = zoom
        .and_then(|zoom| path.strip_prefix(zoom.relative())?.strip_prefix('/'))
        .unwrap_or(path);
    match node.kind {
        NodeKind::Folder => format!("{below}/"),
        NodeKind::File | NodeKind::Link => below.to_string(),
    }
}

/// For each character of `text`, whether it's part of one of `words`, ignoring case. When
/// lowercasing changes the length (a few non-ASCII letters), nothing is marked rather than the
/// wrong letters.
fn matched(text: &str, words: &[String]) -> Vec<bool> {
    let lower: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let mut marked = vec![false; text.chars().count()];
    if lower.len() != marked.len() {
        return marked;
    }
    for word in words {
        let word: Vec<char> = word.chars().collect();
        if word.is_empty() || word.len() > lower.len() {
            continue;
        }
        for start in 0..=lower.len() - word.len() {
            if lower[start..start + word.len()] == word[..] {
                marked[start..start + word.len()].fill(true);
            }
        }
    }
    marked
}

/// The node's own name: its last path component, with `/` for a folder.
fn name(node: &Node) -> String {
    let path = node.path.to_string();
    let last = path.rsplit('/').next().unwrap_or(&path).to_string();
    match node.kind {
        NodeKind::Folder => format!("{last}/"),
        NodeKind::File | NodeKind::Link => last,
    }
}

/// What happens to the node on save, when anything does: its own choice, or the choice of a
/// folder above it.
fn chosen(app: &App, node: &Node) -> Option<Chosen> {
    let tree = app.tree.as_ref()?;
    if app.is_new(&node.path) {
        return app.choices.get(&node.path).map(|choice| match choice {
            Choice::Track => Chosen::Own(TreeChoice::Track),
            Choice::Ignore => Chosen::Own(TreeChoice::Ignore),
        });
    }
    if let Some(choice) = tree.marks.get(&node.path) {
        return Some(Chosen::Own(*choice));
    }
    if matches!(node.status, NodeStatus::LeftOut { .. }) {
        return None;
    }
    tree.implied(&node.path)
        .map(|(folder, choice)| Chosen::With(folder.clone(), choice))
}

enum Chosen {
    Own(TreeChoice),
    /// Chosen with a folder above it.
    With(HomePath, TreeChoice),
}

/// Choices made inside a folder: the tree's, and new files' from Undecided.
fn chosen_inside(app: &App, node: &Node) -> usize {
    let Some(tree) = &app.tree else {
        return 0;
    };
    tree.chosen_inside(&node.path)
        + app
            .choices
            .keys()
            .filter(|path| node.path.contains(path))
            .count()
}

/// The mark before a row's name and its color: + to track, × to ignore, − to stop tracking, ±
/// a folder with choices inside.
fn glyph(app: &App, node: &Node) -> Option<(&'static str, Color)> {
    let p = &app.palette;
    match chosen(app, node) {
        Some(Chosen::Own(TreeChoice::Track) | Chosen::With(_, TreeChoice::Track)) => {
            Some(("+", p.fresh))
        }
        Some(Chosen::Own(TreeChoice::StopTracking)) => Some(("−", p.gone)),
        Some(Chosen::Own(_) | Chosen::With(..)) => Some(("×", p.gone)),
        None if chosen_inside(app, node) > 0 => Some(("±", p.mark)),
        None => None,
    }
}

/// What dotlens does with the node, as parts: details first, the outcome last.
fn note(app: &App, node: &Node) -> Vec<(String, Color)> {
    let p = &app.palette;
    let detail = |text: &str| (format!("{text} · "), p.muted);
    let then = |text: &str| (text.to_string(), p.mark);
    let under_ignore = app
        .tree
        .as_ref()
        .is_some_and(|tree| matches!(tree.implied(&node.path), Some((_, TreeChoice::Ignore))));
    match chosen(app, node) {
        Some(Chosen::Own(TreeChoice::Track)) if under_ignore => {
            return vec![detail("exception"), then("→ track")];
        }
        Some(Chosen::Own(TreeChoice::Track)) if node.status == NodeStatus::Ignored => {
            return vec![then("→ stop ignoring")];
        }
        Some(Chosen::Own(TreeChoice::Track)) => return vec![then("→ track")],
        Some(Chosen::Own(TreeChoice::Ignore)) => return vec![then("→ ignore")],
        Some(Chosen::Own(TreeChoice::StopTracking)) => {
            return vec![("→ stop tracking".into(), p.gone)];
        }
        Some(Chosen::With(_, TreeChoice::Track)) => {
            return vec![detail("with its folder"), then("→ track")];
        }
        Some(Chosen::With(folder, _)) => {
            let name = folder.to_string();
            let name = name.rsplit('/').next().unwrap_or(&name).to_string();
            return vec![detail(&format!("with {name}/")), then("→ ignore")];
        }
        None => {}
    }
    let mut parts = status_note(app, node);
    let inside = chosen_inside(app, node);
    if inside > 0 {
        parts.insert(0, detail(&format!("{inside} chosen inside")));
    }
    parts
}

/// What dotlens does with the node now, as parts.
fn status_note(app: &App, node: &Node) -> Vec<(String, Color)> {
    let p = &app.palette;
    let detail = |text: &str| (format!("{text} · "), p.muted);
    let tracked = || ("✓ tracked".to_string(), p.fresh);
    let partly = || ("◐ partly tracked".to_string(), p.partly);
    let recipe = |name: &str| {
        [
            (format!("{name} recipe"), p.recipe),
            (" · ".to_string(), p.muted),
        ]
    };
    if app.is_new(&node.path) {
        return vec![("new".into(), p.fresh)];
    }
    match &node.status {
        NodeStatus::Tracked => {
            let mut parts: Vec<_> = node.recipe.iter().flat_map(|name| recipe(name)).collect();
            parts.push(if node.partial { partly() } else { tracked() });
            parts
        }
        NodeStatus::Included => vec![tracked()],
        NodeStatus::OptedIn => vec![detail("opted in"), tracked()],
        NodeStatus::Exception => vec![detail("exception"), tracked()],
        // Its recipe, if it has one, isn't in use: the details say there is one.
        NodeStatus::HoldsTracked => vec![partly()],
        NodeStatus::Suggested => {
            let mut parts = Vec::new();
            if let Some(listing) = app
                .tree
                .as_ref()
                .and_then(|t| t.listings.get(&Some(node.path.clone())))
            {
                parts.push(detail(&files(listing.count)));
            }
            parts.push(("suggested".into(), Color::Reset));
            parts
        }
        NodeStatus::Ignored => vec![detail("your choice"), ("ignored".into(), p.muted)],
        // In an app's own folder, its list's name says nothing new; the details still name it.
        NodeStatus::LeftOut {
            own_folder: true, ..
        } => vec![("left out".into(), p.muted)],
        NodeStatus::LeftOut { reason, .. } => {
            vec![detail(reason), ("left out".into(), p.muted)]
        }
        NodeStatus::NotTracked => {
            let mut parts = Vec::new();
            if let Some(name) = &node.recipe {
                parts.extend(recipe(name));
            } else if let Some(why) = &node.why_hidden {
                parts.push(detail(why));
            } else if node.script {
                parts.push(("script".into(), p.conflict));
                parts.push((" · ".into(), p.muted));
            } else if !scripts_in(app, &node.path).is_empty() {
                parts.push(("has scripts".into(), p.conflict));
                parts.push((" · ".into(), p.muted));
            }
            parts.push(("not tracked".into(), p.muted));
            parts
        }
    }
}

fn files(count: usize) -> String {
    if count == 1 {
        "1 file".into()
    } else {
        format!("{count} files")
    }
}

/// Scripts directly in a folder that's been read.
fn scripts_in<'a>(app: &'a App, folder: &HomePath) -> Vec<&'a Node> {
    app.tree
        .as_ref()
        .and_then(|tree| tree.listings.get(&Some(folder.clone())))
        .map_or(Vec::new(), |listing| {
            listing.nodes.iter().filter(|n| n.script).collect()
        })
}

fn draw_row(app: &App, buf: &mut Buffer, at: Rect, row: &TreeRow, selected: bool) {
    let p = &app.palette;
    let over = |style: Style| {
        if selected {
            style.patch(p.selected())
        } else {
            style
        }
    };
    if selected {
        buf.set_style(at, p.selected());
    }
    let node = row.node;
    let fold = if row.opens() { "▸ " } else { "  " };
    // The row's mark in its own column, as in the panels; the selected row shows in reverse
    // video.
    let lead = format!("  {fold}");
    buf.set_string(at.x, at.y, &lead, over(fg(p.muted)));
    if let Some((glyph, color)) = glyph(app, node) {
        buf.set_string(at.x, at.y, glyph, over(bold().fg(color)));
    }
    let x = at.x + lead.chars().count() as u16;
    let name_style = match node.status {
        _ if node.hidden => fg(p.muted),
        NodeStatus::LeftOut { .. } | NodeStatus::Ignored => fg(p.muted),
        NodeStatus::Tracked
        | NodeStatus::Included
        | NodeStatus::OptedIn
        | NodeStatus::Exception
        | NodeStatus::HoldsTracked => bold(),
        _ => Style::new(),
    };
    // In the filter's results, the path from the folder shown, its matches in the key color.
    let filter = app.tree.as_ref().and_then(|tree| {
        tree.filter
            .as_ref()
            .filter(|f| f.active())
            .map(|f| (tree, f))
    });
    let name = match filter {
        Some((tree, _)) => result_label(node, tree.zoom.as_ref()),
        None => name(node),
    };
    let name_len = name.chars().count();
    // The name comes first: when it doesn't fit, the note drops the detail nearest its outcome,
    // keeping the outcome at the end.
    let mut parts = note(app, node);
    let width =
        |parts: &[(String, Color)]| parts.iter().map(|(s, _)| s.chars().count()).sum::<usize>();
    let room = |parts: &[(String, Color)]| {
        (at.right().saturating_sub(1) as usize).saturating_sub(width(parts) + 1 + x as usize)
    };
    while parts.len() > 1 && room(&parts) < name_len {
        parts.remove(parts.len() - 2);
        // A detail goes with its separator ("script", " · "), never one without the other.
        while parts.len() > 1 && !parts[parts.len() - 2].0.ends_with("· ") {
            parts.remove(parts.len() - 2);
        }
    }
    let note_x = at.right().saturating_sub(1 + width(&parts) as u16);
    let name_room = (note_x.saturating_sub(1 + x) as usize).max(4);
    let shown: String = match (name_len > name_room, filter.is_some()) {
        (false, _) => name,
        // A path keeps its end, where the file is.
        (true, true) => std::iter::once('…')
            .chain(name.chars().skip(name_len + 1 - name_room))
            .collect(),
        (true, false) => name.chars().take(name_room - 1).chain(['…']).collect(),
    };
    buf.set_string(x, at.y, &shown, over(name_style));
    if let Some((_, filter)) = filter {
        let marked = matched(&shown, &filter.words());
        for ((k, c), _) in shown.chars().enumerate().zip(marked).filter(|(_, on)| *on) {
            buf.set_string(x + k as u16, at.y, c.to_string(), over(bold().fg(p.key)));
        }
    }
    if note_x > x + 4 {
        let mut nx = note_x;
        for (text, color) in parts {
            buf.set_string(nx, at.y, &text, over(fg(color)));
            nx += text.chars().count() as u16;
        }
    }
}

/// One child in a folder's details: its name on the left, what dotlens does with it at the right
/// edge, so a reason never runs into the name. Short of room, the reason goes first, then the
/// name is cut.
fn child_line(app: &App, child: &Node, width: usize) -> Line<'static> {
    let p = &app.palette;
    let tracked = matches!(
        child.status,
        NodeStatus::Tracked | NodeStatus::Included | NodeStatus::OptedIn | NodeStatus::Exception
    );
    // The outcome, and the reason before it when there is one.
    let (reason, outcome, color) = match &child.status {
        _ if app.is_new(&child.path) => (None, "new", p.fresh),
        _ if child.script => (None, "script", p.conflict),
        NodeStatus::LeftOut {
            reason,
            own_folder: false,
        } => (Some(reason.as_str()), "left out", p.muted),
        NodeStatus::LeftOut { .. } => (None, "left out", p.muted),
        _ if tracked => (None, "✓ tracked", p.fresh),
        _ => (
            None,
            child.why_hidden.as_deref().unwrap_or_default(),
            p.muted,
        ),
    };
    let style = if child.hidden {
        fg(p.muted)
    } else {
        Style::new()
    };
    let mut shown = format!("  {}", name(child));
    let fits = |outcome: &str| shown.chars().count() + outcome.chars().count() + 2 <= width;
    let outcome = match reason {
        Some(reason) if fits(&format!("{reason} · {outcome}")) => format!("{reason} · {outcome}"),
        _ => outcome.to_string(),
    };
    if outcome.is_empty() {
        return Line::styled(shown, style);
    }
    let outcome_len = outcome.chars().count();
    let room = width.saturating_sub(outcome_len + 2).max(4);
    if shown.chars().count() > room {
        shown = shown.chars().take(room - 1).chain(['…']).collect();
    }
    let gap = width
        .saturating_sub(shown.chars().count() + outcome_len)
        .max(1);
    Line::from(vec![
        Span::styled(shown, style),
        Span::styled(format!("{}{outcome}", " ".repeat(gap)), fg(color)),
    ])
}

/// The details pane for the selected row: its path, what it is, and what's in it once read.
pub(crate) fn details(app: &App, width: u16) -> (String, Vec<Line<'static>>) {
    let p = &app.palette;
    let Some(row) = app.tree.as_ref().and_then(|tree| tree.selected_row()) else {
        return (String::new(), Vec::new());
    };
    let node = row.node;
    let title = match node.kind {
        NodeKind::Folder => format!("{}/", node.path),
        _ => node.path.to_string(),
    };
    let said = |text: String| Line::raw(text);
    let muted = |text: String| Line::styled(text, fg(p.muted));
    let entry = node.entry.as_ref().map(|e| format!("{e}/"));
    let mut lines: Vec<Line<'static>> = Vec::new();
    // What's chosen comes first: a fact, then what saving does with it.
    let capture = if app.data.settings.capture_on_track {
        ", and its files captured in the same commit"
    } else {
        "; its files then wait in Capture"
    };
    let choice = match chosen(app, node) {
        Some(Chosen::Own(TreeChoice::Track)) => Some((
            "Chosen: track.".to_string(),
            format!("On save it's tracked{capture}."),
        )),
        Some(Chosen::Own(TreeChoice::Ignore)) => Some((
            "Chosen: ignore.".to_string(),
            "On save it's left out on every machine; anything of it in the data repo leaves it."
                .to_string(),
        )),
        Some(Chosen::Own(TreeChoice::StopTracking)) => Some((
            "Chosen: stop tracking.".to_string(),
            "On save dotlens stops syncing it: the files stay, here and on other machines; its copies leave the data repo."
                .to_string(),
        )),
        Some(Chosen::With(folder, choice)) => Some((
            format!(
                "Chosen with {folder}/: {}.",
                if choice == TreeChoice::Track { "track" } else { "ignore" }
            ),
            "s saves it with the rest of the choices.".to_string(),
        )),
        None => None,
    };
    let choice_made = choice.is_some();
    if let Some((fact, then)) = choice {
        lines.push(Line::styled(fact, bold().fg(p.mark)));
        lines.push(muted(then));
        lines.push(Line::raw(""));
    }
    // A folder's file list, after the prose; cut at the edge, never wrapped.
    let mut list: Vec<Line<'static>> = Vec::new();
    let mut after: Vec<Line<'static>> = Vec::new();
    if app.is_new(&node.path) {
        let folder = entry.as_deref().unwrap_or("a tracked folder");
        if app.waits_in_capture(&node.path) {
            lines.push(said(format!(
                "New in {folder}: its lists take it, so it waits in Capture."
            )));
        } else {
            lines.push(said(format!(
                "New in {folder}, waiting for a track or ignore decision."
            )));
            lines.push(muted("The Undecided panel lists it too.".into()));
        }
    } else {
        if let Some(why) = &node.why_hidden {
            lines.push(muted(format!(
                "Hidden until you press . : a {why} is rarely config."
            )));
            lines.push(Line::raw(""));
        }
        match &node.status {
            NodeStatus::Tracked if node.partial => {
                let what = match &node.recipe {
                    Some(recipe) => format!("Partly tracked: the {recipe} recipe, without all of its list."),
                    None => "Partly tracked: only what was picked in it.".into(),
                };
                lines.push(said(what));
                lines.push(muted("Its lists are in the data repo's dotlens.toml.".into()));
            }
            NodeStatus::Tracked => match (&node.recipe, node.kind) {
                (Some(recipe), _) => {
                    lines.push(said(format!(
                        "Tracked with the {recipe} recipe: dotlens's built-in setup for this app's folder, saying what to take and what to leave out."
                    )));
                    lines.push(muted(format!("`dotlens rules {recipe}` in a shell lists it.")));
                }
                (None, NodeKind::Folder) => lines.push(said(
                    "Tracked: everything inside that isn't ignored or left out.".into(),
                )),
                _ => lines.push(said("Tracked, as its own entry.".into())),
            },
            NodeStatus::Included => lines.push(said(format!(
                "Tracked as part of {}.",
                entry.as_deref().unwrap_or("its folder")
            ))),
            NodeStatus::OptedIn => lines.push(said(format!(
                "Tracked as part of {}: you opted in to it.",
                entry.as_deref().unwrap_or("its folder")
            ))),
            NodeStatus::Exception => lines.push(said(
                "Tracked as an exception inside a folder you ignore.".into(),
            )),
            NodeStatus::HoldsTracked => {
                lines.push(said(
                    "Partly tracked: some of what's in it is, not the folder itself.".into(),
                ));
                lines.push(muted("A new file directly in it isn't picked up.".into()));
                if let Some(recipe) = &node.recipe {
                    lines.push(muted(format!(
                        "dotlens has a {recipe} recipe for this folder; what's tracked in it doesn't use it."
                    )));
                }
            }
            NodeStatus::Suggested => {
                lines.push(said(format!(
                    "The recipe for {} suggests this folder: it holds plain config.",
                    entry.as_deref().unwrap_or("its folder")
                )));
                if !choice_made {
                    lines.push(muted("Nothing in it is tracked until you choose.".into()));
                }
            }
            NodeStatus::Ignored => {
                lines.push(said(
                    "You ignore this, in dotlens.toml, on every machine.".into(),
                ));
            }
            NodeStatus::LeftOut { reason, .. } => {
                lines.push(said(format!("dotlens always leaves this out (built-in list: {reason}).")));
                lines.push(muted(
                    "No setting overrides it; `dotlens rules` in a shell shows the lists.".into(),
                ));
            }
            NodeStatus::NotTracked => match (&node.recipe, &entry) {
                (Some(recipe), _) => lines.push(said(format!(
                    "Not tracked. Tracking it uses the {recipe} recipe, dotlens's built-in setup for this app's folder, starting small."
                ))),
                (None, Some(entry)) => {
                    lines.push(said(format!("Not tracked: {entry}'s lists leave it out.")))
                }
                (None, None) => lines.push(said("Not tracked.".into())),
            },
        }
    }
    if node.script {
        lines.push(Line::raw(""));
        let tracked = matches!(
            node.status,
            NodeStatus::Tracked
                | NodeStatus::Included
                | NodeStatus::OptedIn
                | NodeStatus::Exception
        );
        lines.push(Line::styled(
            format!(
                "A script: it {} as it is to every machine that uses its profile.",
                if tracked { "syncs" } else { "would sync" }
            ),
            fg(p.conflict),
        ));
    }
    let listing = app
        .tree
        .as_ref()
        .and_then(|tree| tree.listings.get(&Some(node.path.clone())));
    match (node.kind, listing) {
        (NodeKind::Folder, Some(listing)) => {
            lines.push(Line::raw(""));
            if listing.nodes.is_empty() {
                lines.push(muted("Empty.".into()));
            }
            let show_hidden = app.tree.as_ref().is_some_and(|tree| tree.show_hidden);
            let mut hidden = 0;
            for child in &listing.nodes {
                if child.hidden && !show_hidden {
                    hidden += 1;
                    continue;
                }
                list.push(child_line(app, child, width as usize));
            }
            if hidden > 0 {
                list.push(Line::from(vec![
                    Span::styled(format!("  {hidden} more hidden · "), fg(p.muted)),
                    Span::styled(".", bold().fg(p.key)),
                    Span::styled(" shows them", fg(p.muted)),
                ]));
            }
            let scripts: Vec<String> = scripts_in(app, &node.path)
                .iter()
                .map(|n| name(n))
                .collect();
            if !scripts.is_empty() {
                after.push(Line::raw(""));
                after.push(Line::styled(
                    format!(
                        "Holds {}: {}. Scripts sync as they are to every machine that uses its profile. Read them first.",
                        if scripts.len() == 1 { "1 script".to_string() } else { format!("{} scripts", scripts.len()) },
                        scripts.join(", ")
                    ),
                    fg(p.conflict),
                ));
            }
        }
        (NodeKind::Folder, None) if row.opens() => {
            lines.push(Line::raw(""));
            lines.push(Line::from(vec![
                Span::styled("enter", bold().fg(p.key)),
                Span::styled(" opens it", fg(p.muted)),
            ]));
        }
        (NodeKind::Link, _) => {
            lines.push(muted(
                "A link: dotlens stores it as a link, never following it.".into(),
            ));
        }
        _ => {}
    }
    // The row's cycle, or why it has none.
    after.push(Line::raw(""));
    match app.tree.as_ref().map(|tree| tree_options(tree, node)) {
        _ if app.is_new(&node.path) => {
            after.push(muted("space: track · ignore · nothing".into()));
        }
        Some(Ok(options)) => {
            let words: Vec<&str> = options.iter().map(|o| choice_word(*o, node)).collect();
            after.push(muted(format!("space: {} · nothing", words.join(" · "))));
        }
        // A left-out row says why above already.
        Some(Err(_)) if matches!(node.status, NodeStatus::LeftOut { .. }) => {
            after.pop();
        }
        Some(Err(why)) => after.push(muted(why)),
        None => {}
    }
    let mut lines: Vec<Line<'static>> = lines
        .into_iter()
        .flat_map(|line| wrap(line, width as usize))
        .collect();
    lines.extend(list);
    lines.extend(
        after
            .into_iter()
            .flat_map(|line| wrap(line, width as usize)),
    );
    lines.extend(contents(app, row, width as usize));
    (title, lines)
}

/// The top of a file, under the details: as many lines as the pane has room for, cut at its
/// edge; or why it isn't shown.
fn contents(app: &App, row: TreeRow, width: usize) -> Vec<Line<'static>> {
    let p = &app.palette;
    let node = row.node;
    if node.kind == NodeKind::Folder {
        return Vec::new();
    }
    let preview = match &node.status {
        NodeStatus::LeftOut { reason, .. } => Ok(Preview::LeftOut {
            reason: reason.clone(),
        }),
        _ => match app.tree.as_ref().and_then(|t| t.previews.get(&node.path)) {
            Some(preview) => preview.clone(),
            None => return Vec::new(),
        },
    };
    let mut lines = vec![Line::raw("")];
    match &preview {
        Ok(Preview::Text {
            lines: text,
            masked,
        }) => {
            lines.push(Line::from(vec![
                Span::styled("─ contents · ", fg(p.muted)),
                Span::styled("enter", bold().fg(p.key)),
                Span::styled(" shows it all ─", fg(p.muted)),
            ]));
            if *masked > 0 {
                lines.extend(wrap(
                    Line::styled("Secret-looking values show as ****.", fg(p.muted)),
                    width,
                ));
            }
            lines.extend(text.iter().map(|line| Line::raw(line.clone())));
        }
        other => lines.extend(wrap(Line::styled(not_shown(other), fg(p.muted)), width)),
    }
    lines
}
