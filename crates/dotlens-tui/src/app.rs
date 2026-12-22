//! The screen's state, changed only by messages: no terminal and no engine calls here, so every
//! key's effect is a plain unit test.

use std::collections::{BTreeMap, BTreeSet};

use dotlens_core::view::{Choice, ChoiceSummary, Choices, Mark, Suggested, Upstream};
use dotlens_core::{
    Action, BackupKind, CaptureView, CommitInfo, ConflictDiff, FileDiff, Found, HomePath, Inside,
    LeftOutEntry, Listing, Membership, MergeView, Node, NodeStatus, Outcome, Overview, PathChoices,
    Pick, Preview, ProfileName, PushView, RepoState, RestoreView, Row, SearchEnd, State, Theme,
    TooLarge, TrackWarning, UndoView,
};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Position, Rect};

use crate::dialog::{self, Dialog, Then};
use crate::layout;
use crate::pane;
use crate::plans::{self, CaptureKind};
use crate::theme::Palette;
use crate::tree::{CameFrom, Filter, Tree, TreeChoice, Unlisted};

/// A listed file as the screen shows it, to tell what a refresh changed.
#[derive(Debug, PartialEq)]
struct Shown {
    state: State,
    diff: Option<Result<FileDiff, String>>,
    conflict: Option<Result<ConflictDiff, String>>,
}

/// Why everything was read again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    /// A write the person confirmed.
    Write,
    /// A push or pull fetched: the header's counts.
    Fetch,
    /// Files changed on disk, or `R`.
    Refresh,
}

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
    /// A merge, rebase or other git operation in the data repo stops captures and applies.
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
    Apply,
    Conflicts,
    Undecided,
}

impl Panel {
    pub(crate) const ALL: [Panel; 4] = [
        Panel::Capture,
        Panel::Apply,
        Panel::Conflicts,
        Panel::Undecided,
    ];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Panel::Capture => "Capture",
            Panel::Apply => "Apply",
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
        listing: Result<Listing, Unlisted>,
    },
    /// What a folder holds, for its details.
    Looked {
        path: HomePath,
        inside: Result<Inside, String>,
    },
    /// What saving the tree's choices does to each path asked about, or why they can't be saved.
    Weighed {
        choices: PathChoices,
        outcomes: Result<Vec<(HomePath, Option<Outcome>)>, String>,
    },
    /// Matches a search found in one more folder.
    Found {
        generation: u64,
        found: Found,
    },
    /// What a file holds, or why it couldn't be read.
    Previewed {
        path: HomePath,
        preview: Result<Preview, String>,
    },
    /// A search is done: how it ended, or why it couldn't start.
    Searched {
        generation: u64,
        end: Result<SearchEnd, String>,
    },
    /// What a write will do, or why it can't be planned.
    Planned(Result<Box<Planned>, String>),
    /// A plan was applied, or failed: what happened, and everything read again (`None` when the
    /// reread failed too).
    Applied {
        data: Option<Box<Data>>,
        notice: Notice,
    },
    /// Everything read again outside a write: after a fetch, a change on disk, or `R`.
    Reloaded(Box<Data>, Reason),
    /// Files that can change what status shows changed on disk, and the disk is quiet again.
    Changed,
    /// Something to say that changed nothing.
    Notice(Notice),
    /// The notice has been up long enough.
    ClearNotice,
    /// A fetch of the remote started, away from the screen.
    Fetching,
    /// The fetch finished: everything read again, or why it couldn't check.
    Fetched(Result<Box<Data>, String>),
    /// An answer that changes nothing.
    Nothing,
    /// The backups an undo can put back, newest first.
    Backups(Result<Vec<Backup>, String>),
}

/// An apply's or merge's backup, as the undo list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Backup {
    pub id: String,
    pub kind: BackupKind,
    /// "today 14:32".
    pub at: String,
    pub files: Vec<HomePath>,
}

/// A plan the engine made, for the screen to show.
#[derive(Debug)]
pub(crate) enum Planned {
    Capture(CaptureView, CaptureKind),
    Apply(RestoreView),
    Merge {
        view: MergeView,
        /// The version both machines last agreed on is gone, so git compared only the two.
        lost_base: bool,
        /// The result came from the merge tool, just closed.
        from_tool: bool,
    },
    /// Undecided's choices, planned as one commit.
    Choices {
        view: CaptureView,
        /// The paths tracked, folders or files.
        tracks: Vec<HomePath>,
        warnings: Vec<TrackWarning>,
        /// Files chosen, to track or to ignore.
        chosen: usize,
        capture_on_track: bool,
    },
    /// What undoing a backup puts back; `at` is when it was made, as people read it.
    Undo {
        view: UndoView,
        at: String,
    },
    /// What a push sends; `times` are its commits' times as people read them, `shown` names
    /// repo paths as this machine's files.
    Push {
        view: PushView,
        times: Vec<String>,
        shown: BTreeMap<String, String>,
        /// The commits it's behind, with their times: they come in first.
        incoming: Vec<(CommitInfo, String)>,
    },
    /// A pull stopped: this machine and the remote both have commits the other doesn't.
    Diverged {
        ahead: usize,
        behind: usize,
        incoming: Vec<(CommitInfo, String)>,
        shown: BTreeMap<String, String>,
    },
    /// Git couldn't merge the file on its own: ask before opening the merge tool.
    AskTool {
        path: HomePath,
        repo_path: String,
        /// The configured `merge.tool`; `None` when git picks one itself.
        tool: Option<String>,
    },
}

/// A write the screen asks the engine to plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Write {
    pub kind: WriteKind,
    pub picks: Vec<Pick>,
    /// Paths to track, each in its profile; `None` lets the engine pick: the profile of the
    /// tracked folder around it, else this machine's first (choices only).
    pub tracks: Vec<(HomePath, Option<ProfileName>)>,
    /// Paths to ignore from now on (choices only).
    pub ignores: Vec<HomePath>,
    /// Entries to stop tracking (choices only).
    pub untracks: Vec<HomePath>,
    /// Files chosen to track, to ignore, and entries to stop tracking, for the notice (choices
    /// only).
    pub chosen: (usize, usize, usize),
    /// Choices made, for the confirm label (choices only).
    pub count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteKind {
    Capture,
    /// Write the data repo's version here, after a backup.
    Apply,
    /// This machine's version over an incoming change: a capture.
    KeepMine,
    /// Undecided's choices: tracks, captures and ignores in one commit.
    Choices,
}

