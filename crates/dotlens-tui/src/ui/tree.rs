//! Draws the home tree: each row's name with what dotlens does with it at the right edge, and
//! beside the rows, details on the selected one.

use dotlens_core::{
    HomePath, Inside, Node, NodeKind, NodeStatus, Outcome, Preview, SEARCH_CAP, Takes,
};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

use super::{bold, fg, framed};
use crate::app::{App, choice_word, holds_own, too_large_said};
use crate::dialog::not_shown;
use crate::layout::TreeAreas;
use crate::pane::wrap;
use crate::tree::TreeRow;
use crate::tree::{Filter, Tree, TreeChoice};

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
    // An empty list says it itself.
    if let Some(corner) = corner.filter(|_| !tree.rows().is_empty()) {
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
        for (k, line) in nothing_listed(app, tree).into_iter().enumerate() {
            let at = Rect {
                x: list.x + 2,
                y: list.y + k as u16,
                width: list.width.saturating_sub(3),
                height: 1,
            };
            if at.y < list.bottom() {
                line.render(at, buf);
            }
        }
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

/// What an empty list says: what was found, then which key helps.
pub(crate) fn nothing_listed(app: &App, tree: &Tree) -> Vec<Line<'static>> {
    let p = &app.palette;
    let found = |text: String| Line::raw(text);
    // Words in backticks are keys.
    let help = |text: &str| {
        let spans = text.split('`').enumerate().map(|(k, part)| {
            let style = if k % 2 == 1 {
                bold().fg(p.key)
            } else {
                fg(p.muted)
            };
            Span::styled(part.to_string(), style)
        });
        Line::from(spans.collect::<Vec<_>>())
    };
    let wait = |text: &str| vec![Line::styled(text.to_string(), fg(p.muted))];
    if let Some(filter) = tree.filter.as_ref().filter(|f| f.active()) {
        if filter.searching {
            return wait("Searching…");
        }
        let (said, then) = match filter.left_out {
            0 if filter.capped => (
                format!("No matches in the nearest {} paths.", thousands(SEARCH_CAP)),
                "Go into a folder to search deeper.",
            ),
            0 => (
                match &tree.zoom {
                    Some(zoom) => format!("No matches in {zoom}/."),
                    None => "No matches in home.".to_string(),
                },
                "Press `/` to change the search, `esc` to clear it.",
            ),
            1 => (
                "1 match, left out by dotlens.".to_string(),
                "Press `.` to show it.",
            ),
            n => (
                format!("{n} matches, left out by dotlens."),
                "Press `.` to show them.",
            ),
        };
        let mut lines = vec![found(said)];
        // While typing, those keys are text.
        if !filter.typing {
            lines.push(help(then));
        }
        return lines;
    }
    if let Some(why) = tree.unreadable.get(&tree.zoom) {
        return vec![
            found(format!("Can't read this folder: {why}.")),
            help("Press `esc` to go back."),
        ];
    }
    if !tree.listings.contains_key(&tree.zoom) {
        return wait(if tree.zoom.is_none() {
            "Reading home…"
        } else {
            "Reading…"
        });
    }
    match tree.hidden_count() {
        0 => vec![
            found("This folder is empty.".into()),
            help("Press `esc` to go back."),
        ],
        1 => vec![
            found("1 hidden file.".into()),
            help("Press `.` to show it."),
        ],
        n => vec![
            found(format!("{n} hidden files.")),
            help("Press `.` to show them."),
        ],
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

/// What saving does to the node, when anything.
enum Chosen {
    /// Its own choice.
    Own(Outcome),
    /// What the choice of a folder above it does to it.
    With(HomePath, Outcome),
}

impl Chosen {
    fn outcome(&self) -> Outcome {
        match self {
            Chosen::Own(outcome) | Chosen::With(_, outcome) => *outcome,
        }
    }
}

fn chosen(app: &App, node: &Node) -> Option<Chosen> {
    let tree = app.tree.as_ref()?;
    if let Some(choice) = tree.marks.get(&node.path) {
        return Some(Chosen::Own((*choice).into()));
    }
    let outcome = tree.outcomes.get(&node.path).copied().flatten()?;
    let (folder, _) = tree.implied(&node.path)?;
    Some(Chosen::With(folder.clone(), outcome))
}

/// The row's own choice.
fn own_choice(app: &App, node: &Node) -> Option<TreeChoice> {
    app.tree.as_ref()?.marks.get(&node.path).copied()
}

/// What the folder's own choice adds, or tracking it would: some of what's in it.
fn takes<'a>(app: &App, folder: &Node, inside: Option<&'a Inside>) -> Option<&'a Takes> {
    let inside = inside?;
    match own_choice(app, folder) {
        Some(TreeChoice::Whole) => inside.whole.as_ref(),
        _ => inside.takes.as_ref(),
    }
}

