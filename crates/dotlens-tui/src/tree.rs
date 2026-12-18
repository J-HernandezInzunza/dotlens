//! The home tree (`+`): home's config one folder at a time, as the engine lists it. Folders are
//! read only when opened; the state here is what's listed, what's open and what's selected.

use std::collections::{BTreeMap, BTreeSet};

use dotlens_core::{HomePath, Listing, Node, NodeKind, NodeStatus};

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
    /// The row to select again once the folders are read again after a save.
    pub reselect: Option<HomePath>,
    /// Each folder read so far; `None` is home.
    pub listings: BTreeMap<Option<HomePath>, Listing>,
    pub open: BTreeSet<HomePath>,
    pub selected: usize,
    pub offset: usize,
    /// Show what's hidden at home's top: what the built-in lists leave out, and toolchains.
    pub show_hidden: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct TreeRow<'a> {
    pub node: &'a Node,
    pub depth: usize,
}

impl TreeRow<'_> {
    /// A folder that can be opened: left-out folders stay shut.
    pub(crate) fn opens(&self) -> bool {
        self.node.kind == NodeKind::Folder
            && !matches!(self.node.status, NodeStatus::LeftOut { .. })
    }
}

impl Tree {
    /// Every row shown, depth first: open folders list what's in them once it's read.
    pub(crate) fn rows(&self) -> Vec<TreeRow<'_>> {
        let mut rows = Vec::new();
        self.push_rows(None, 0, &mut rows);
        rows
    }

    fn push_rows<'a>(&'a self, dir: Option<&HomePath>, depth: usize, rows: &mut Vec<TreeRow<'a>>) {
        let Some(listing) = self.listings.get(&dir.cloned()) else {
            return;
        };
        for node in &listing.nodes {
            if node.hidden && !self.show_hidden {
                continue;
            }
            rows.push(TreeRow { node, depth });
            if self.open.contains(&node.path) {
                self.push_rows(Some(&node.path), depth + 1, rows);
            }
        }
    }

    pub(crate) fn selected_row(&self) -> Option<TreeRow<'_>> {
        self.rows().get(self.selected).copied()
    }

    /// Selects the row for `path`, if it's shown.
    pub(crate) fn select_path(&mut self, path: &HomePath) {
        if let Some(index) = self.rows().iter().position(|row| row.node.path == *path) {
            self.selected = index;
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

    /// How many entries at home's top are hidden.
    pub(crate) fn hidden_count(&self) -> usize {
        self.listings
            .get(&None)
            .map_or(0, |home| home.nodes.iter().filter(|n| n.hidden).count())
    }
}

#[cfg(test)]
pub(crate) mod tests;
