//! The screen's state, changed only by messages: no terminal and no engine calls here, so every
//! key's effect is a plain unit test.

use std::collections::{BTreeMap, BTreeSet};

use dotlens_core::view::{Suggested, Upstream};
use dotlens_core::{
    ConflictDiff, FileDiff, HomePath, LeftOutEntry, Listing, Overview, RepoState, Row, Theme,
};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Position, Rect};

use crate::dialog::{self, Dialog};
use crate::layout;
use crate::pane;
use crate::theme::Palette;
use crate::tree::Tree;

/// What a cell belongs to.
enum Hit {
    /// A panel, and the row under the pointer if there is one.
    Panel(Panel, Option<usize>),
    Pane,
}

/// What the engine said, loaded before the screen draws.
#[derive(Debug, Clone)]
pub(crate) struct Data {
    pub overview: Overview,
    /// `None` when the branch has no upstream yet.
    pub upstream: Option<Upstream>,
    pub suggested: Vec<Suggested>,
    /// Each listed file's diff, or why it couldn't be read.
    pub diffs: BTreeMap<HomePath, Result<FileDiff, String>>,
    /// Each conflict's two sides since the last sync.
    pub conflicts: BTreeMap<HomePath, Result<ConflictDiff, String>>,
    /// Files a capture of everything would leave out, and why.
    pub held: BTreeMap<HomePath, LeftOutEntry>,
    /// A merge, rebase or other git operation in the data repo stops captures and restores.
    pub repo_state: RepoState,
    pub settings: Settings,
}

/// What the keys list shows about this machine's setup.
#[derive(Debug, Clone)]
pub(crate) struct Settings {
    /// The data repo, as the machine config names it.
    pub repo: String,
    /// The machine config's path, `~/` for home.
    pub config: String,
    pub capture_on_track: bool,
    pub theme: &'static str,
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
    Resize {
        width: u16,
        height: u16,
    },
    /// A left click on a cell.
    Click {
        column: u16,
        row: u16,
    },
    /// The wheel turned over a cell.
    Wheel {
        column: u16,
        row: u16,
        down: bool,
    },
    /// The engine's listing of a folder (home when `None`), or why it couldn't be read.
    Listed {
        dir: Option<HomePath>,
        listing: Result<Listing, String>,
    },
}

/// Engine work the screen needs; `run` does it and answers with a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Request {
    List(Option<HomePath>),
    /// Carry out the plan that was just confirmed.
    Apply,
}

/// Lines the diff moves for `ctrl-d` / `ctrl-u`, and for a turn of the wheel.
const PAGE: usize = 10;
const WHEEL: usize = 3;

#[derive(Debug)]
pub(crate) struct App {
    pub data: Data,
    pub palette: Palette,
    /// The panel whose rows the pane describes; it has the keys unless `diff` does.
    pub focus: Panel,
    /// The pane has the keys.
    pub diff: bool,
    /// The selected row in each panel, by `Panel::index`.
    pub selected: [usize; 4],
    /// The first row shown in each panel.
    pub offset: [usize; 4],
    /// The pane's first line.
    pub diff_scroll: usize,
    /// The screen's size, for scrolling and hit testing.
    pub area: Rect,
    /// Folded folders in Undecided: suggested folders start folded, new-file folders open.
    pub folded: BTreeSet<HomePath>,
    pub notice: Option<Notice>,
    /// A box over the screen; it has the keys while it's open.
    pub dialog: Option<Dialog>,
    /// The home tree, over the panels while it's open.
    pub tree: Option<Tree>,
    requests: Vec<Request>,
    pub quit: bool,
}

