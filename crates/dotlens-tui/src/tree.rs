//! The home tree (`+`): home's config one folder at a time, as the engine lists it, and a filter
//! that searches below the folder shown. Folders are read only when gone into; the state here
//! is what's listed, the folder shown, the filter, and what's selected.

use std::collections::{BTreeMap, BTreeSet};

use dotlens_core::{HomePath, Listing, Node, NodeKind, NodeStatus, Preview};
use ratatui::layout::Rect;

/// A choice on a row, until saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TreeChoice {
    /// Track it: a new entry, an opt-in, an exception, or taking back an ignore.
    Track,
    /// Leave it out of its tracked folder, on every machine.
    Ignore,
    /// Stop tracking the entry; its files here stay.
    StopTracking,
}

#[derive(Debug, Default)]
pub(crate) struct Tree {
    /// Choices by path, until saved or discarded. New files' choices live with Undecided's.
    pub marks: BTreeMap<HomePath, TreeChoice>,
    /// The row to select once it's shown: in a folder being read (after a save, or going back
    /// up), or among a search's matches as they come in. Cleared once selected, or by a key.
    pub reselect: Option<HomePath>,
    /// Each folder read so far; `None` is home.
    pub listings: BTreeMap<Option<HomePath>, Listing>,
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
    /// Files asked for and not answered yet.
    pub reading: BTreeSet<HomePath>,
    /// A file `enter` was pressed on before it was read: the viewer opens once it is.
    pub view_when_read: Option<HomePath>,
}

#[derive(Debug, Clone)]
pub(crate) struct Filter {
    pub query: String,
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

    /// The closest folder above `path` chosen to track or ignore, and that choice: what
    /// `path` gets with it.
    pub(crate) fn implied(&self, path: &HomePath) -> Option<(&HomePath, TreeChoice)> {
        self.marks
            .iter()
            .filter(|(folder, choice)| {
                folder.contains(path) && **choice != TreeChoice::StopTracking
            })
            .max_by_key(|(folder, _)| folder.relative().len())
            .map(|(folder, choice)| (folder, *choice))
    }

    /// Choices made at or below `folder`, itself excluded.
    pub(crate) fn chosen_inside(&self, folder: &HomePath) -> usize {
        self.marks
            .keys()
            .filter(|path| folder.contains(path))
            .count()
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