/// Paths chosen inside a folder, one by one.
fn chosen_inside(app: &App, folder: &HomePath) -> Vec<(HomePath, Outcome)> {
    let Some(tree) = &app.tree else {
        return Vec::new();
    };
    tree.marks
        .iter()
        .filter(|(path, _)| folder.contains(path))
        .map(|(path, choice)| (path.clone(), (*choice).into()))
        .collect()
}

/// The mark before a row's name while a choice isn't saved: + to track, × to ignore, − to stop
/// tracking, ± a folder with choices inside.
fn glyph(app: &App, node: &Node) -> Option<&'static str> {
    match chosen(app, node).map(|chosen| chosen.outcome()) {
        Some(Outcome::Track) => Some("+"),
        Some(Outcome::StopTracking) => Some("−"),
        Some(Outcome::Ignore) => Some("×"),
        None if !chosen_inside(app, &node.path).is_empty() => Some("±"),
        None => None,
    }
}

/// What a row says of its node: labels first, the outcome last, each with its color.
pub(crate) fn words(app: &App, node: &Node) -> Vec<(String, Color)> {
    let p = &app.palette;
    let mut words = Vec::new();
    let inside = chosen_inside(app, &node.path).len();
    if inside > 0 {
        words.push((format!("{inside} chosen inside"), p.mark));
    }
    words.extend(labels(app, node));
    if let Some(chosen) = chosen(app, node) {
        let then = match (own_choice(app, node), chosen.outcome()) {
            (Some(choice), _) => choice_word(node, choice),
            (None, Outcome::Track) => "track",
            (None, Outcome::Ignore) => "ignore",
            (None, Outcome::StopTracking) => "stop tracking",
        };
        words.push((format!("→ {then}"), p.mark));
        return words;
    }
    let (outcome, color) = match &node.status {
        NodeStatus::Tracked => ("✓ tracked", p.fresh),
        NodeStatus::HasTracked => ("has tracked files", p.partly),
        NodeStatus::New => ("new", p.fresh),
        NodeStatus::Ignored => ("× ignored", p.ignored),
        NodeStatus::LeftOut { .. } => ("left out", p.muted),
        NodeStatus::NotTracked => ("not tracked", p.muted),
    };
    words.push((outcome.into(), color));
    words
}

/// What kind of thing a node is, whatever dotlens does with it.
fn labels(app: &App, node: &Node) -> Vec<(String, Color)> {
    let p = &app.palette;
    let mut labels = Vec::new();
    if let NodeStatus::LeftOut { label } = &node.status {
        labels.push((label.clone(), p.muted));
        return labels;
    }
    if let Some(recipe) = &node.recipe {
        labels.push((format!("{recipe} recipe"), p.recipe));
    }
    if node.recommended {
        labels.push(("recommended".into(), p.recipe));
    }
    if let Some(why) = &node.why_hidden {
        labels.push((why.clone(), p.muted));
    }
    if node.too_large.is_some() {
        labels.push(("too large".into(), p.muted));
    }
    if node.kind == NodeKind::Link {
        labels.push(("link".into(), p.muted));
    }
    if node.script {
        labels.push(("script".into(), p.conflict));
    }
    let untracked_folder = node.kind == NodeKind::Folder && node.status == NodeStatus::NotTracked;
    if untracked_folder && node.recipe.is_none() && holds_scripts(app, &node.path) {
        labels.push(("has scripts".into(), p.conflict));
    }
    labels
}

