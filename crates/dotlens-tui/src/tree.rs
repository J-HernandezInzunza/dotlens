//! The home tree (`+`): home's config one folder at a time, as the engine lists it, and a filter
//! that searches below the folder shown. Folders are read only when gone into; the state here
//! is what's listed, the folder shown, the filter, and what's selected.

use std::collections::{BTreeMap, BTreeSet};

use dotlens_core::{
    HomePath, Inside, Listing, Membership, Node, NodeKind, NodeStatus, Outcome, PathChoices,
    Preview,
};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

/// A choice on a row, until saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TreeChoice {
    /// Track it: a new entry, an opt-in, an exception, or taking back an ignore.
    Track,
    /// Track all of a folder: more than its recipe's list, or the rest of one with some of its
    /// files tracked.
    Whole,
    /// Leave it out of its tracked folder, on every machine.
    Ignore,
    /// Stop tracking it; its files here stay.
    StopTracking,
}

impl TreeChoice {
    /// It tracks the row, or all of it.
    pub(crate) fn tracks(self) -> bool {
        matches!(self, TreeChoice::Track | TreeChoice::Whole)
    }
}

impl From<TreeChoice> for Outcome {
    fn from(choice: TreeChoice) -> Outcome {
        match choice {
            TreeChoice::Track | TreeChoice::Whole => Outcome::Track,
            TreeChoice::Ignore => Outcome::Ignore,
            TreeChoice::StopTracking => Outcome::StopTracking,
        }
    }
}

/// Why a folder has no listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unlisted {
    /// It's there, but can't be read: why.
    Unreadable(String),
    /// Anything else, as a sentence: it's gone, or its entry's patterns are wrong.
    Failed(String),
}

#[derive(Debug, Default)]
pub(crate) struct Tree {
    /// Choices by path, until saved or discarded.
    pub marks: BTreeMap<HomePath, TreeChoice>,
    /// Each chosen path as its row said it when chosen.
    pub chosen: BTreeMap<HomePath, Node>,
    /// What saving the choices does to the rows and details shown, as the engine works it out;
    /// cleared when a choice changes. `None` when nothing changes for the path.
    pub outcomes: BTreeMap<HomePath, Option<Outcome>>,
    /// The row to select once it's shown: in a folder being read (after a save, or going back
    /// up), or among a search's matches as they come in. Cleared once selected, or by a key.
    pub reselect: Option<HomePath>,
    /// Each folder read so far; `None` is home.
    pub listings: BTreeMap<Option<HomePath>, Listing>,
    /// Folders that can't be read, with why.
    pub unreadable: BTreeMap<Option<HomePath>, String>,
    /// What folders hold, looked at for the details; `None` for one that couldn't be.
    pub insides: BTreeMap<HomePath, Option<Inside>>,
    /// The folder shown, as if cd'd into it; `None` is home.
    pub zoom: Option<HomePath>,
    pub selected: usize,
    pub offset: usize,
    /// Show what's hidden: what the built-in lists leave out, backup copies, macOS files and
    /// toolchains.
    pub show_hidden: bool,
    /// The filter (`/`), while one is on.
    pub filter: Option<Filter>,
    /// The search a folder was gone into from, remembered one step: `esc` in that folder
    /// brings it back.
    pub came_from: Option<CameFrom>,
    /// Searches asked for so far; each one's answers carry its number.
    pub searches: u64,
    /// What files hold, read for the pane and the viewer, by path (or why they couldn't be).
    pub previews: BTreeMap<HomePath, Result<Preview, String>>,
    /// Files and folders asked for and not answered yet.
    pub reading: BTreeSet<HomePath>,
    /// A file `enter` was pressed on before it was read: the viewer opens once it is.
    pub view_when_read: Option<HomePath>,
}