impl App {
    pub(crate) fn new(data: Data, theme: Theme) -> App {
        let folded = data.suggested.iter().map(|s| s.folder.clone()).collect();
        let mut app = App {
            data,
            palette: Palette::of(theme),
            focus: Panel::Capture,
            diff: false,
            selected: [0; 4],
            offset: [0; 4],
            diff_scroll: 0,
            area: Rect::new(0, 0, 100, 30),
            folded,
            notice: None,
            dialog: None,
            tree: None,
            requests: Vec::new(),
            quit: false,
        };
        if let Some(panel) = Panel::ALL.into_iter().find(|p| app.len(*p) > 0) {
            app.focus = panel;
        }
        let busy = match app.data.repo_state {
            RepoState::Ready => None,
            RepoState::Merging => Some("in the middle of a merge"),
            RepoState::Rebasing => Some("in the middle of a rebase"),
            RepoState::CherryPicking => Some("in the middle of a cherry-pick"),
            RepoState::Reverting => Some("in the middle of a revert"),
            RepoState::Detached => Some("not on a branch (detached HEAD)"),
        };
        app.notice = busy.map(|busy| Notice {
            kind: NoticeKind::Info,
            text: format!(
                "The data repo is {busy}; finish or abort that with git before capturing or restoring."
            ),
            warning: None,
        });
        app
    }

    pub(crate) fn update(&mut self, msg: Msg) {
        match msg {
            Msg::Key(key) => self.key(key),
            Msg::Resize { width, height } => self.area = Rect::new(0, 0, width, height),
            Msg::Click { column, row } => self.click(column, row),
            Msg::Wheel { column, row, down } => self.wheel(column, row, down),
            Msg::Listed { dir, listing } => self.listed(dir, listing),
        }
        self.settle();
    }