/// Scripts sit at the top of a folder that's been looked at.
fn holds_scripts(app: &App, folder: &HomePath) -> bool {
    let Some(tree) = &app.tree else {
        return false;
    };
    let listed = tree.listings.get(&Some(folder.clone()));
    let inside = tree.insides.get(folder).and_then(Option::as_ref);
    let nodes = listed
        .iter()
        .flat_map(|listing| &listing.nodes)
        .chain(inside.iter().flat_map(|inside| &inside.nodes));
    nodes
        .filter(|node| node.path.parent().as_ref() == Some(folder))
        .any(|node| node.script)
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
    if let Some(glyph) = glyph(app, node) {
        buf.set_string(at.x, at.y, glyph, over(bold().fg(p.mark)));
    }
    let x = at.x + lead.chars().count() as u16;
    let name_style = match node.status {
        _ if node.hidden => fg(p.muted),
        NodeStatus::LeftOut { .. } | NodeStatus::Ignored => fg(p.muted),
        NodeStatus::Tracked | NodeStatus::HasTracked => bold(),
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
    // The name comes first: when it doesn't fit, the labels go, the one nearest the outcome
    // first; the outcome stays at the end.
    const DOT: &str = " · ";
    let mut parts = words(app, node);
    let width = |parts: &[(String, Color)]| {
        let words: usize = parts.iter().map(|(s, _)| s.chars().count()).sum();
        words + DOT.chars().count() * parts.len().saturating_sub(1)
    };
    let room = |parts: &[(String, Color)]| {
        (at.right().saturating_sub(1) as usize).saturating_sub(width(parts) + 1 + x as usize)
    };
    while parts.len() > 1 && room(&parts) < name_len {
        parts.remove(parts.len() - 2);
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
        for (k, (text, color)) in parts.into_iter().enumerate() {
            if k > 0 {
                buf.set_string(nx, at.y, DOT, over(fg(p.muted)));
                nx += DOT.chars().count() as u16;
            }
            buf.set_string(nx, at.y, &text, over(fg(color)));
            nx += text.chars().count() as u16;
        }
    }
}

/// One line of a folder's details: a mark, a path from the folder, and labels at the right edge.
struct Item {
    mark: &'static str,
    color: Color,
    name: String,
    labels: Vec<(String, Color)>,
}

impl Item {
    /// Short of room, the name is cut: the labels say why it's listed.
    fn line(self, p: &crate::theme::Palette, width: usize) -> Line<'static> {
        let mut name = self.name;
        let labels: usize = self
            .labels
            .iter()
            .enumerate()
            .map(|(k, (text, _))| text.chars().count() + if k > 0 { 3 } else { 0 })
            .sum();
        let lead = self.mark.chars().count() + 1;
        let gap_after = if labels > 0 { 2 } else { 0 };
        let room = width.saturating_sub(lead + labels + gap_after).max(4);
        if name.chars().count() > room {
            name = name.chars().take(room - 1).chain(['…']).collect();
        }
        let gap = width.saturating_sub(lead + name.chars().count() + labels);
        let mut spans = vec![
            Span::styled(format!("{} ", self.mark), bold().fg(self.color)),
            Span::raw(name),
        ];
        for (k, (text, color)) in self.labels.into_iter().enumerate() {
            let before = if k > 0 {
                " · ".to_string()
            } else {
                " ".repeat(gap.max(2))
            };
            spans.push(Span::styled(before, fg(p.muted)));
            spans.push(Span::styled(text, fg(color)));
        }
        Line::from(spans)
    }
}