#[derive(Debug, Clone)]
pub(crate) struct Filter {
    pub query: String,
    /// Where typing goes in the query, in characters from its start.
    pub cursor: usize,
    /// Keys type into the query, and nothing in the list is selected.
    pub typing: bool,
    /// Matches so far, best first (see [`Filter::rank`]).
    pub found: Vec<Node>,
    /// Matches a built-in list leaves out, shown only with everything.
    pub left_out: usize,
    /// The search is still reading folders.
    pub searching: bool,
    /// The search stopped at its cap, before reading everything.
    pub capped: bool,
    /// The search the matches come from.
    pub generation: u64,
    /// The row selected when `/` was pressed, selected again when the filter ends.
    pub before: Option<HomePath>,
    /// While editing a kept filter: its query and the row selected, which `esc` brings back.
    pub kept: Option<(String, Option<HomePath>)>,
    /// The matches shown are an earlier search's, kept on screen until this one's first
    /// answer replaces them (so a refresh doesn't blank the list).
    pub replace: bool,
}

impl Filter {
    pub(crate) fn new(before: Option<HomePath>) -> Filter {
        Filter {
            query: String::new(),
            cursor: 0,
            typing: true,
            found: Vec::new(),
            left_out: 0,
            searching: false,
            capped: false,
            generation: 0,
            before,
            kept: None,
            replace: false,
        }
    }

    /// The query holds something to look for.
    pub(crate) fn active(&self) -> bool {
        !self.query.trim().is_empty()
    }

    /// Puts `query` in, with the cursor at its end.
    pub(crate) fn set_query(&mut self, query: String) {
        self.cursor = query.chars().count();
        self.query = query;
    }

    /// The query's text before the cursor, and from it on.
    pub(crate) fn around_cursor(&self) -> (&str, &str) {
        let at = self
            .query
            .char_indices()
            .nth(self.cursor)
            .map_or(self.query.len(), |(at, _)| at);
        self.query.split_at(at)
    }

    /// A key of the text box while typing; true when it changed the query.
    pub(crate) fn edit(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let (before, after) = self.around_cursor();
        let (before, after) = (before.to_string(), after.to_string());
        let length = self.query.chars().count();
        match key.code {
            // Option-arrows, as themselves or as many terminals send them (alt-b, alt-f).
            KeyCode::Left if alt => self.cursor = word_start(&before),
            KeyCode::Char('b') if alt => self.cursor = word_start(&before),
            KeyCode::Right if alt => self.cursor += word_length(&after),
            KeyCode::Char('f') if alt => self.cursor += word_length(&after),
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(length),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = length,
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = length,
            KeyCode::Backspace if self.cursor > 0 => {
                let kept: String = before.chars().take(self.cursor - 1).collect();
                self.query = kept + &after;
                self.cursor -= 1;
                return true;
            }
            KeyCode::Delete if self.cursor < length => {
                self.query = before + &after.chars().skip(1).collect::<String>();
                return true;
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                self.query = format!("{before}{c}{after}");
                self.cursor += 1;
                return true;
            }
            _ => {}
        }
        false
    }

    /// Where a match goes among the results, lowest first: a name starting with a word of the
    /// query, a name holding one, then paths that match by a folder above; nearer before
    /// deeper; then by path. A home full of apps' own files has many deep matches, and the
    /// config looked for is nearly always near the top.
    fn rank(words: &[String], node: &Node) -> (u8, usize, String, HomePath) {
        let path = node.path.relative().to_lowercase();
        let name = path.rsplit('/').next().unwrap_or_default();
        let bare = name.trim_start_matches('.');
        let name_match = if words
            .iter()
            .any(|w| name.starts_with(w) || bare.starts_with(w))
        {
            0
        } else if words.iter().any(|w| name.contains(w.as_str())) {
            1
        } else {
            2
        };
        let depth = path.matches('/').count();
        (name_match, depth, path, node.path.clone())
    }

    /// The query's words, lowercase, as matched.
    pub(crate) fn words(&self) -> Vec<String> {
        self.query
            .split_whitespace()
            .map(str::to_lowercase)
            .collect()
    }
}

/// Where the word before the cursor starts, in characters.
fn word_start(before: &str) -> usize {
    let text = before.trim_end();
    text.rfind(char::is_whitespace)
        .map_or(0, |at| text[..at].chars().count() + 1)
}

/// How far the end of the next word is from the cursor, in characters.
fn word_length(after: &str) -> usize {
    let spaces = after.chars().take_while(|c| c.is_whitespace()).count();
    let word = after.trim_start().chars();
    spaces + word.take_while(|c| !c.is_whitespace()).count()
}