    /// Engine work asked for since the last call.
    pub(crate) fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }

    fn listed(&mut self, dir: Option<HomePath>, listing: Result<Listing, String>) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        match listing {
            Ok(listing) => {
                tree.listings.insert(dir, listing);
            }
            Err(err) => {
                if let Some(dir) = &dir {
                    tree.open.remove(dir);
                }
                self.notice = Some(Notice {
                    kind: NoticeKind::Error,
                    text: err,
                    warning: None,
                });
            }
        }
    }

    fn open_tree(&mut self) {
        self.tree = Some(Tree::default());
        self.notice = None;
        self.requests.push(Request::List(None));
    }

    /// Keys while the tree is open.
    fn tree_key(&mut self, key: KeyEvent) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        let selected = tree
            .selected_row()
            .map(|row| (row.node.path.clone(), row.opens()));
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.dialog = Some(Dialog::Keys { scroll: 0 }),
            KeyCode::Esc => self.tree = None,
            KeyCode::Char('j') | KeyCode::Down => tree.selected += 1,
            KeyCode::Char('k') | KeyCode::Up => tree.selected = tree.selected.saturating_sub(1),
            KeyCode::Char('g') => tree.selected = 0,
            KeyCode::Char('G') => tree.selected = usize::MAX,
            KeyCode::Char('.') => {
                tree.show_hidden = !tree.show_hidden;
                if let Some((path, _)) = &selected {
                    tree.select_path(path);
                }
            }
            KeyCode::Enter => {
                if let Some((path, true)) = selected {
                    if tree.open.contains(&path) {
                        tree.open.remove(&path);
                    } else {
                        self.open_folder(path);
                    }
                }
            }
            KeyCode::Char('l') | KeyCode::Right => {
                if let Some((path, true)) = selected {
                    self.open_folder(path);
                }
            }
            KeyCode::Char('h') | KeyCode::Left => {
                if let Some((path, _)) = selected {
                    if tree.open.contains(&path) {
                        tree.open.remove(&path);
                    } else if let Some(parent) = tree
                        .rows()
                        .iter()
                        .rev()
                        .find(|row| row.node.path.contains(&path))
                        .map(|row| row.node.path.clone())
                    {
                        tree.select_path(&parent);
                    }
                }
            }
            _ => {}
        }
    }

    /// Opens a folder in the tree, asking for its listing the first time.
    fn open_folder(&mut self, path: HomePath) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        if !tree.listings.contains_key(&Some(path.clone())) {
            self.requests.push(Request::List(Some(path.clone())));
        }
        tree.open.insert(path);
    }

    fn tree_click(&mut self, column: u16, row: u16) {
        let Some(areas) = layout::tree(self.area) else {
            return;
        };
        let Some(tree) = &mut self.tree else {
            return;
        };
        if !areas.list.contains(Position::new(column, row)) {
            return;
        }
        let index = tree.offset + (row - areas.list.y) as usize;
        let Some(clicked) = tree
            .rows()
            .get(index)
            .map(|r| (r.node.path.clone(), r.opens()))
        else {
            return;
        };
        if index == tree.selected {
            if let (path, true) = clicked {
                if tree.open.contains(&path) {
                    tree.open.remove(&path);
                } else {
                    self.open_folder(path);
                }
            }
        } else {
            tree.selected = index;
        }
    }

    fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if self.tree.is_some() && self.dialog.is_none() {
            self.tree_key(key);
            return;
        }
        if let Some(dialog) = &mut self.dialog {
            let keys = matches!(dialog, Dialog::Keys { .. });
            let confirm = matches!(dialog, Dialog::Plan(plan) if plan.confirm.is_some());
            let scroll = dialog.scroll_mut();
            match key.code {
                KeyCode::Char('q') => self.quit = true,
                KeyCode::Esc => self.dialog = None,
                KeyCode::Char('?') if keys => self.dialog = None,
                KeyCode::Enter if confirm => {
                    self.dialog = None;
                    self.requests.push(Request::Apply);
                }
                KeyCode::Char('d') if ctrl => *scroll += PAGE,
                KeyCode::Char('u') if ctrl => *scroll = scroll.saturating_sub(PAGE),
                KeyCode::Char('j') | KeyCode::Down => *scroll += 1,
                KeyCode::Char('k') | KeyCode::Up => *scroll = scroll.saturating_sub(1),
                KeyCode::Char('g') => *scroll = 0,
                KeyCode::Char('G') => *scroll = usize::MAX,
                _ => {}
            }
            return;
        }
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.dialog = Some(Dialog::Keys { scroll: 0 }),
            KeyCode::Char('+') => self.open_tree(),
            KeyCode::Char('d') if ctrl => self.scroll_diff(PAGE as isize),
            KeyCode::Char('u') if ctrl => self.scroll_diff(-(PAGE as isize)),
            KeyCode::Char(c @ '1'..='4') => self.focus_panel(Panel::ALL[c as usize - '1' as usize]),
            KeyCode::Char('0') => self.diff = true,
            KeyCode::Tab => self.cycle(1),
            KeyCode::BackTab => self.cycle(-1),
            KeyCode::Char('j') | KeyCode::Down => self.move_by(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_by(-1),
            KeyCode::Char('g') if self.diff => self.diff_scroll = 0,
            KeyCode::Char('G') if self.diff => self.diff_scroll = usize::MAX,
            KeyCode::Char('g') => self.select(self.focus, 0),
            KeyCode::Char('G') => self.select(self.focus, usize::MAX),
            KeyCode::Char('J') => self.scroll_diff(1),
            KeyCode::Char('K') => self.scroll_diff(-1),
            KeyCode::Esc => self.diff = false,
            // On a folder in Undecided, enter folds it; elsewhere it focuses the diff.
            KeyCode::Enter if !self.diff && !self.toggle_fold() => self.diff = true,
            _ => {}
        }
    }

    fn focus_panel(&mut self, panel: Panel) {
        self.focus = panel;
        self.diff = false;
        self.diff_scroll = 0;
    }

    /// Tab order: the four panels, then the pane.
    fn cycle(&mut self, step: isize) {
        let at = if self.diff { 4 } else { self.focus.index() } as isize;
        match (at + step).rem_euclid(5) as usize {
            4 => self.diff = true,
            next => self.focus_panel(Panel::ALL[next]),
        }
    }

    fn move_by(&mut self, step: isize) {
        if self.diff {
            self.scroll_diff(step);
        } else {
            let at = self.selected[self.focus.index()];
            self.select(self.focus, at.saturating_add_signed(step));
        }
    }

    /// Selects a row (clamped by `settle`); another row's diff starts at its top.
    fn select(&mut self, panel: Panel, row: usize) {
        let row = row.min(self.len(panel).saturating_sub(1));
        if self.selected[panel.index()] != row {
            self.selected[panel.index()] = row;
            if panel == self.focus {
                self.diff_scroll = 0;
            }
        }
    }

    fn scroll_diff(&mut self, step: isize) {
        self.diff_scroll = self.diff_scroll.saturating_add_signed(step);
    }

    /// Folds or opens the selected row when it's a folder in Undecided; false otherwise.
    fn toggle_fold(&mut self) -> bool {
        if self.focus != Panel::Undecided {
            return false;
        }
        let folder = match self.undecided_rows().get(self.selected[3]) {
            Some(UndecidedRow::Folder { group, .. }) => self.data.overview.undecided[*group]
                .folder
                .clone()
                .expect("a folder group"),
            Some(UndecidedRow::Suggested { index, .. }) => {
                self.data.suggested[*index].folder.clone()
            }
            _ => return false,
        };
        if !self.folded.remove(&folder) {
            self.folded.insert(folder);
        }
        true
    }

    /// What's under a cell: a panel and the row there (if any), or the pane.
    fn hit(&self, column: u16, row: u16) -> Option<Hit> {
        let areas = layout::areas(self, self.area)?;
        let inside = |rect: Rect| rect.contains(Position::new(column, row));
        if inside(areas.pane) {
            return Some(Hit::Pane);
        }
        let (panel, rect) = Panel::ALL
            .into_iter()
            .zip(areas.panels)
            .find(|(_, rect)| inside(*rect))?;
        let inner = layout::inner(rect);
        let index = (inside(inner))
            .then(|| self.offset[panel.index()] + (row - inner.y) as usize)
            .filter(|index| *index < self.len(panel));
        Some(Hit::Panel(panel, index))
    }

    fn click(&mut self, column: u16, row: u16) {
        if self.dialog.is_some() {
            if !self.in_dialog(column, row) {
                self.dialog = None;
            }
            return;
        }
        if self.tree.is_some() {
            self.tree_click(column, row);
            return;
        }
        match self.hit(column, row) {
            Some(Hit::Pane) => self.diff = true,
            Some(Hit::Panel(panel, index)) => {
                let again = self.focus == panel && !self.diff;
                self.focus_panel(panel);
                if let Some(index) = index {
                    if again && self.selected[panel.index()] == index {
                        self.toggle_fold();
                    }
                    self.select(panel, index);
                }
            }
            None => {}
        }
    }

    fn in_dialog(&self, column: u16, row: u16) -> bool {
        dialog::place(self, self.area)
            .is_some_and(|place| place.frame.contains(Position::new(column, row)))
    }

    fn wheel(&mut self, column: u16, row: u16, down: bool) {
        let step = if down { 1 } else { -1 };
        if let Some(dialog) = &mut self.dialog {
            let scroll = dialog.scroll_mut();
            if down {
                *scroll += 2;
            } else {
                *scroll = scroll.saturating_sub(2);
            }
            return;
        }
        if let Some(tree) = &mut self.tree {
            tree.selected = tree.selected.saturating_add_signed(step);
            return;
        }
        match self.hit(column, row) {
            Some(Hit::Pane) => self.scroll_diff(step * WHEEL as isize),
            Some(Hit::Panel(panel, _)) => {
                let at = self.selected[panel.index()];
                self.select(panel, at.saturating_add_signed(step));
            }
            None => {}
        }
    }

    /// After any message: selections within their panels, each panel scrolled so its selection
    /// shows (moving as little as it can), the diff within its lines.
    fn settle(&mut self) {
        for panel in Panel::ALL {
            let i = panel.index();
            self.selected[i] = self.selected[i].min(self.len(panel).saturating_sub(1));
            let visible = self.visible_rows(panel).max(1);
            let selected = self.selected[i];
            if selected < self.offset[i] {
                self.offset[i] = selected;
            } else if selected >= self.offset[i] + visible {
                self.offset[i] = selected + 1 - visible;
            }
            self.offset[i] = self.offset[i].min(self.len(panel).saturating_sub(visible));
        }
        let pane = layout::areas(self, self.area)
            .map_or(Rect::default(), |areas| layout::pane_text(areas.pane));
        let lines = pane::lines(self, pane.width).1.len();
        let visible = pane.height as usize;
        self.diff_scroll = self.diff_scroll.min(lines.saturating_sub(visible));
        if let (Some(tree), Some(areas)) = (&mut self.tree, layout::tree(self.area)) {
            let len = tree.rows().len();
            let visible = (areas.list.height as usize).max(1);
            tree.selected = tree.selected.min(len.saturating_sub(1));
            if tree.selected < tree.offset {
                tree.offset = tree.selected;
            } else if tree.selected >= tree.offset + visible {
                tree.offset = tree.selected + 1 - visible;
            }
            tree.offset = tree.offset.min(len.saturating_sub(visible));
        }
        if let Some(place) = dialog::place(self, self.area) {
            let lines = dialog::lines(self, place.body.width).len();
            if let Some(dialog) = &mut self.dialog {
                let scroll = dialog.scroll_mut();
                *scroll = (*scroll).min(lines.saturating_sub(place.body.height as usize));
            }
        }
    }

    /// How many of the panel's rows fit in it now.
    pub(crate) fn visible_rows(&self, panel: Panel) -> usize {
        layout::areas(self, self.area).map_or(0, |areas| {
            layout::inner(areas.panels[panel.index()]).height as usize
        })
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
    pub(crate) fn hints(&self) -> Vec<(&'static str, String)> {
        // A plan's enter names what it does ("restore 2 files"); every other hint is fixed.
        if let Some(Dialog::Plan(plan)) = &self.dialog
            && let Some(confirm) = &plan.confirm
        {
            return vec![
                ("enter", confirm.label.clone()),
                ("esc", "cancel".into()),
                ("j/k", "scroll".into()),
            ];
        }
        self.fixed_hints()
            .into_iter()
            .map(|(key, what)| (key, what.to_string()))
            .collect()
    }

    fn fixed_hints(&self) -> Vec<(&'static str, &'static str)> {
        match &self.dialog {
            Some(Dialog::Keys { .. }) => return vec![("j/k", "scroll"), ("esc", "close")],
            Some(Dialog::Plan(_)) => return vec![("esc", "close"), ("j/k", "scroll")],
            None => {}
        }
        if let Some(tree) = &self.tree {
            let dot = if tree.show_hidden {
                "hide hidden"
            } else {
                "show hidden"
            };
            let mut hints = Vec::new();
            if let Some(row) = tree.selected_row().filter(|row| row.opens()) {
                let open = tree.open.contains(&row.node.path);
                hints.push(("enter", if open { "close" } else { "open" }));
            }
            hints.extend([(".", dot), ("esc", "back")]);
            return hints;
        }
        if self.diff {
            return vec![
                ("j/k", "scroll"),
                ("ctrl-d/u", "page"),
                ("esc", "back to the list"),
            ];
        }
        if self.len(self.focus) == 0 {
            return Vec::new();
        }
        let selected = self.selected[self.focus.index()];
        let enter = match (self.focus, self.undecided_rows().get(selected)) {
            (
                Panel::Undecided,
                Some(UndecidedRow::Folder { open, .. } | UndecidedRow::Suggested { open, .. }),
            ) => {
                if *open {
                    "hide files"
                } else {
                    "show files"
                }
            }
            _ => "view diff",
        };
        vec![("enter", enter)]
    }

    /// Keys that work everywhere outside dialogs.
    pub(crate) fn global_hints(&self) -> Vec<(&'static str, &'static str)> {
        if self.dialog.is_some() {
            return Vec::new();
        }
        if self.tree.is_some() {
            return vec![("?", "keys, setup"), ("q", "quit")];
        }
        vec![
            ("1-4", "panels"),
            ("tab", "next"),
            ("?", "keys, setup"),
            ("q", "quit"),
            // Last, so a narrow row drops it before help and quit; ? lists it.
            ("+", "track more"),
        ]
    }

    /// A file new in a tracked folder, not captured yet.
    pub(crate) fn is_new(&self, path: &HomePath) -> bool {
        let overview = &self.data.overview;
        overview
            .undecided
            .iter()
            .flat_map(|group| &group.files)
            .chain(&overview.capture)
            .any(|row| row.file.path == *path && row.file.state == dotlens_core::State::Untracked)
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
pub(crate) mod tests;
