//! The screen's state, changed only by messages: no terminal and no engine calls here, so every
//! key's effect is a plain unit test.

use std::collections::{BTreeMap, BTreeSet};

use dotlens_core::view::{Suggested, Upstream};
use dotlens_core::{FileDiff, HomePath, Overview, Row, Theme};
use ratatui::crossterm::event::{KeyCode, KeyEvent};

use crate::theme::Palette;

/// What the engine said, loaded before the screen draws.
#[derive(Debug, Clone)]
pub(crate) struct Data {
    pub overview: Overview,
    /// `None` when the branch has no upstream yet.
    pub upstream: Option<Upstream>,
    pub suggested: Vec<Suggested>,
    /// Each listed file's diff, or why it couldn't be read.
    pub diffs: BTreeMap<HomePath, Result<FileDiff, String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Panel {
    Capture,
    Restore,
    Conflicts,
    Undecided,
}

impl Panel {
    pub(crate) const ALL: [Panel; 4] = [
        Panel::Capture,
        Panel::Restore,
        Panel::Conflicts,
        Panel::Undecided,
    ];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Panel::Capture => "Capture",
            Panel::Restore => "Restore",
            Panel::Conflicts => "Conflicts",
            Panel::Undecided => "Undecided",
        }
    }

    pub(crate) fn index(self) -> usize {
        Panel::ALL.iter().position(|p| *p == self).unwrap()
    }
}

/// One line of the Undecided panel.
#[derive(Debug, Clone, Copy)]
pub(crate) enum UndecidedRow<'a> {
    /// A new file; `inside` when it's listed under its open folder.
    File { row: &'a Row, inside: bool },
    /// A folder of new files, by its index in the overview's groups.
    Folder { group: usize, open: bool },
    /// A folder a recipe suggests, by its index in the suggestions.
    Suggested { index: usize, open: bool },
    /// A file in an open suggested folder.
    SuggestedFile { path: &'a HomePath },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "drawn now; set once the screen can capture and restore"
)]
pub(crate) enum NoticeKind {
    Done,
    Error,
    Info,
}

/// The line above the hints: what just happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Notice {
    pub kind: NoticeKind,
    pub text: String,
    /// Something a success left out, shown after it in the warning color.
    pub warning: Option<String>,
}

#[derive(Debug)]
pub(crate) enum Msg {
    Key(KeyEvent),
}

#[derive(Debug)]
pub(crate) struct App {
    pub data: Data,
    pub palette: Palette,
    pub focus: Panel,
    /// The selected row in each panel, by `Panel::index`.
    pub selected: [usize; 4],
    /// Folded folders in Undecided: suggested folders start folded, new-file folders open.
    pub folded: BTreeSet<HomePath>,
    pub notice: Option<Notice>,
    pub quit: bool,
}

impl App {
    pub(crate) fn new(data: Data, theme: Theme) -> App {
        let folded = data.suggested.iter().map(|s| s.folder.clone()).collect();
        let mut app = App {
            data,
            palette: Palette::of(theme),
            focus: Panel::Capture,
            selected: [0; 4],
            folded,
            notice: None,
            quit: false,
        };
        if let Some(panel) = Panel::ALL.into_iter().find(|p| app.len(*p) > 0) {
            app.focus = panel;
        }
        app
    }

    pub(crate) fn update(&mut self, msg: Msg) {
        match msg {
            Msg::Key(key) => {
                if key.code == KeyCode::Char('q') {
                    self.quit = true;
                }
            }
        }
    }

    /// How many rows the panel lists.
    pub(crate) fn len(&self, panel: Panel) -> usize {
        let overview = &self.data.overview;
        match panel {
            Panel::Capture => overview.capture.len(),
            Panel::Restore => overview.restore.len(),
            Panel::Conflicts => overview.conflicts.len(),
            Panel::Undecided => self.undecided_rows().len(),
        }
    }

    pub(crate) fn rows(&self, panel: Panel) -> &[Row] {
        let overview = &self.data.overview;
        match panel {
            Panel::Capture => &overview.capture,
            Panel::Restore => &overview.restore,
            Panel::Conflicts => &overview.conflicts,
            Panel::Undecided => &[],
        }
    }

    /// Undecided's lines: new files and their folders in path order, then suggested folders.
    pub(crate) fn undecided_rows(&self) -> Vec<UndecidedRow<'_>> {
        let mut rows = Vec::new();
        for (group, new) in self.data.overview.undecided.iter().enumerate() {
            match &new.folder {
                None => rows.extend(
                    new.files
                        .iter()
                        .map(|row| UndecidedRow::File { row, inside: false }),
                ),
                Some(folder) => {
                    let open = !self.folded.contains(folder);
                    rows.push(UndecidedRow::Folder { group, open });
                    if open {
                        rows.extend(
                            new.files
                                .iter()
                                .map(|row| UndecidedRow::File { row, inside: true }),
                        );
                    }
                }
            }
        }
        for (index, suggested) in self.data.suggested.iter().enumerate() {
            let open = !self.folded.contains(&suggested.folder);
            rows.push(UndecidedRow::Suggested { index, open });
            if open {
                rows.extend(
                    suggested
                        .files
                        .iter()
                        .map(|path| UndecidedRow::SuggestedFile { path }),
                );
            }
        }
        rows
    }

    /// The focused panel's keys, in priority order: only keys that do something.
    pub(crate) fn hints(&self) -> Vec<(&'static str, &'static str)> {
        Vec::new()
    }

    /// Keys that work everywhere outside dialogs.
    pub(crate) fn global_hints(&self) -> Vec<(&'static str, &'static str)> {
        vec![("q", "quit")]
    }

    /// New files in Undecided, and folders suggested.
    pub(crate) fn undecided_counts(&self) -> (usize, usize) {
        let new = self
            .data
            .overview
            .undecided
            .iter()
            .map(|g| g.files.len())
            .sum();
        (new, self.data.suggested.len())
    }
}

#[cfg(test)]
mod tests;