/// What a folder's details list: what's chosen in it, then what the engine names in it.
fn items(app: &App, folder: &Node, inside: Option<&Inside>) -> Vec<Item> {
    let p = &app.palette;
    let below = |path: &HomePath, kind: NodeKind| {
        let path = path.relative();
        let name = path
            .strip_prefix(folder.path.relative())
            .map_or(path, |rest| rest.trim_start_matches('/'));
        match kind {
            NodeKind::Folder => format!("{name}/"),
            NodeKind::File | NodeKind::Link => name.to_string(),
        }
    };
    let own = match chosen(app, folder) {
        Some(Chosen::Own(outcome)) => Some(outcome),
        _ => None,
    };
    let known = |path: &HomePath| {
        let tree = app.tree.as_ref()?;
        let named = inside.iter().flat_map(|inside| &inside.nodes);
        let listed = tree
            .listings
            .get(&path.parent())
            .into_iter()
            .flat_map(|listing| &listing.nodes);
        tree.chosen
            .get(path)
            .or_else(|| named.chain(listed).find(|node| node.path == *path))
            .cloned()
    };
    let item = |node: &Node, outcome: Option<Outcome>| {
        // A recipe is for the folder's own row; here only what's in this one matters.
        let mut labels = labels(
            app,
            &Node {
                recipe: None,
                ..node.clone()
            },
        );
        let (mark, color) = match (outcome, &node.status) {
            (Some(Outcome::Track), _) => ("→", p.mark),
            (Some(Outcome::Ignore), _) => {
                labels.push(("→ ignore".into(), p.mark));
                ("×", p.mark)
            }
            (Some(Outcome::StopTracking), _) => ("−", p.mark),
            (None, NodeStatus::Tracked) => ("✓", p.fresh),
            (None, NodeStatus::New) => {
                labels.push(("new".into(), p.fresh));
                (" ", p.fresh)
            }
            (None, NodeStatus::Ignored) => {
                labels.push(("ignored".into(), p.ignored));
                ("×", p.ignored)
            }
            (None, _) => (" ", p.muted),
        };
        Item {
            mark,
            color,
            name: below(&node.path, node.kind),
            labels,
        }
    };

    let chosen_here = chosen_inside(app, &folder.path);
    let is_chosen = |node: &Node| chosen_here.iter().any(|(path, _)| *path == node.path);
    // What a choice further in says about it stands there instead.
    let taken = || {
        let takes = takes(app, folder, inside);
        let nodes = takes.into_iter().flat_map(|takes| &takes.nodes);
        nodes.filter(|node| {
            let decided =
                |(path, _): &(HomePath, Outcome)| *path == node.path || path.contains(&node.path);
            !chosen_here.iter().any(decided)
        })
    };
    let mut items: Vec<Item> = chosen_here
        .iter()
        .map(|(path, outcome)| match known(path) {
            Some(node) => item(&node, Some(*outcome)),
            None => Item {
                mark: match outcome {
                    Outcome::Track => "→",
                    Outcome::Ignore => "×",
                    Outcome::StopTracking => "−",
                },
                color: p.mark,
                name: below(path, NodeKind::File),
                labels: Vec::new(),
            },
        })
        .collect();
    let Some(inside) = inside else {
        return items;
    };
    let rest = || inside.nodes.iter().filter(|node| !is_chosen(node));
    match own {
        Some(Outcome::Track) => {
            items.extend(taken().map(|node| item(node, Some(Outcome::Track))));
            return items;
        }
        Some(Outcome::StopTracking) => {
            let tracked = rest().filter(|node| node.status == NodeStatus::Tracked);
            items.extend(tracked.map(|node| item(node, Some(Outcome::StopTracking))));
            return items;
        }
        Some(Outcome::Ignore) => return items,
        None => {}
    }
    match folder.status {
        NodeStatus::Tracked | NodeStatus::Ignored | NodeStatus::LeftOut { .. } => return items,
        NodeStatus::NotTracked if folder.recipe.is_some() => {
            items.extend(taken().map(|node| item(node, None)));
            return items;
        }
        _ => {}
    }
    let untracked = folder.status == NodeStatus::NotTracked;
    let worth_naming = |node: &&Node| {
        // A script only says something about a folder nothing in is tracked yet.
        untracked
            || node.status != NodeStatus::NotTracked
            || node.recommended
            || node.too_large.is_some()
            || node.leads_into.is_some()
    };
    items.extend(rest().filter(worth_naming).map(|node| {
        let outcome = chosen(app, node).map(|chosen| chosen.outcome());
        item(node, outcome)
    }));
    items.extend(inside.ignored.iter().map(|(at, count)| Item {
        mark: "×",
        color: p.ignored,
        name: if *at == folder.path {
            format!("{count} others")
        } else {
            format!("{count} others in {}", below(at, NodeKind::Folder))
        },
        labels: vec![("ignored".into(), p.ignored)],
    }));
    items
}