/// The search a folder was gone into from, and the folder: on the way back it runs again, so
/// its matches say what's true then.
#[derive(Debug, Clone)]
pub(crate) struct CameFrom {
    pub query: String,
    /// The folder the search ran in (`None` is home), shown again with its results.
    pub from: Option<HomePath>,
    /// The folder gone into, a match: selected again among the results.
    pub folder: HomePath,
    /// The row selected when the search started, for when it's cleared.
    pub before: Option<HomePath>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct TreeRow<'a> {
    pub node: &'a Node,
}

impl TreeRow<'_> {
    /// A file (or a link) whose contents can be looked at: not one dotlens leaves out.
    pub(crate) fn readable(&self) -> bool {
        self.node.kind != NodeKind::Folder
            && !matches!(self.node.status, NodeStatus::LeftOut { .. })
    }

    /// A folder that can be gone into: left-out folders stay shut.
    pub(crate) fn opens(&self) -> bool {
        self.node.kind == NodeKind::Folder
            && !matches!(self.node.status, NodeStatus::LeftOut { .. })
    }
}

impl Tree {
    /// The rows shown: the filter's matches while it has a query, else what's in the folder
    /// shown, once it's read.
    pub(crate) fn rows(&self) -> Vec<TreeRow<'_>> {
        if let Some(filter) = self.filter.as_ref().filter(|f| f.active()) {
            return filter.found.iter().map(|node| TreeRow { node }).collect();
        }
        self.listings.get(&self.zoom).map_or(Vec::new(), |listing| {
            listing
                .nodes
                .iter()
                .filter(|node| self.show_hidden || !node.hidden)
                .map(|node| TreeRow { node })
                .collect()
        })
    }

    /// The selected row; none while typing into the filter.
    pub(crate) fn selected_row(&self) -> Option<TreeRow<'_>> {
        if self.typing() {
            return None;
        }
        self.rows().get(self.selected).copied()
    }

    /// Where the rows are drawn in the list's area: below the filter's line when there's one.
    pub(crate) fn rows_area(&self, list: Rect) -> Rect {
        if self.filter.is_none() {
            return list;
        }
        Rect {
            y: list.y + 1,
            height: list.height.saturating_sub(1),
            ..list
        }
    }

    /// Keys type into the filter.
    pub(crate) fn typing(&self) -> bool {
        self.filter.as_ref().is_some_and(|f| f.typing)
    }

    /// Selects the row for `path`, if it's shown.
    pub(crate) fn select_path(&mut self, path: &HomePath) {
        if let Some(index) = self.rows().iter().position(|row| row.node.path == *path) {
            self.selected = index;
        }
    }

    /// Adds a search's matches, best first, keeping the selection on its row: the row to
    /// select again (`reselect`) once it comes in, else the row selected.
    pub(crate) fn add_found(&mut self, nodes: Vec<Node>, left_out: usize) {
        let keep = self
            .reselect
            .clone()
            .or_else(|| self.selected_row().map(|row| row.node.path.clone()));
        let Some(filter) = &mut self.filter else {
            return;
        };
        if filter.replace {
            filter.found.clear();
            filter.left_out = 0;
            filter.replace = false;
        }
        filter.left_out += left_out;
        let words = filter.words();
        for node in nodes {
            let rank = Filter::rank(&words, &node);
            let at = filter
                .found
                .partition_point(|other| Filter::rank(&words, other) < rank);
            filter.found.insert(at, node);
        }
        let Some(path) = keep else {
            return;
        };
        if let Some(index) = filter.found.iter().position(|node| node.path == path) {
            self.selected = index;
            if self.reselect.as_ref() == Some(&path) {
                self.reselect = None;
            }
        }
    }

    /// The closest folder above `path` with a choice, and that choice.
    pub(crate) fn implied(&self, path: &HomePath) -> Option<(&HomePath, TreeChoice)> {
        self.marks
            .iter()
            .filter(|(folder, _)| folder.contains(path))
            .max_by_key(|(folder, _)| folder.relative().len())
            .map(|(folder, choice)| (folder, *choice))
    }

    /// Chooses for a row, or takes its choice back (`None`). Choices inside it that no longer
    /// mean anything go: an exception to nothing, or an ignore in a folder not tracked.
    pub(crate) fn choose(&mut self, node: &Node, choice: Option<TreeChoice>) {
        match choice {
            Some(choice) => {
                self.marks.insert(node.path.clone(), choice);
                self.chosen.insert(node.path.clone(), node.clone());
            }
            None => {
                self.marks.remove(&node.path);
            }
        }
        let inside: Vec<HomePath> = self
            .marks
            .keys()
            .filter(|path| node.path.contains(path))
            .cloned()
            .collect();
        for path in inside {
            let above = self.implied(&path).map(|(folder, choice)| {
                let entry = self.chosen.get(folder).map(|node| node.membership);
                (choice, entry == Some(Membership::Entry))
            });
            let Some(node) = self.chosen.get(&path) else {
                continue;
            };
            let taken = matches!(node.membership, Membership::Entry | Membership::Taken);
            let means_something = match (self.marks[&path], above) {
                // The entry goes with everything in it.
                (_, Some((TreeChoice::StopTracking, true))) => false,
                // Its new files come with the folder above.
                (TreeChoice::Whole, Some((above, _))) if above.tracks() => !taken,
                (TreeChoice::Track, Some((above, _))) if above.tracks() => {
                    !taken || node.status == NodeStatus::New
                }
                (TreeChoice::Track, None) => !taken || node.status == NodeStatus::New,
                (TreeChoice::Ignore, Some((above, _))) if above.tracks() => true,
                (TreeChoice::Ignore, _) => node.entry.is_some(),
                _ => true,
            };
            if !means_something {
                self.marks.remove(&path);
            }
        }
        self.chosen.retain(|path, _| self.marks.contains_key(path));
        self.outcomes.clear();
    }

    /// Drops every choice.
    pub(crate) fn unchoose_all(&mut self) {
        self.marks.clear();
        self.chosen.clear();
        self.outcomes.clear();
    }

    /// Tracking the chosen `path` only captures it: it's new, and its folder's lists take it
    /// already, with nothing above it chosen to leave them.
    pub(crate) fn captures(&self, path: &HomePath) -> bool {
        let new = self
            .chosen
            .get(path)
            .is_some_and(|node| node.status == NodeStatus::New);
        let leaves = matches!(
            self.implied(path),
            Some((_, TreeChoice::Ignore | TreeChoice::StopTracking))
        );
        new && !leaves && self.marks.get(path) == Some(&TreeChoice::Track)
    }

    /// The choices that change what `dotlens.toml` tracks, as the engine takes them.
    pub(crate) fn choices(&self) -> PathChoices {
        let with = |wanted: TreeChoice| {
            self.marks
                .iter()
                .filter(|(path, choice)| **choice == wanted && !self.captures(path))
                .map(|(path, _)| path.clone())
                .collect()
        };
        PathChoices {
            tracks: with(TreeChoice::Track),
            wholes: with(TreeChoice::Whole),
            ignores: with(TreeChoice::Ignore),
            untracks: with(TreeChoice::StopTracking),
        }
    }

    /// Shows or hides what's hidden, keeping the selection on its path; when that row hides,
    /// on the closest shown row above it.
    pub(crate) fn toggle_hidden(&mut self) {
        let before: Vec<HomePath> = self.rows().iter().map(|r| r.node.path.clone()).collect();
        self.show_hidden = !self.show_hidden;
        let after: Vec<HomePath> = self.rows().iter().map(|r| r.node.path.clone()).collect();
        let at = (self.selected + 1).min(before.len());
        if let Some(index) = before[..at]
            .iter()
            .rev()
            .find_map(|path| after.iter().position(|shown| shown == path))
        {
            self.selected = index;
        }
    }

    /// How many rows in the folder shown are hidden.
    pub(crate) fn hidden_count(&self) -> usize {
        self.listings.get(&self.zoom).map_or(0, |listing| {
            listing.nodes.iter().filter(|n| n.hidden).count()
        })
    }
}

#[cfg(test)]
pub(crate) mod tests;