/// Engine work the screen needs; `run` does it and answers with a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Request {
    List(Option<HomePath>),
    /// Search below a folder (home when `None`) for paths holding each of the query's words.
    Search {
        generation: u64,
        from: Option<HomePath>,
        query: String,
        show_hidden: bool,
    },
    /// Stop the search running, if one is.
    StopSearch,
    /// What a file holds, for the pane and the viewer.
    Preview(HomePath),
    /// What a folder holds, for its details.
    Look(HomePath),
    /// What saving `choices` does to each of `nodes`.
    Weigh {
        choices: PathChoices,
        nodes: Vec<Node>,
    },
    Plan(Write),
    /// Merge a conflict with git alone; a plan if git can, else the question about the tool.
    Merge(String),
    /// Merge a conflict in the merge tool, which takes the terminal until it closes. `banner`
    /// is printed above it: which side is which.
    MergeTool {
        repo_path: String,
        banner: String,
    },
    /// The backups an undo can put back.
    Backups,
    /// What undoing this backup puts back.
    PlanUndo(String),
    /// What a push sends, after a fetch and a secret scan.
    PlanPush,
    /// Fetch and fast-forward; nothing to confirm, since it writes only the data repo.
    Pull,
    /// Put this machine's commits after the remote's, confirmed from the Pull dialog or the
    /// push plan; `push` plans the push again once it's done.
    PullRebase {
        push: bool,
    },
    /// Read everything again, for a change on disk.
    Reload,
    /// Fetch the remote in the background, so the header's counts are current.
    Fetch,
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
    /// Rows marked for the panel's action, by `Panel::index`: Capture and Apply only.
    pub marked: [BTreeSet<HomePath>; 4],
    /// Undecided's choices per file, until saved.
    pub choices: Choices,
    /// The pane's first line.
    pub diff_scroll: usize,
    /// The screen's size, for scrolling and hit testing.
    pub area: Rect,
    /// Folded folders in Undecided: suggested folders start folded, new-file folders open.
    pub folded: BTreeSet<HomePath>,
    pub notice: Option<Notice>,
    /// A box over the screen; it has the keys while it's open.
    pub dialog: Option<Dialog>,
    /// The dialog `esc` returns to from the open one: the undo list under its preview.
    back: Option<Dialog>,
    /// The home tree, over the panels while it's open.
    pub tree: Option<Tree>,
    /// Files changed on disk while a dialog was open: read again once it closes.
    stale: bool,
    /// `R` asked for the next refresh, so it says something even when nothing changed.
    asked: bool,
    /// A fetch of the remote is running: the header says it's checking.
    pub fetching: bool,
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
            marked: Default::default(),
            choices: Choices::new(),
            diff_scroll: 0,
            area: Rect::new(0, 0, 100, 30),
            folded,
            notice: None,
            dialog: None,
            back: None,
            tree: None,
            stale: false,
            asked: false,
            fetching: false,
            requests: Vec::new(),
            quit: false,
        };
        if let Some(panel) = Panel::ALL.into_iter().find(|p| app.len(*p) > 0) {
            app.focus = panel;
        }
        let state = app.data.repo_state;
        let busy = (state != RepoState::Ready).then(|| state.doing());
        app.notice = busy.map(|busy| Notice {
            kind: NoticeKind::Info,
            text: format!(
                "The data repo is {busy}; finish or abort that with git before capturing or applying."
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
            Msg::Found { generation, found } => {
                if let Some(tree) = &mut self.tree
                    && tree
                        .filter
                        .as_ref()
                        .is_some_and(|f| f.generation == generation)
                {
                    tree.add_found(found.nodes, found.left_out);
                }
            }
            Msg::Searched { generation, end } => self.searched(generation, end),
            Msg::Previewed { path, preview } => self.previewed(path, preview),
            Msg::Looked { path, inside } => {
                if let Some(tree) = &mut self.tree {
                    tree.reading.remove(&path);
                    // One that can't be read says so when it's gone into.
                    tree.insides.insert(path, inside.ok());
                }
            }
            Msg::Weighed { choices, outcomes } => self.weighed(&choices, outcomes),
            Msg::Planned(planned) => self.planned(planned),
            Msg::Applied { data, notice } => {
                // A save took the tree's choices with it.
                if notice.kind == NoticeKind::Done
                    && let Some(tree) = &mut self.tree
                {
                    tree.unchoose_all();
                }
                self.notice = Some(notice);
                if let Some(data) = data {
                    self.reload(*data, Reason::Write);
                }
            }
            Msg::Reloaded(data, reason) => self.reload(*data, reason),
            // Never under a dialog: a plan on screen stays as it was shown.
            Msg::Changed => self.stale = true,
            Msg::Notice(notice) => self.notice = Some(notice),
            Msg::ClearNotice => self.notice = None,
            Msg::Fetching => self.fetching = true,
            Msg::Fetched(fetched) => {
                self.fetching = false;
                match fetched {
                    Ok(data) => self.reload(*data, Reason::Fetch),
                    Err(_) => {
                        self.info("Couldn't reach the remote: the counts are from the last check.")
                    }
                }
            }
            Msg::Nothing => {}
            Msg::Backups(backups) => self.backups(backups),
        }
        self.box_long_error();
        if self.stale && self.dialog.is_none() {
            self.stale = false;
            self.requests.push(Request::Reload);
        }
        self.settle();
        self.read_selected();
        self.weigh_shown();
    }

    /// Asks for what the tree's selected file or folder holds, for the pane, unless it's read
    /// already.
    fn read_selected(&mut self) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        let Some(row) = tree.selected_row() else {
            return;
        };
        let path = row.node.path.clone();
        let (read, request) = if row.opens() {
            (
                tree.insides.contains_key(&path),
                Request::Look(path.clone()),
            )
        } else if row.readable() {
            (
                tree.previews.contains_key(&path),
                Request::Preview(path.clone()),
            )
        } else {
            return;
        };
        if !read && tree.reading.insert(path) {
            self.requests.push(request);
        }
    }

    /// Asks what saving the tree's choices does to the rows on screen and to what the details
    /// list, for those not known yet.
    fn weigh_shown(&mut self) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        if tree.marks.is_empty() {
            return;
        }
        let height = layout::tree(self.area).map_or(0, |areas| areas.list.height as usize);
        let rows = tree.rows();
        let selected = tree.selected_row().map(|row| row.node.path.clone());
        let inside = selected
            .and_then(|path| tree.insides.get(&path))
            .and_then(Option::as_ref);
        let nodes: Vec<Node> = rows
            .iter()
            .skip(tree.offset)
            .take(height)
            .map(|row| row.node)
            .chain(inside.iter().flat_map(|inside| &inside.nodes))
            .filter(|node| !tree.outcomes.contains_key(&node.path))
            .cloned()
            .collect();
        if nodes.is_empty() {
            return;
        }
        // Until the answer comes, nothing is known to change, and nothing is asked twice.
        for node in &nodes {
            tree.outcomes.insert(node.path.clone(), None);
        }
        self.requests.push(Request::Weigh {
            choices: tree.choices(),
            nodes,
        });
    }

    fn weighed(
        &mut self,
        choices: &PathChoices,
        outcomes: Result<Vec<(HomePath, Option<Outcome>)>, String>,
    ) {
        let Some(tree) = self.tree.as_mut().filter(|tree| tree.choices() == *choices) else {
            return;
        };
        match outcomes {
            Ok(outcomes) => tree.outcomes.extend(outcomes),
            // Saving would say the same.
            Err(err) => {
                self.notice = Some(Notice {
                    kind: NoticeKind::Error,
                    text: err,
                    warning: None,
                });
            }
        }
    }

    fn previewed(&mut self, path: HomePath, preview: Result<Preview, String>) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        tree.reading.remove(&path);
        tree.previews.insert(path.clone(), preview);
        if tree.view_when_read.as_ref() == Some(&path) {
            tree.view_when_read = None;
            self.view(path);
        }
    }

    /// Opens the viewer on a file over the tree: read-only, `esc` comes back as it was.
    fn view(&mut self, path: HomePath) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        let Some(preview) = tree.previews.get(&path) else {
            tree.view_when_read = Some(path);
            return;
        };
        self.dialog = Some(Dialog::View(dialog::viewer(&self.palette, &path, preview)));
    }

    /// An error that doesn't fit the notice line (a list, or a long git message) opens in a
    /// box, over whatever was open; esc goes back to that.
    fn box_long_error(&mut self) {
        let Some(notice) = &self.notice else {
            return;
        };
        // The line leaves a cell each side and starts with the glyph.
        let room = self.area.width.saturating_sub(4) as usize;
        let fits = !notice.text.contains('\n') && notice.text.chars().count() <= room;
        if notice.kind != NoticeKind::Error || fits {
            return;
        }
        let text = self.notice.take().map(|n| n.text).unwrap_or_default();
        if let Some(under) = self.dialog.take() {
            self.back = Some(under);
        }
        self.dialog = Some(Dialog::Plan(plans::error(&self.palette, &text)));
    }

    fn planned(&mut self, planned: Result<Box<Planned>, String>) {
        let machine = self.data.overview.header.machine.to_string();
        let planned = planned.map(|planned| *planned);
        // Only the undo preview goes back to where it came from (the list).
        if !matches!(planned, Ok(Planned::Undo { .. })) {
            if planned.is_err() {
                self.dialog = self.back.take();
            }
            self.back = None;
        }
        match planned {
            Ok(Planned::Capture(view, kind)) => {
                let repo = &self.data.settings.repo;
                let plan = plans::capture(&self.palette, &view, kind, &machine, repo);
                self.dialog = Some(Dialog::Plan(plan));
            }
            Ok(Planned::Apply(view)) => {
                self.dialog = Some(Dialog::Plan(plans::apply(&self.palette, &view)));
            }
            Ok(Planned::Merge {
                view,
                lost_base,
                from_tool,
            }) => {
                let repo = &self.data.settings.repo;
                let plan = plans::merge(&self.palette, &view, &machine, lost_base, repo);
                self.dialog = Some(Dialog::Plan(plan));
                if from_tool {
                    self.notice = Some(Notice {
                        kind: NoticeKind::Info,
                        text: "Back from the merge tool: review the result, then confirm.".into(),
                        warning: None,
                    });
                }
            }
            Ok(Planned::Choices {
                view,
                tracks,
                warnings,
                chosen,
                capture_on_track,
            }) => {
                let plan = plans::choices(
                    &self.palette,
                    &view,
                    &tracks,
                    &warnings,
                    chosen,
                    capture_on_track,
                    plans::Here {
                        machine: &machine,
                        repo: &self.data.settings.repo,
                    },
                );
                self.dialog = Some(Dialog::Plan(plan));
            }
            Ok(Planned::Undo { view, at }) => {
                self.dialog = Some(Dialog::Plan(plans::undo(
                    &self.palette,
                    &view,
                    &at,
                    &machine,
                )));
            }
            Ok(Planned::Push {
                view,
                times,
                shown,
                incoming,
            }) => {
                let plan = plans::push(
                    &self.palette,
                    plans::Sync {
                        incoming: &incoming,
                        shown: &shown,
                        machine: &machine,
                        repo: &self.data.settings.repo,
                    },
                    &view,
                    &times,
                );
                self.dialog = Some(Dialog::Plan(plan));
            }
            Ok(Planned::Diverged {
                ahead,
                behind,
                incoming,
                shown,
            }) => {
                let plan = plans::diverged(
                    &self.palette,
                    plans::Sync {
                        incoming: &incoming,
                        shown: &shown,
                        machine: &machine,
                        repo: &self.data.settings.repo,
                    },
                    ahead,
                    behind,
                );
                self.dialog = Some(Dialog::Plan(plan));
            }
            Ok(Planned::AskTool {
                path,
                repo_path,
                tool,
            }) => {
                let other = self
                    .rows(Panel::Conflicts)
                    .iter()
                    .find(|row| row.file.repo_path == repo_path)
                    .and_then(|row| row.file.changed_by.clone());
                let banner = format!(
                    "LOCAL = {machine} (this machine) · REMOTE = {} · BASE = the version both last agreed on",
                    other.as_deref().unwrap_or("the data repo")
                );
                let plan =
                    plans::ask_tool(&self.palette, &path, tool.as_deref(), repo_path, banner);
                self.dialog = Some(Dialog::Plan(plan));
            }
            Err(err) => {
                self.notice = Some(Notice {
                    kind: NoticeKind::Error,
                    text: err,
                    warning: None,
                });
            }
        }
    }

    fn backups(&mut self, backups: Result<Vec<Backup>, String>) {
        match backups {
            Ok(backups) if backups.is_empty() => {
                self.notice = Some(Notice {
                    kind: NoticeKind::Info,
                    text: "No backups yet: an apply or merge makes one.".into(),
                    warning: None,
                });
            }
            Ok(backups) => {
                self.dialog = Some(Dialog::Undo {
                    backups,
                    selected: 0,
                    scroll: 0,
                });
            }
            Err(err) => {
                self.notice = Some(Notice {
                    kind: NoticeKind::Error,
                    text: err,
                    warning: None,
                });
            }
        }
    }

    /// The panels as they are now: marks kept on rows still there, each panel's selection kept
    /// on its row, and focus moved on from a panel that emptied. After a write the cursor also
    /// moves off any deletion and the diff goes back to its top.
    fn reload(&mut self, data: Data, reason: Reason) {
        let keys = Panel::ALL.map(|panel| self.row_key(panel, self.selected[panel.index()]));
        let before = self.waiting();
        self.data = data;
        if reason == Reason::Refresh {
            self.say_changed(&before);
        }
        for panel in Panel::ALL {
            let Some(key) = &keys[panel.index()] else {
                continue;
            };
            if let Some(at) =
                (0..self.len(panel)).find(|i| self.row_key(panel, *i).as_ref() == Some(key))
            {
                self.selected[panel.index()] = at;
            }
        }
        for panel in Panel::ALL {
            let paths: BTreeSet<HomePath> = self
                .rows(panel)
                .iter()
                .map(|row| row.file.path.clone())
                .collect();
            self.marked[panel.index()].retain(|path| paths.contains(path));
        }
        // Choices stay on files still waiting for one.
        let waiting: BTreeSet<HomePath> = self.undecided_files().into_iter().collect();
        self.choices.retain(|path, _| waiting.contains(path));
        // The tree reads its folders again: their statuses may have changed.
        if let Some(tree) = &mut self.tree {
            tree.reselect = tree.selected_row().map(|row| row.node.path.clone());
            let mut dirs: BTreeSet<Option<HomePath>> = tree.listings.keys().cloned().collect();
            dirs.extend(tree.unreadable.keys().cloned());
            tree.listings.clear();
            tree.unreadable.clear();
            // Files may have changed too: read again when shown.
            tree.previews.clear();
            tree.insides.clear();
            tree.outcomes.clear();
            tree.reading.clear();
            self.requests.extend(dirs.into_iter().map(Request::List));
        }
        // The filter's matches may have changed too.
        self.search();
        if reason == Reason::Write {
            self.off_deletions(self.focus);
            self.diff_scroll = 0;
        }
        if !self.diff
            && self.len(self.focus) == 0
            && let Some(next) = Panel::ALL.into_iter().find(|p| self.len(*p) > 0)
        {
            self.focus_panel(next);
        }
    }

    /// `R`: read everything again, and say what changed even if nothing did; then check the
    /// remote.
    fn refresh(&mut self) {
        self.asked = true;
        self.requests.push(Request::Reload);
        self.fetch();
    }

    /// Check the remote in the background: when the view opens, and on `R`.
    pub(crate) fn fetch(&mut self) {
        self.requests.push(Request::Fetch);
    }

    /// Every file a panel lists, with its state and what its diff shows.
    fn waiting(&self) -> BTreeMap<HomePath, Shown> {
        let overview = &self.data.overview;
        overview
            .capture
            .iter()
            .chain(&overview.restore)
            .chain(&overview.conflicts)
            .chain(overview.undecided.iter().flat_map(|group| &group.files))
            .map(|row| {
                let path = &row.file.path;
                let shown = Shown {
                    state: row.file.state,
                    diff: self.data.diffs.get(path).cloned(),
                    conflict: self.data.conflicts.get(path).cloned(),
                };
                (path.clone(), shown)
            })
            .collect()
    }

    /// After a refresh: the files that came into a panel, left one, or changed state in one.
    /// A refresh that changed nothing on screen keeps the last notice (the refresh a write's
    /// own files cause, right after it), unless `R` asked.
    fn say_changed(&mut self, before: &BTreeMap<HomePath, Shown>) {
        let after = self.waiting();
        let changed: BTreeSet<&HomePath> = before
            .keys()
            .chain(after.keys())
            .filter(|path| before.get(*path) != after.get(*path))
            .collect();
        let what = match changed.iter().collect::<Vec<_>>().as_slice() {
            [] => None,
            [one] => Some(format!("{one} changed")),
            all => Some(format!("{} files changed", all.len())),
        };
        let text = match (std::mem::take(&mut self.asked), what) {
            (true, None) => "Refreshed: nothing changed.".to_string(),
            (true, Some(what)) => format!("Refreshed: {what}."),
            (false, Some(what)) => format!("{what} (live refresh)."),
            (false, None) => return,
        };
        self.info(&text);
    }

    /// What a panel's row stands for, to find it again after a reload: a file's or a folder's
    /// path.
    fn row_key(&self, panel: Panel, index: usize) -> Option<HomePath> {
        if panel != Panel::Undecided {
            return self.rows(panel).get(index).map(|row| row.file.path.clone());
        }
        Some(match self.undecided_rows().get(index)? {
            UndecidedRow::File { row, .. } => row.file.path.clone(),
            UndecidedRow::Folder { group, .. } => {
                self.data.overview.undecided[*group].folder.clone()?
            }
            UndecidedRow::Suggested { index, .. } => self.data.suggested[*index].folder.clone(),
            UndecidedRow::SuggestedFile { path } => (*path).clone(),
        })
    }

    /// Moves the panel's selection to the nearest row that isn't a deletion, when it's on one.
    fn off_deletions(&mut self, panel: Panel) {
        let rows = self.rows(panel);
        if rows.is_empty() {
            return;
        }
        let at = self.selected[panel.index()].min(rows.len() - 1);
        let deletes = |row: &Row| deletes(panel, row);
        if !deletes(&rows[at]) {
            return;
        }
        if let Some(safe) = (0..rows.len())
            .filter(|i| !deletes(&rows[*i]))
            .min_by_key(|i| (i.abs_diff(at), *i))
        {
            self.selected[panel.index()] = safe;
        }
    }

    /// Engine work asked for since the last call.
    pub(crate) fn take_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.requests)
    }

    fn listed(&mut self, dir: Option<HomePath>, listing: Result<Listing, Unlisted>) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        match listing {
            Ok(listing) => {
                // Its rows are shown: the folder in view, with no filter's matches over it.
                let shown = dir == tree.zoom && !tree.filter.as_ref().is_some_and(Filter::active);
                tree.listings.insert(dir, listing);
                if let Some(path) = tree.reselect.clone().filter(|_| shown) {
                    let before = tree.selected;
                    tree.select_path(&path);
                    if tree.rows().get(tree.selected).map(|r| &r.node.path) == Some(&path) {
                        tree.reselect = None;
                    } else {
                        tree.selected = before;
                    }
                }
            }
            // The list says so, in place of its rows.
            Err(Unlisted::Unreadable(why)) => {
                tree.unreadable.insert(dir, why);
            }
            Err(Unlisted::Failed(err)) => {
                // The folder shown can't be listed: up onto it, reading that folder if it must;
                // a filter searches from there.
                if let Some(left) = dir.filter(|dir| tree.zoom.as_ref() == Some(dir)) {
                    tree.came_from = None;
                    self.show_folder(left.parent(), Some(left));
                    if self.tree.as_ref().is_some_and(|tree| tree.filter.is_some()) {
                        self.search();
                    }
                }
                self.notice = Some(Notice {
                    kind: NoticeKind::Error,
                    text: err,
                    warning: None,
                });
            }
        }
    }

    fn searched(&mut self, generation: u64, end: Result<SearchEnd, String>) {
        let Some(filter) = self
            .tree
            .as_mut()
            .and_then(|tree| tree.filter.as_mut())
            .filter(|f| f.generation == generation)
        else {
            return;
        };
        filter.searching = false;
        if filter.replace {
            // Nothing matched this time.
            filter.found.clear();
            filter.left_out = 0;
            filter.replace = false;
        }
        match end {
            Ok(end) => filter.capped = end.capped,
            Err(err) => {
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
        if tree.typing() {
            self.filter_key(key);
            return;
        }
        let selected = tree
            .selected_row()
            .map(|row| (row.node.path.clone(), row.opens()));
        let readable = tree
            .selected_row()
            .filter(|row| row.readable())
            .map(|row| row.node.path.clone());
        // Moving on means the row to select after a save no longer matters.
        tree.reselect = None;
        match key.code {
            KeyCode::Char('q') => self.ask_quit(),
            KeyCode::Char('?') => self.dialog = Some(Dialog::Keys { scroll: 0 }),
            KeyCode::Char('u') => self.requests.push(Request::Backups),
            KeyCode::Char('P') => self.requests.push(Request::PlanPush),
            KeyCode::Char('p') => self.requests.push(Request::Pull),
            KeyCode::Char('R') => self.refresh(),
            KeyCode::Char(' ') => self.tree_choose(None),
            KeyCode::Char('t') => self.tree_choose(Some(TreeChoice::Track)),
            KeyCode::Char('i') => self.tree_choose(Some(TreeChoice::Ignore)),
            KeyCode::Char('s') => self.save(),
            KeyCode::Char('d') => self.ask_discard(),
            KeyCode::Char('/') => {
                let before = selected.map(|(path, _)| path);
                match &mut tree.filter {
                    Some(filter) => {
                        filter.typing = true;
                        filter.cursor = filter.query.chars().count();
                        filter.kept = Some((filter.query.clone(), before));
                    }
                    None => {
                        tree.came_from = None;
                        tree.filter = Some(Filter::new(before));
                    }
                }
            }
            KeyCode::Esc => self.tree_back(),
            // Back out of a folder; at home and in a search's results there's none, and only
            // `esc` leaves those.
            KeyCode::Char('h') | KeyCode::Left | KeyCode::Backspace => {
                if tree.filter.is_none() && tree.zoom.is_some() {
                    self.tree_back();
                }
            }
            KeyCode::Char('j') | KeyCode::Down => tree.selected += 1,
            KeyCode::Char('k') | KeyCode::Up => {
                if tree.selected == 0
                    && let Some(filter) = tree.filter.as_mut().filter(|f| f.active())
                {
                    filter.typing = true;
                    filter.cursor = filter.query.chars().count();
                } else {
                    tree.selected = tree.selected.saturating_sub(1);
                }
            }
            KeyCode::Char('g') => tree.selected = 0,
            KeyCode::Char('G') => tree.selected = usize::MAX,
            KeyCode::Char('.') => {
                if tree.filter.as_ref().is_some_and(Filter::active) {
                    tree.show_hidden = !tree.show_hidden;
                    tree.reselect = selected.map(|(path, _)| path);
                    self.search();
                } else {
                    tree.toggle_hidden();
                }
            }
            KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right => {
                if let Some((path, true)) = selected {
                    self.go_into(path);
                } else if let (KeyCode::Enter, Some(path)) = (key.code, readable) {
                    // Only enter opens a file; the arrows stop at one.
                    self.view(path);
                }
            }
            _ => {}
        }
    }

    /// Keys while typing into the tree's filter: text, except the ways out.
    fn filter_key(&mut self, key: KeyEvent) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        let Some(filter) = &mut tree.filter else {
            return;
        };
        match key.code {
            // Editing a kept filter: back to its results, as they were.
            KeyCode::Esc if filter.kept.is_some() => {
                let (query, row) = filter.kept.take().expect("checked");
                filter.typing = false;
                let edited = filter.query != query;
                filter.set_query(query);
                tree.reselect = row.clone();
                if edited {
                    self.search();
                } else if let Some(row) = row {
                    tree.select_path(&row);
                }
            }
            KeyCode::Esc => {
                let before = filter.before.clone();
                self.take_filter();
                if let (Some(tree), Some(path)) = (&mut self.tree, before) {
                    tree.select_path(&path);
                }
            }
            KeyCode::Enter | KeyCode::Down if !filter.active() => {
                self.take_filter();
            }
            KeyCode::Enter | KeyCode::Down => {
                filter.typing = false;
                filter.kept = None;
                tree.selected = 0;
            }
            _ => {
                if filter.edit(key) {
                    self.search();
                }
            }
        }
    }

    /// Searches again for the filter's query, below the folder shown; answers to earlier
    /// searches are dropped.
    fn search(&mut self) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        let Some(filter) = &mut tree.filter else {
            return;
        };
        filter.capped = false;
        if filter.typing || !filter.active() {
            filter.found.clear();
            filter.left_out = 0;
        } else {
            // Out of typing (`.`, a refresh): the matches shown stay until new ones come, and
            // the selected row stays selected.
            filter.replace = true;
            if tree.reselect.is_none() {
                tree.reselect = filter
                    .found
                    .get(tree.selected)
                    .map(|node| node.path.clone());
            }
        }
        if !filter.active() {
            if filter.searching {
                filter.searching = false;
                self.requests.push(Request::StopSearch);
            }
            return;
        }
        tree.searches += 1;
        filter.generation = tree.searches;
        filter.searching = true;
        if filter.typing {
            tree.selected = 0;
        }
        self.requests.push(Request::Search {
            generation: tree.searches,
            from: tree.zoom.clone(),
            query: filter.query.clone(),
            show_hidden: tree.show_hidden,
        });
    }

    /// Ends the filter, and its search if it's still running.
    fn take_filter(&mut self) -> Option<Filter> {
        let filter = self.tree.as_mut()?.filter.take()?;
        if filter.searching {
            self.requests.push(Request::StopSearch);
        }
        Some(filter)
    }

    /// One step back: the filter is cleared, in the folder it searched from; then the search a
    /// folder was gone into from comes back, then up a folder, then out of the tree. Moving over
    /// the results goes nowhere: only `enter` goes into a folder.
    fn tree_back(&mut self) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        if tree.filter.is_some() {
            let zoom = tree.zoom.clone();
            // A match that's right here stays selected; else the row selected before.
            let here = tree
                .selected_row()
                .map(|row| row.node.path.clone())
                .filter(|path| path.parent() == zoom);
            let before = self.take_filter().and_then(|filter| filter.before);
            self.show_folder(zoom, here.or(before));
            return;
        }
        if let Some(came_from) = tree
            .came_from
            .take_if(|came| tree.zoom.as_ref() == Some(&came.folder))
        {
            // Searched again: what was found then may have changed, or been cut short.
            let mut filter = Filter::new(came_from.before);
            filter.set_query(came_from.query);
            filter.typing = false;
            tree.zoom = came_from.from;
            tree.filter = Some(filter);
            tree.reselect = Some(came_from.folder);
            self.search();
            return;
        }
        match tree.zoom.clone() {
            Some(zoom) => self.show_folder(zoom.parent(), Some(zoom)),
            // Closing the tree drops its choices: ask, as quitting does.
            None if !tree.marks.is_empty() => {
                let unsaved = tree.marks.len();
                self.dialog = Some(Dialog::Plan(plans::leave_tree(&self.palette, unsaved)));
            }
            None => self.tree = None,
        }
    }

    /// Goes into a folder; from the filter's results, the search is remembered one step.
    fn go_into(&mut self, path: HomePath) {
        if let Some(filter) = self.take_filter()
            && let Some(tree) = &mut self.tree
        {
            tree.came_from = Some(CameFrom {
                query: filter.query,
                before: filter.before,
                from: tree.zoom.clone(),
                folder: path.clone(),
            });
        }
        self.show_folder(Some(path), None);
    }

    /// Shows a folder, asking for its listing the first time, and selects `select` in it (the
    /// first row when `None`).
    fn show_folder(&mut self, folder: Option<HomePath>, select: Option<HomePath>) {
        let Some(tree) = &mut self.tree else {
            return;
        };
        tree.zoom = folder.clone();
        tree.selected = 0;
        tree.offset = 0;
        if tree.listings.contains_key(&folder) || tree.unreadable.contains_key(&folder) {
            if let Some(path) = &select {
                tree.select_path(path);
            }
        } else {
            tree.reselect = select;
            self.requests.push(Request::List(folder));
        }
    }

    fn tree_click(&mut self, column: u16, row: u16) {
        let Some(areas) = layout::tree(self.area) else {
            return;
        };
        let Some(tree) = &mut self.tree else {
            return;
        };
        let list = tree.rows_area(areas.list);
        if !list.contains(Position::new(column, row)) {
            return;
        }
        let index = tree.offset + (row - list.y) as usize;
        if index >= tree.rows().len() {
            return;
        }
        // A click on a result ends typing.
        if let Some(filter) = &mut tree.filter
            && filter.typing
        {
            filter.typing = false;
            tree.selected = index;
            return;
        }
        let Some(clicked) = tree
            .rows()
            .get(index)
            .map(|r| (r.node.path.clone(), r.opens()))
        else {
            return;
        };
        if index == tree.selected {
            if let (path, true) = clicked {
                self.go_into(path);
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
        if let Some(Dialog::Undo {
            backups, selected, ..
        }) = &mut self.dialog
        {
            match key.code {
                KeyCode::Char('q') => self.quit = true,
                KeyCode::Esc => self.dialog = None,
                KeyCode::Char('j') | KeyCode::Down => *selected += 1,
                KeyCode::Char('k') | KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Char('g') => *selected = 0,
                KeyCode::Char('G') => *selected = usize::MAX,
                KeyCode::Enter => {
                    if let Some(backup) = backups.get(*selected) {
                        self.requests.push(Request::PlanUndo(backup.id.clone()));
                    }
                    // esc on the preview comes back here, as it was.
                    self.back = self.dialog.take();
                }
                _ => {}
            }
            return;
        }
        if let Some(Dialog::Quit(plan)) = &mut self.dialog {
            let scroll = &mut plan.scroll;
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => self.quit = true,
                KeyCode::Enter => self.dialog = None,
                KeyCode::Char('j') | KeyCode::Down => *scroll += 1,
                KeyCode::Char('k') | KeyCode::Up => *scroll = scroll.saturating_sub(1),
                _ => {}
            }
            return;
        }
        if let Some(dialog) = &mut self.dialog {
            let keys = matches!(dialog, Dialog::Keys { .. });
            let confirm = match dialog {
                Dialog::Plan(plan) => plan.confirm.as_ref().map(|c| c.then.clone()),
                Dialog::Keys { .. } | Dialog::Undo { .. } | Dialog::Quit(_) | Dialog::View(_) => {
                    None
                }
            };
            let scroll = dialog.scroll_mut();
            match key.code {
                KeyCode::Char('q') => self.ask_quit(),
                // Back to where the dialog was opened from (the undo list), or closed.
                KeyCode::Esc => self.dialog = self.back.take(),
                KeyCode::Char('?') if keys => self.dialog = None,
                KeyCode::Enter if confirm.is_some() => {
                    self.dialog = None;
                    self.back = None;
                    match confirm {
                        Some(Then::Ask(request)) => self.requests.push(request),
                        Some(Then::DiscardChoices) => self.discard(),
                        Some(Then::LeaveTree) => self.tree = None,
                        Some(Then::Quit) => self.quit = true,
                        None => {}
                    }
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
            KeyCode::Char('q') => self.ask_quit(),
            KeyCode::Char('?') => self.dialog = Some(Dialog::Keys { scroll: 0 }),
            KeyCode::Char('+') => self.open_tree(),
            KeyCode::Char('u') if !ctrl => self.requests.push(Request::Backups),
            KeyCode::Char('P') => self.requests.push(Request::PlanPush),
            KeyCode::Char('p') => self.requests.push(Request::Pull),
            KeyCode::Char('R') => self.refresh(),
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
            // esc steps back: out of the diff, then off the marks, then asks to quit.
            KeyCode::Esc if self.diff => self.diff = false,
            KeyCode::Esc if !self.marked[self.focus.index()].is_empty() => {
                self.marked[self.focus.index()].clear()
            }
            KeyCode::Esc => self.ask_quit(),
            KeyCode::Char(' ') if !self.diff && self.focus == Panel::Undecided => {
                self.cycle_choice()
            }
            KeyCode::Char('t') if !self.diff && self.focus == Panel::Undecided => {
                self.choose(Some(Choice::Track))
            }
            KeyCode::Char('i') if !self.diff && self.focus == Panel::Undecided => {
                self.choose(Some(Choice::Ignore))
            }
            KeyCode::Char('A') if !self.diff && self.focus == Panel::Undecided => self.choose_all(),
            KeyCode::Char('s') if !self.diff && self.focus == Panel::Undecided => self.save(),
            KeyCode::Char('d') if !ctrl && !self.diff && self.focus == Panel::Undecided => {
                self.ask_discard()
            }
            KeyCode::Char('c') if !self.diff && self.focus == Panel::Undecided => {
                self.info("Choices here are saved with s.")
            }
            // `a` chose all before it applied; say where choose all went.
            KeyCode::Char('a')
                if !self.diff && matches!(self.focus, Panel::Capture | Panel::Undecided) =>
            {
                self.info("A (shift-a) chooses all; a applies, in the Apply panel.")
            }
            KeyCode::Char(' ') if !self.diff => self.toggle_mark(),
            KeyCode::Char('A') if !self.diff => self.mark_all(),
            KeyCode::Char('c') if !self.diff && self.focus == Panel::Capture => {
                self.write(WriteKind::Capture)
            }
            KeyCode::Char('c') if !self.diff && self.focus == Panel::Apply => {
                self.write(WriteKind::KeepMine)
            }
            KeyCode::Char('a') if !self.diff && self.focus == Panel::Apply => {
                self.write(WriteKind::Apply)
            }
            KeyCode::Char('c') if !self.diff && self.focus == Panel::Conflicts => {
                self.write(WriteKind::KeepMine)
            }
            KeyCode::Char('a') if !self.diff && self.focus == Panel::Conflicts => {
                self.write(WriteKind::Apply)
            }
            KeyCode::Char('m') if !self.diff && self.focus == Panel::Conflicts => self.merge(),
            // On a folder in Undecided, enter folds it; elsewhere it focuses the diff.
            KeyCode::Enter if !self.diff && !self.toggle_fold() => self.diff = true,
            _ => {}
        }
    }

    /// Panels whose rows can be marked for their action.
    fn marks(&self) -> bool {
        matches!(self.focus, Panel::Capture | Panel::Apply)
    }

    fn toggle_mark(&mut self) {
        if !self.marks() {
            return;
        }
        let i = self.focus.index();
        let Some(path) = self
            .rows(self.focus)
            .get(self.selected[i])
            .map(|r| r.file.path.clone())
        else {
            return;
        };
        if !self.marked[i].remove(&path) {
            self.marked[i].insert(path);
        }
    }

    /// Marks every row, or clears the marks when every row is marked already.
    fn mark_all(&mut self) {
        if !self.marks() {
            return;
        }
        let i = self.focus.index();
        let all: BTreeSet<HomePath> = self
            .rows(self.focus)
            .iter()
            .map(|row| row.file.path.clone())
            .collect();
        self.marked[i] = if self.marked[i] == all {
            BTreeSet::new()
        } else {
            all
        };
    }

    /// Asks for a plan for the marked rows, or the selected one when none are marked.
    fn write(&mut self, kind: WriteKind) {
        let i = self.focus.index();
        let rows = self.rows(self.focus);
        let chosen: Vec<&Row> = if self.marked[i].is_empty() {
            rows.get(self.selected[i]).into_iter().collect()
        } else {
            rows.iter()
                .filter(|row| self.marked[i].contains(&row.file.path))
                .collect()
        };
        let picks: Vec<Pick> = chosen
            .into_iter()
            .filter_map(|row| {
                let action = match kind {
                    WriteKind::Capture => row.capture.or_else(|| row.actions.first().copied()),
                    // A conflict has no apply default: applying it takes the other version.
                    WriteKind::Apply => row.restore.or(Some(Action::TakeSnapshot)),
                    WriteKind::KeepMine => Some(Action::KeepLive),
                    // Choices are saved with s, not picked from rows.
                    WriteKind::Choices => None,
                }?;
                row.actions.contains(&action).then(|| Pick {
                    repo_path: row.file.repo_path.clone(),
                    action,
                })
            })
            .collect();
        if !picks.is_empty() {
            self.requests.push(Request::Plan(Write {
                kind,
                picks,
                tracks: Vec::new(),
                ignores: Vec::new(),
                untracks: Vec::new(),
                chosen: (0, 0, 0),
                count: 0,
            }));
        }
    }

    fn info(&mut self, text: &str) {
        self.notice = Some(Notice {
            kind: NoticeKind::Info,
            text: text.into(),
            warning: None,
        });
    }

    /// The files an Undecided row stands for: itself, or every file in its folder.
    fn row_files(&self, row: &UndecidedRow) -> Vec<HomePath> {
        match *row {
            UndecidedRow::File { row, .. } => vec![row.file.path.clone()],
            UndecidedRow::Folder { group, .. } => self.data.overview.undecided[group]
                .files
                .iter()
                .map(|row| row.file.path.clone())
                .collect(),
            UndecidedRow::Suggested { index, .. } => self.data.suggested[index].files.clone(),
            UndecidedRow::SuggestedFile { path } => vec![path.clone()],
        }
    }

    /// Every file waiting in Undecided: new ones, then suggested folders' files.
    fn undecided_files(&self) -> Vec<HomePath> {
        let new = self
            .data
            .overview
            .undecided
            .iter()
            .flat_map(|group| &group.files);
        new.map(|row| row.file.path.clone())
            .chain(self.data.suggested.iter().flat_map(|s| s.files.clone()))
            .collect()
    }

    /// The selected Undecided row's files.
    fn selected_files(&self) -> Vec<HomePath> {
        self.undecided_rows()
            .get(self.selected[Panel::Undecided.index()])
            .map_or(Vec::new(), |row| self.row_files(row))
    }

    /// Sets (or clears) the choice for every file of the selected row. The cursor stays.
    fn choose(&mut self, choice: Option<Choice>) {
        for path in self.selected_files() {
            match choice {
                Some(choice) => self.choices.insert(path, choice),
                None => self.choices.remove(&path),
            };
        }
    }

    /// Track, then ignore, then nothing; a row with mixed choices starts over at track.
    fn cycle_choice(&mut self) {
        let files = self.selected_files();
        let next = match ChoiceSummary::of(&files, &self.choices).mark() {
            Mark::Track => Some(Choice::Ignore),
            Mark::Ignore => None,
            Mark::None | Mark::Mixed => Some(Choice::Track),
        };
        self.choose(next);
    }

    /// Every new file to track, or, when they all are already, no choices on them.
    fn choose_all(&mut self) {
        let new: Vec<HomePath> = self
            .data
            .overview
            .undecided
            .iter()
            .flat_map(|group| &group.files)
            .map(|row| row.file.path.clone())
            .collect();
        let all = new
            .iter()
            .all(|path| self.choices.get(path) == Some(&Choice::Track));
        for path in &new {
            if all {
                self.choices.remove(path);
            } else {
                self.choices.insert(path.clone(), Choice::Track);
            }
        }
        if all {
            self.info("Cleared the choices on new files.");
        } else {
            let n = plans::count(new.len(), "new file");
            self.info(&format!("Chose track for {n}."));
        }
    }

    /// Asks for one plan for every choice: new files tracked are captured, folders whose files
    /// are all ignored are ignored whole, suggested folders whose files are all tracked are
    /// tracked whole (else file by file).
    fn save(&mut self) {
        let marks = self.tree.as_ref().map_or(0, |tree| tree.marks.len());
        if self.choices.is_empty() && marks == 0 {
            self.info("Nothing chosen yet: space chooses track or ignore.");
            return;
        }
        let mut write = Write {
            kind: WriteKind::Choices,
            picks: Vec::new(),
            tracks: Vec::new(),
            ignores: Vec::new(),
            untracks: Vec::new(),
            chosen: (0, 0, 0),
            count: 0,
        };
        let choice = |path: &HomePath| self.choices.get(path).copied();
        for group in &self.data.overview.undecided {
            let paths: Vec<&HomePath> = group.files.iter().map(|row| &row.file.path).collect();
            let summary = ChoiceSummary::of(paths.iter().copied(), &self.choices);
            if let (Some(folder), Mark::Ignore) = (&group.folder, summary.mark()) {
                write.ignores.push(folder.clone());
                continue;
            }
            for row in &group.files {
                match choice(&row.file.path) {
                    Some(Choice::Track) => write.picks.push(Pick {
                        repo_path: row.file.repo_path.clone(),
                        action: Action::Track,
                    }),
                    Some(Choice::Ignore) => write.ignores.push(row.file.path.clone()),
                    None => {}
                }
            }
        }
        for suggested in &self.data.suggested {
            let profile = &suggested.profile;
            match suggested.summary(&self.choices).mark() {
                Mark::None => {}
                Mark::Track => write
                    .tracks
                    .push((suggested.folder.clone(), Some(profile.clone()))),
                Mark::Ignore => write.ignores.push(suggested.folder.clone()),
                Mark::Mixed => {
                    for path in &suggested.files {
                        match choice(path) {
                            Some(Choice::Track) => {
                                write.tracks.push((path.clone(), Some(profile.clone())))
                            }
                            Some(Choice::Ignore) => write.ignores.push(path.clone()),
                            None => {}
                        }
                    }
                }
            }
        }
        let mut tracked = self
            .choices
            .values()
            .filter(|c| **c == Choice::Track)
            .count();
        let mut ignored = self.choices.len() - tracked;
        if let Some(tree) = &self.tree {
            for (path, choice) in &tree.marks {
                match choice {
                    TreeChoice::Track => {
                        write.tracks.push((path.clone(), None));
                        tracked += 1;
                    }
                    TreeChoice::Ignore => {
                        write.ignores.push(path.clone());
                        ignored += 1;
                    }
                    TreeChoice::StopTracking => write.untracks.push(path.clone()),
                }
            }
        }
        write.chosen = (tracked, ignored, write.untracks.len());
        write.count = self.choices.len() + marks;
        self.requests.push(Request::Plan(write));
    }

    /// Unsaved choices: Undecided's and the tree's.
    pub(crate) fn unsaved(&self) -> usize {
        self.choices.len() + self.tree.as_ref().map_or(0, |tree| tree.marks.len())
    }

    /// Quits, asking first when choices aren't saved.
    /// Asks before quitting, saying what isn't saved or pushed; `esc` or `q` again quits.
    fn ask_quit(&mut self) {
        let ahead = self.data.upstream.map_or(0, |up| up.ahead);
        let plan = plans::quit(&self.palette, self.unsaved(), ahead);
        self.back = None;
        self.dialog = Some(Dialog::Quit(plan));
    }

    fn ask_discard(&mut self) {
        let n = self.unsaved();
        if n == 0 {
            self.info("Nothing chosen to discard.");
            return;
        }
        self.dialog = Some(Dialog::Plan(plans::discard(&self.palette, n)));
    }

    fn discard(&mut self) {
        let n = self.unsaved();
        self.choices.clear();
        if let Some(tree) = &mut self.tree {
            tree.unchoose_all();
        }
        self.info(&format!("Discarded {}.", plans::count(n, "choice")));
    }

    /// What `space` (`None`) or `t`/`i` does on the tree's selected row: the choices that apply
    /// to it, in cycle order, or why there are none. New files share Undecided's choices.
    fn tree_choose(&mut self, set: Option<TreeChoice>) {
        let Some(tree) = &self.tree else {
            return;
        };
        let Some(row) = tree.selected_row() else {
            return;
        };
        let node = row.node.clone();
        let is_new = self.is_new(&node.path);
        // A new file's choice is the Undecided panel's too.
        let options = if is_new && node.too_large.is_none() {
            Ok(vec![TreeChoice::Track, TreeChoice::Ignore])
        } else {
            tree_options(tree, &node)
        };
        let options = match options {
            Ok(options) => options,
            Err(why) => return self.info(&why),
        };
        let current = if is_new {
            self.choices.get(&node.path).map(|choice| match choice {
                Choice::Track => TreeChoice::Track,
                Choice::Ignore => TreeChoice::Ignore,
            })
        } else {
            tree.marks.get(&node.path).copied()
        };
        let next = match set {
            Some(choice) if options.contains(&choice) => Some(choice),
            Some(_) => {
                let words: Vec<&str> = options.iter().map(|o| choice_word(*o)).collect();
                let what = words.join(" or ");
                return self.info(&format!("For {}, space chooses {what}.", node.path));
            }
            None => match current.and_then(|c| options.iter().position(|o| *o == c)) {
                None => options.first().copied(),
                Some(at) => options.get(at + 1).copied(),
            },
        };
        if is_new {
            match next {
                Some(TreeChoice::Track) => self.choices.insert(node.path, Choice::Track),
                Some(_) => self.choices.insert(node.path, Choice::Ignore),
                None => self.choices.remove(&node.path),
            };
        } else if let Some(tree) = &mut self.tree {
            tree.choose(&node, next);
        }
    }

    /// Asks git to merge the selected conflict, when its two sides can be merged.
    fn merge(&mut self) {
        let row = self
            .rows(Panel::Conflicts)
            .get(self.selected[Panel::Conflicts.index()]);
        if let Some(row) = row.filter(|row| row.actions.contains(&Action::Merge)) {
            self.requests
                .push(Request::Merge(row.file.repo_path.clone()));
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
                self.dialog = self.back.take();
            } else {
                self.undo_click(row);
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

    /// A click on a backup in the undo list selects it.
    fn undo_click(&mut self, row: u16) {
        let Some(place) = dialog::place(self, self.area) else {
            return;
        };
        if let Some(Dialog::Undo {
            backups,
            selected,
            scroll,
        }) = &mut self.dialog
        {
            let line = row.saturating_sub(place.body.y) as usize + *scroll;
            if let Some(index) = line.checked_sub(dialog::UNDO_FIRST)
                && index < backups.len()
            {
                *selected = index;
            }
        }
    }

    fn in_dialog(&self, column: u16, row: u16) -> bool {
        dialog::place(self, self.area)
            .is_some_and(|place| place.frame.contains(Position::new(column, row)))
    }

    fn wheel(&mut self, column: u16, row: u16, down: bool) {
        let step = if down { 1 } else { -1 };
        if let Some(Dialog::Undo { selected, .. }) = &mut self.dialog {
            *selected = selected.saturating_add_signed(step);
            return;
        }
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
            let visible = (tree.rows_area(areas.list).height as usize).max(1);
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
            let visible = place.body.height as usize;
            if let Some(Dialog::Undo {
                backups,
                selected,
                scroll,
            }) = &mut self.dialog
            {
                // The selected backup stays in view.
                *selected = (*selected).min(backups.len().saturating_sub(1));
                let line = dialog::UNDO_FIRST + *selected;
                if line < *scroll {
                    *scroll = line;
                } else if line >= *scroll + visible {
                    *scroll = line + 1 - visible;
                }
            }
            if let Some(dialog) = &mut self.dialog {
                let scroll = dialog.scroll_mut();
                *scroll = (*scroll).min(lines.saturating_sub(visible));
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
            Panel::Apply => overview.restore.len(),
            Panel::Conflicts => overview.conflicts.len(),
            Panel::Undecided => self.undecided_rows().len(),
        }
    }

    pub(crate) fn rows(&self, panel: Panel) -> &[Row] {
        let overview = &self.data.overview;
        match panel {
            Panel::Capture => &overview.capture,
            Panel::Apply => &overview.restore,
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
        // A plan's enter names what it does ("apply 2 files"); every other hint is fixed.
        if let Some(Dialog::Plan(plan)) = &self.dialog
            && let Some(confirm) = &plan.confirm
        {
            return vec![
                ("enter", confirm.label.clone()),
                ("esc", "cancel".into()),
                ("j/k", "scroll".into()),
            ];
        }
        if self.dialog.is_none()
            && let Some(tree) = &self.tree
        {
            return self.tree_hints(tree);
        }
        let mut hints: Vec<(&'static str, String)> = self
            .fixed_hints()
            .into_iter()
            .map(|(key, what)| (key, what.to_string()))
            .collect();
        let panel_keys = self.dialog.is_none() && self.tree.is_none() && !self.diff;
        if panel_keys && self.focus == Panel::Undecided && self.len(Panel::Undecided) > 0 {
            let choose = [
                ("space", "choose"),
                ("s", "review and save"),
                ("A", "choose all"),
                ("t", "track"),
                ("i", "ignore"),
            ];
            hints.splice(0..0, choose.map(|(key, what)| (key, what.to_string())));
            if self.unsaved() > 0 {
                hints.push(("d", "discard".into()));
            }
        }
        if panel_keys && self.focus == Panel::Conflicts {
            let selected = self.selected[Panel::Conflicts.index()];
            if let Some(row) = self.rows(Panel::Conflicts).get(selected) {
                let machine = self.data.overview.header.machine.to_string();
                let other = row
                    .file
                    .changed_by
                    .as_deref()
                    .map_or("the repo's".to_string(), |m| format!("{m}'s"));
                let mut actions = vec![
                    ("c", format!("keep {machine}'s")),
                    ("a", format!("apply {other}")),
                ];
                if row.actions.contains(&Action::Merge) {
                    actions.push(("m", "merge both".into()));
                }
                hints.splice(0..0, actions);
            }
        }
        if panel_keys && self.marks() && self.len(self.focus) > 0 {
            let machine = self.data.overview.header.machine.to_string();
            let mut actions = vec![("space", "choose".into()), ("A", "choose all".into())];
            if self.focus == Panel::Capture {
                actions.push(("c", "capture".into()));
            } else {
                actions.push(("a", "apply".into()));
                actions.push(("c", format!("keep {machine}'s")));
            }
            hints.splice(0..0, actions);
            if !self.marked[self.focus.index()].is_empty() {
                hints.push(("esc", "clear".into()));
            }
        }
        hints
    }

    /// The tree's keys: typing a search, its results, or a folder. The keys that move come
    /// first, then those that act.
    fn tree_hints(&self, tree: &Tree) -> Vec<(&'static str, String)> {
        if tree.typing() {
            return vec![
                ("type", "to search".into()),
                ("↓ or enter", "to the results".into()),
                ("esc", "cancel".into()),
            ];
        }
        let mut hints: Vec<(&'static str, String)> = Vec::new();
        if tree
            .selected_row()
            .is_some_and(|row| row.opens() || row.readable())
        {
            hints.push(("enter", "open".into()));
        }
        let back = match (&tree.filter, &tree.came_from, &tree.zoom) {
            (Some(_), _, _) => "clear search".into(),
            (None, Some(came), Some(zoom)) if came.folder == *zoom => {
                format!("back to \"{}\"", came.query)
            }
            (None, _, Some(zoom)) => match zoom.parent() {
                Some(parent) => format!("back to {}/", name_of(&parent)),
                None => "back to home".into(),
            },
            (None, _, None) => "close".into(),
        };
        hints.push(("esc", back));
        hints.push(("space", "choose".into()));
        if self.unsaved() > 0 {
            hints.push(("s", "review and save".into()));
            hints.push(("d", "discard".into()));
        }
        let search = if tree.filter.is_some() {
            "edit search"
        } else {
            "search"
        };
        hints.push(("/", search.into()));
        let dot = if tree.show_hidden {
            "hide hidden"
        } else {
            "show hidden"
        };
        hints.push((".", dot.into()));
        hints
    }

    fn fixed_hints(&self) -> Vec<(&'static str, &'static str)> {
        match &self.dialog {
            Some(Dialog::Keys { .. }) => return vec![("j/k", "scroll"), ("esc", "close")],
            Some(Dialog::Quit(_)) => return vec![("esc/q", "quit"), ("enter", "go back")],
            Some(Dialog::Undo { .. }) => {
                return vec![
                    ("j/k", "choose"),
                    ("enter", "see what goes back"),
                    ("esc", "close"),
                ];
            }
            Some(Dialog::Plan(_)) => return vec![("esc", "close"), ("j/k", "scroll")],
            Some(Dialog::View(_)) => {
                return vec![
                    ("esc", "back"),
                    ("j/k", "scroll"),
                    ("ctrl-d/u", "page"),
                    ("g/G", "top/bottom"),
                ];
            }
            None => {}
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
            return vec![
                ("?", "keys, setup"),
                ("q", "quit"),
                ("P", "push"),
                ("p", "pull"),
            ];
        }
        let mut hints = vec![
            ("1-4", "panels"),
            ("tab", "next"),
            ("?", "keys, setup"),
            ("q", "quit"),
        ];
        // Push and pull come forward when there's something to push (or nothing was ever
        // pushed) or to pull; otherwise pull goes last, so the row keeps room for the rest.
        let upstream = self.data.upstream;
        if upstream.is_none_or(|up| up.ahead > 0) {
            hints.push(("P", "push"));
        }
        let behind = upstream.is_some_and(|up| up.behind > 0);
        if behind {
            hints.push(("p", "pull"));
        }
        // Last, so a narrow row drops them before help and quit; ? lists them all.
        hints.extend([("u", "undo"), ("+", "track more")]);
        if !behind {
            hints.push(("p", "pull"));
        }
        hints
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

/// The choices `space` cycles through on a tree row, in order, or why the row can't be chosen.
pub(crate) fn tree_options(tree: &Tree, node: &Node) -> Result<Vec<TreeChoice>, String> {
    let path = &node.path;
    if matches!(node.status, NodeStatus::LeftOut { .. }) {
        return Err(format!("dotlens never tracks {path}."));
    }
    if node.membership == Membership::HoldsTaken {
        return Err(format!(
            "{path} holds tracked entries: choose what's inside it."
        ));
    }
    let implied = tree.implied(path);
    if let Some((folder, TreeChoice::StopTracking)) = implied
        && tree
            .chosen
            .get(folder)
            .is_some_and(|node| node.membership == Membership::Entry)
    {
        return Err(format!(
            "{path} goes with {folder}/, which you chose to stop tracking."
        ));
    }
    // Under a folder chosen to ignore or stop tracking, a row can stay; under one chosen to
    // track, one that comes with it can be left out.
    let kept = matches!(
        implied,
        Some((_, TreeChoice::Ignore | TreeChoice::StopTracking))
    );
    let comes_along = matches!(implied, Some((_, TreeChoice::Track)))
        && tree.outcomes.get(path).copied().flatten() == Some(Outcome::Track);
    if let Some(too_large) = node.too_large {
        return match node.membership {
            Membership::Taken if !kept => Ok(vec![TreeChoice::Ignore]),
            _ => Err(too_large_said(too_large)),
        };
    }
    let has_tracked = matches!(node.status, NodeStatus::Tracked | NodeStatus::HasTracked);
    Ok(match node.membership {
        _ if kept => vec![TreeChoice::Track],
        _ if comes_along => vec![TreeChoice::Ignore],
        Membership::Entry => vec![TreeChoice::StopTracking],
        Membership::Taken if has_tracked => vec![TreeChoice::StopTracking],
        Membership::Taken => vec![TreeChoice::Ignore],
        Membership::Ignored => vec![TreeChoice::Track],
        _ if tree.marks.get(path) == Some(&TreeChoice::Ignore) && node.entry.is_none() => {
            vec![TreeChoice::Ignore]
        }
        _ if node.entry.is_some() => vec![TreeChoice::Track, TreeChoice::Ignore],
        _ => vec![TreeChoice::Track],
    })
}

/// A choice in words.
pub(crate) fn choice_word(choice: TreeChoice) -> &'static str {
    match choice {
        TreeChoice::Track => "track",
        TreeChoice::Ignore => "ignore",
        TreeChoice::StopTracking => "stop tracking",
    }
}

/// Why a file is too large to track, and what raises the limit.
pub(crate) fn too_large_said(TooLarge { bytes, limit }: TooLarge) -> String {
    format!(
        "Too large to track: {} KiB, the limit is {} KiB. max_file_kib in dotlens.toml raises it.",
        bytes.div_ceil(1024),
        limit / 1024
    )
}

/// The row's default action in its panel deletes a file: here (an apply of a file deleted
/// elsewhere) or in the data repo (a capture of a file deleted here).
fn deletes(panel: Panel, row: &Row) -> bool {
    matches!(
        (panel, &row.file.state),
        (Panel::Capture, State::DeletedHere) | (Panel::Apply, State::DeletedThere)
    )
}

/// A path's last part: `skills` for `~/.claude/skills`.
fn name_of(path: &HomePath) -> &str {
    path.relative().rsplit('/').next().unwrap_or_default()
}

#[cfg(test)]
pub(crate) mod tests;