/// The details pane for the selected row: its path, what's true of it or what saving does to
/// it, and for a folder, what in it is worth naming.
pub(crate) fn details(app: &App, width: u16) -> (String, Vec<Line<'static>>) {
    let p = &app.palette;
    let Some(row) = app.tree.as_ref().and_then(|tree| tree.selected_row()) else {
        return (String::new(), Vec::new());
    };
    let node = row.node;
    let is_folder = node.kind == NodeKind::Folder;
    let title = if is_folder {
        format!("{}/", node.path)
    } else {
        node.path.to_string()
    };
    let inside = app
        .tree
        .as_ref()
        .and_then(|tree| tree.insides.get(&node.path))
        .and_then(Option::as_ref);
    // Only some of what's in it: listed below.
    let takes = takes(app, node, inside);
    let holds = app.tree.as_ref().and_then(|tree| holds_own(tree, node));
    let what = if is_folder { "folder" } else { "file" };

    // A fact, then what goes with it, quieter.
    let (fact, then): (String, Option<String>) = match (chosen(app, node), &node.status) {
        (Some(Chosen::With(folder, _)), _) => {
            let folder = folder.relative().rsplit('/').next().unwrap_or_default();
            (format!("Chosen with {folder}/."), None)
        }
        (Some(Chosen::Own(Outcome::Track)), _) if is_folder => {
            saving_tracks(app, node, takes.map(|takes| takes.files))
        }
        (Some(Chosen::Own(Outcome::Track)), status) => (
            "Saving tracks this file.".into(),
            (*status == NodeStatus::Ignored).then(|| "You ignore it now.".into()),
        ),
        (Some(Chosen::Own(Outcome::Ignore)), _) => (
            format!("Saving ignores this {what} on every machine."),
            Some(if is_folder {
                "Each keeps its own files.".into()
            } else {
                "Each keeps its own copy.".into()
            }),
        ),
        (Some(Chosen::Own(Outcome::StopTracking)), _) if is_folder => {
            ("Saving stops tracking:".into(), None)
        }
        (Some(Chosen::Own(Outcome::StopTracking)), _) => (
            "Saving stops tracking this file on every machine.".into(),
            Some("Each keeps its own copy.".into()),
        ),
        // Before any other: the row looks like ones that can be chosen.
        (None, _) if let Some(what) = holds => (
            format!("Holds {what} tracked on their own."),
            Some("Choose inside it.".into()),
        ),
        (None, NodeStatus::Tracked) if is_folder => {
            ("Tracked: every file in this folder.".into(), None)
        }
        (None, NodeStatus::Tracked) => ("Tracked.".into(), about(node)),
        // The list says it all.
        (None, NodeStatus::HasTracked) => (String::new(), None),
        (None, NodeStatus::New) => ("New: not captured yet.".into(), about(node)),
        (None, NodeStatus::Ignored) => (format!("You ignore this {what}, on every machine."), None),
        (None, NodeStatus::LeftOut { .. }) => ("dotlens never tracks this.".into(), None),
        (None, NodeStatus::NotTracked) if node.leads_into.is_some() => {
            let repo = node.leads_into.as_deref().unwrap_or_default();
            let path = &node.path;
            (
                format!("A link into {repo}, another git repo."),
                Some(format!(
                    "dotlens track {path} replaces the link with a real copy, and captures it."
                )),
            )
        }
        (None, NodeStatus::NotTracked) => match (node.too_large, takes) {
            (Some(too_large), _) => (too_large_said(too_large), None),
            (None, Some(takes)) if node.recipe.is_some() && !takes.nodes.is_empty() => {
                ("Not tracked. Tracking it takes:".into(), None)
            }
            _ => ("Not tracked.".into(), about(node)),
        },
    };
    let fact_style = if chosen(app, node).is_some() {
        bold().fg(p.mark)
    } else {
        Style::new()
    };
    let mut lines: Vec<Line<'static>> = Vec::new();
    if !fact.is_empty() {
        lines.push(Line::styled(fact, fact_style));
    }
    lines.extend(then.map(|then| Line::styled(then, fg(p.muted))));
    let mut lines: Vec<Line<'static>> = lines
        .into_iter()
        .flat_map(|line| wrap(line, width as usize))
        .collect();
    if is_folder {
        let items = items(app, node, inside);
        lines.extend(items.into_iter().map(|item| item.line(p, width as usize)));
    }
    lines.extend(contents(app, row, width as usize));
    (title, lines)
}

/// What saving a folder chosen to track does, before the list of what it adds: `files` of them,
/// or every file in it (`None`).
fn saving_tracks(app: &App, folder: &Node, files: Option<usize>) -> (String, Option<String>) {
    let Some(files) = files else {
        return ("Saving tracks every file in this folder.".into(), None);
    };
    // The choices inside it change the count; the save review has the real one.
    if !chosen_inside(app, &folder.path).is_empty() {
        return ("Saving tracks:".into(), None);
    }
    if files == 0 {
        return (
            "Saving tracks its recommended files.".into(),
            Some("None are here yet.".into()),
        );
    }
    let more = match folder.status {
        NodeStatus::HasTracked => "more ",
        _ => "",
    };
    let noun = if files == 1 { "file" } else { "files" };
    (format!("Saving tracks {files} {more}{noun}:"), None)
}

/// What a file is, when that matters for sharing it.
fn about(node: &Node) -> Option<String> {
    if let Some(target) = &node.link_to {
        return Some(format!(
            "A link to {target}. dotlens copies links as links."
        ));
    }
    node.script
        .then(|| "A script: other machines get it as it is.".into())
}

/// The top of a file, under the details: as many lines as the pane has room for, cut at its
/// edge; or why it isn't shown.
fn contents(app: &App, row: TreeRow, width: usize) -> Vec<Line<'static>> {
    let p = &app.palette;
    let node = row.node;
    if node.kind == NodeKind::Folder {
        return Vec::new();
    }
    // The details say already that it's left out, too large, or a link.
    if node.kind == NodeKind::Link
        || node.too_large.is_some()
        || matches!(node.status, NodeStatus::LeftOut { .. })
    {
        return Vec::new();
    }
    let Some(preview) = app.tree.as_ref().and_then(|t| t.previews.get(&node.path)) else {
        return Vec::new();
    };
    let mut lines = vec![Line::raw("")];
    match preview {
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
