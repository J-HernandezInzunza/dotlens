//! The screen's state, changed only by messages: no terminal and no engine calls here, so every
//! key's effect is a plain unit test.

use std::collections::{BTreeMap, BTreeSet};

use dotlens_core::view::{CantCompare, Elsewhere, Inventory, Upstream};
use dotlens_core::{
    Action, BackupKind, CaptureView, CommitInfo, ConflictDiff, FileDiff, Found, HomePath, Inside,
    LeftOutEntry, Listing, Membership, MergeView, Node, NodeKind, NodeStatus, Outcome, Overview,
    PathChoices, Pick, Preview, ProfileName, PushView, RepoState, RestoreView, Row, SearchEnd,
    State, Theme, TooLarge, TrackWarning, UndoView,
};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::{Position, Rect};

use crate::dialog::{self, Confirm, Dialog, Then};
use crate::layout::{self, Slot};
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

/// What the Tracked panel shows of a file beside its state, read once it's selected.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Read {
    /// When it was last captured, as read here, and from which machine; `None` for never.
    pub captured: Result<Option<(String, Option<String>)>, String>,
    pub preview: Result<Preview, String>,
}

/// What the engine said, loaded before the screen draws.
#[derive(Debug, Clone)]
pub(crate) struct Data {
    pub overview: Overview,
    /// `None` when the branch has no upstream yet.
    pub upstream: Option<Upstream>,
    /// Every file this machine tracks, in path order.
    pub tracked: Vec<Row>,
    pub inventory: Inventory,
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
    Tracked,
}

impl Panel {
    pub(crate) const ALL: [Panel; 4] = [
        Panel::Capture,
        Panel::Apply,
        Panel::Conflicts,
        Panel::Tracked,
    ];
    pub(crate) const COUNT: usize = Panel::ALL.len();

    pub(crate) fn title(self) -> &'static str {
        match self {
            Panel::Capture => "Capture",
            Panel::Apply => "Apply",
            Panel::Conflicts => "Conflicts",
            Panel::Tracked => "Tracked",
        }
    }

    pub(crate) fn index(self) -> usize {
        Panel::ALL.iter().position(|p| *p == self).unwrap()
    }
}

/// One line of a panel.
#[derive(Debug, Clone)]
pub(crate) enum PanelRow<'a> {
    /// A path that can't be compared, so it's in no other panel.
    CantCompare(&'a CantCompare),
    /// A file; `inside` the open folder it's listed under, if any.
    File {
        row: &'a Row,
        inside: Option<&'a HomePath>,
    },
    /// Files of one folder as one line: in Capture, new ones that came with a tracked folder; in
    /// Tracked, a tracked folder's.
    Folder {
        path: &'a HomePath,
        rows: Vec<&'a Row>,
        open: bool,
    },
    /// An app folder with nothing tracked that dotlens has a recipe for.
    Recipe { path: &'a HomePath, name: &'a str },
    /// Files of a profile this machine doesn't use.
    Elsewhere(&'a Elsewhere),
}

impl<'a> PanelRow<'a> {
    /// The file's path, or the folder's; none for another profile's files, or for a path that
    /// can't be compared, whose name may not be one.
    pub(crate) fn path(&self) -> Option<&'a HomePath> {
        match self {
            PanelRow::File { row, .. } => Some(&row.file.path),
            PanelRow::Folder { path, .. } | PanelRow::Recipe { path, .. } => Some(path),
            PanelRow::Elsewhere(_) | PanelRow::CantCompare(_) => None,
        }
    }

    /// The files the line stands for.
    pub(crate) fn files(&self) -> Vec<&'a Row> {
        match self {
            PanelRow::File { row, .. } => vec![row],
            PanelRow::Folder { rows, .. } => rows.clone(),
            PanelRow::Recipe { .. } | PanelRow::Elsewhere(_) | PanelRow::CantCompare(_) => {
                Vec::new()
            }
        }
    }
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
    /// What the Tracked panel shows of a file.
    Read {
        path: HomePath,
        read: Read,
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
    /// The tree's choices, or new files to ignore, planned as one commit.
    Choices {
        view: CaptureView,
        /// The paths tracked, folders or files.
        tracks: Vec<HomePath>,
        /// Folders tracked whole.
        wholes: Vec<HomePath>,
        warnings: Vec<TrackWarning>,
        /// Files chosen, to track or to ignore.
        chosen: usize,
        capture_on_track: bool,
        /// Only new files to ignore, from Capture.
        ignoring: bool,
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
    /// Folders to track all of (choices only).
    pub wholes: Vec<HomePath>,
    /// Paths to ignore from now on (choices only).
    pub ignores: Vec<HomePath>,
    /// Entries to stop tracking (choices only).
    pub untracks: Vec<HomePath>,
    /// Files chosen to track and to ignore, for the notice (choices only).
    pub chosen: (usize, usize),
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
    /// The tree's choices: tracks, captures and ignores in one commit.
    Choices,
    /// New files in Capture to ignore from now on.
    Ignore,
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
    /// When a tracked file was last captured, and what it holds.
    Read {
        path: HomePath,
        repo_path: String,
    },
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
    pub selected: [usize; Panel::COUNT],
    /// The first row shown in each panel.
    pub offset: [usize; Panel::COUNT],
    /// Rows marked for the panel's action, by `Panel::index`: Capture and Apply only.
    pub marked: [BTreeSet<HomePath>; Panel::COUNT],
    /// The pane's first line.
    pub diff_scroll: usize,
    /// The screen's size, for scrolling and hit testing.
    pub area: Rect,
    /// Folders open in the panels; they start folded, so a burst of new files is one line.
    pub open: BTreeSet<HomePath>,
    /// What's been read of tracked files, by path; `None` until the answer comes. Read again
    /// after a refresh.
    pub read: BTreeMap<HomePath, Option<Read>>,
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
        let mut app = App {
            data,
            palette: Palette::of(theme),
            focus: Panel::Capture,
            diff: false,
            selected: [0; Panel::COUNT],
            offset: [0; Panel::COUNT],
            marked: Default::default(),
            diff_scroll: 0,
            area: Rect::new(0, 0, 100, 30),
            open: BTreeSet::new(),
            read: BTreeMap::new(),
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
            Msg::Read { path, read } => {
                self.read.insert(path, Some(read));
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
        self.read_tracked();
        self.weigh_shown();
    }

    /// Asks for what the Tracked panel shows of its selected file, unless it's read already.
    fn read_tracked(&mut self) {
        if self.focus != Panel::Tracked || self.tree.is_some() {
            return;
        }
        let lines = self.lines(Panel::Tracked);
        let Some(PanelRow::File { row, .. }) = lines.get(self.selected[Panel::Tracked.index()])
        else {
            return;
        };
        let (path, repo_path) = (row.file.path.clone(), row.file.repo_path.clone());
        if !self.read.contains_key(&path) {
            self.read.insert(path.clone(), None);
            self.requests.push(Request::Read { path, repo_path });
        }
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
                wholes,
                warnings,
                chosen,
                capture_on_track,
                ignoring,
            }) => {
                let mut plan = plans::choices(
                    &self.palette,
                    &view,
                    (&tracks, &wholes),
                    &warnings,
                    chosen,
                    capture_on_track,
                    plans::Here {
                        machine: &machine,
                        repo: &self.data.settings.repo,
                    },
                );
                if ignoring {
                    plan.title = "Ignore".into();
                    plan.confirm = plan.confirm.map(|confirm| Confirm {
                        label: format!("ignore {}", plans::count(chosen, "file")),
                        ..confirm
                    });
                }
                self.dialog = Some(Dialog::Plan(plan));
            }
            Ok(Planned::Undo { view, at }) => {
                self.dialog = Some(Dialog::Plan(plans::undo(&self.palette, &view, &at)));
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
        let empty = Panel::ALL.map(|panel| self.len(panel) == 0);
        self.data = data;
        self.read.clear();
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
        // Something to do came with what the person just did (a pull): off to it from Tracked,
        // which only had the keys for want of that. A change on disk never takes them.
        if reason == Reason::Write
            && !self.diff
            && self.focus == Panel::Tracked
            && let Some(next) = Panel::ALL
                .into_iter()
                .find(|p| empty[p.index()] && self.len(*p) > 0)
        {
            self.focus_panel(next);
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
    /// path, or a profile.
    fn row_key(&self, panel: Panel, index: usize) -> Option<String> {
        let rows = self.lines(panel);
        rows.get(index).map(|row| match row {
            PanelRow::Elsewhere(elsewhere) => elsewhere.profile.to_string(),
            PanelRow::CantCompare(cant) => cant.path.clone(),
            _ => row.path().map_or(String::new(), |path| path.to_string()),
        })
    }

    /// Moves the panel's selection to the nearest row that isn't a deletion, when it's on one.
    fn off_deletions(&mut self, panel: Panel) {
        let rows = self.lines(panel);
        if rows.is_empty() {
            return;
        }
        let at = self.selected[panel.index()].min(rows.len() - 1);
        let deletes = |line: &PanelRow| line.files().iter().any(|row| deletes(panel, row));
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
            // `a` chose all before it applied; say where choose all went.
            KeyCode::Char('a') if !self.diff && self.focus == Panel::Capture => {
                self.info("A (shift-a) chooses all; a applies, in the Apply panel.")
            }
            KeyCode::Char('i') if !self.diff && self.focus == Panel::Capture => self.ignore_new(),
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
            KeyCode::Enter if !self.diff => self.enter(),
            _ => {}
        }
    }

    /// On a folder, shows or hides its files; on a recipe's, opens the tree there; elsewhere the
    /// keys go to the pane.
    fn enter(&mut self) {
        let lines = self.lines(self.focus);
        if let Some(PanelRow::Recipe { path, .. }) = lines.get(self.selected[self.focus.index()]) {
            let path = (*path).clone();
            self.tree = Some(Tree::default());
            self.notice = None;
            self.show_folder(path.parent(), Some(path));
        } else if !self.toggle_fold() {
            self.diff = true;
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
        let files: Vec<HomePath> = self
            .lines(self.focus)
            .get(self.selected[i])
            .map_or(Vec::new(), PanelRow::files)
            .iter()
            .map(|row| row.file.path.clone())
            .collect();
        // A folder: all of its files, or none when they all are already.
        let all = files.iter().all(|path| self.marked[i].contains(path));
        for path in files {
            if all {
                self.marked[i].remove(&path);
            } else {
                self.marked[i].insert(path);
            }
        }
    }

    /// Marks every row, or clears the marks when every row is marked already. New files that only
    /// came with a folder, or that another profile has too, aren't among them: those are chosen
    /// one by one.
    fn mark_all(&mut self) {
        if !self.marks() {
            return;
        }
        let i = self.focus.index();
        let (all, by_hand): (Vec<&Row>, Vec<&Row>) = self
            .rows(self.focus)
            .iter()
            .partition(|row| !left_to_choose(row));
        let left = by_hand
            .iter()
            .filter(|row| !self.marked[i].contains(&row.file.path));
        let shared = left
            .clone()
            .filter(|row| row.file.also_in.is_some())
            .count();
        let left = left.count();
        let all: BTreeSet<HomePath> = all.iter().map(|row| row.file.path.clone()).collect();
        if all.is_subset(&self.marked[i]) && !self.marked[i].is_empty() {
            self.marked[i].clear();
            return;
        }
        let chose = all.len();
        self.marked[i].extend(all);
        if left > 0 {
            let why = match (left, shared) {
                (_, 0) => "came with a folder",
                (1, _) => "is in another profile too",
                (all, shared) if all == shared => "are in another profile too",
                _ => "came with a folder or are in another profile too",
            };
            let choose = match left {
                1 => "choose that one by itself",
                _ => "choose those one by one",
            };
            let those = format!("{} {why}: {choose}.", plans::count(left, "new file"));
            self.info(&match chose {
                0 => those,
                n => format!("Chose {}. {those}", plans::count(n, "file")),
            });
        }
    }

    /// Asks for a plan to ignore the new files marked, or the ones the selected line stands for:
    /// a folder whole when they're all of its new files.
    fn ignore_new(&mut self) {
        let i = self.focus.index();
        let new = |row: &Row| row.file.state == State::Untracked;
        let lines = self.lines(self.focus);
        let Some(selected) = lines.get(self.selected[i]) else {
            return;
        };
        let marked = |row: &Row| self.marked[i].contains(&row.file.path);
        let chosen: BTreeSet<&HomePath> = if self.marked[i].is_empty() {
            let files = selected.files();
            let files = files.into_iter().filter(|row| new(row));
            files.map(|row| &row.file.path).collect()
        } else {
            let files = self.rows(self.focus).iter();
            let files = files.filter(|row| marked(row) && new(row));
            files.map(|row| &row.file.path).collect()
        };
        if chosen.is_empty() {
            let why = match selected.path().filter(|_| self.marked[i].is_empty()) {
                Some(path) => {
                    format!("i ignores new files. {path} is tracked: + stops tracking it.")
                }
                None => "i ignores new files, and none is chosen.".to_string(),
            };
            return self.info(&why);
        }
        let mut ignores: Vec<HomePath> = Vec::new();
        let mut whole: BTreeSet<&HomePath> = BTreeSet::new();
        for line in &lines {
            if let PanelRow::Folder { path, rows, .. } = line
                && rows.iter().all(|row| chosen.contains(&row.file.path))
            {
                ignores.push((*path).clone());
                whole.extend(rows.iter().map(|row| &row.file.path));
            }
        }
        ignores.extend(chosen.difference(&whole).map(|path| (*path).clone()));
        let count = chosen.len();
        self.requests.push(Request::Plan(Write {
            kind: WriteKind::Ignore,
            picks: Vec::new(),
            tracks: Vec::new(),
            wholes: Vec::new(),
            ignores,
            untracks: Vec::new(),
            chosen: (0, count),
            count,
        }));
    }

    /// Asks for a plan for the marked rows, or the selected one when none are marked.
    fn write(&mut self, kind: WriteKind) {
        let i = self.focus.index();
        let chosen: Vec<&Row> = if self.marked[i].is_empty() {
            self.lines(self.focus)
                .get(self.selected[i])
                .map_or(Vec::new(), PanelRow::files)
        } else {
            self.rows(self.focus)
                .iter()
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
                    // Saved from the tree, or with i.
                    WriteKind::Choices | WriteKind::Ignore => None,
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
                wholes: Vec::new(),
                ignores: Vec::new(),
                untracks: Vec::new(),
                chosen: (0, 0),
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

    /// Asks for one plan for every choice in the tree.
    fn save(&mut self) {
        let marks = self.unsaved();
        if marks == 0 {
            self.info("Nothing chosen yet: space chooses.");
            return;
        }
        let mut write = Write {
            kind: WriteKind::Choices,
            picks: Vec::new(),
            tracks: Vec::new(),
            wholes: Vec::new(),
            ignores: Vec::new(),
            untracks: Vec::new(),
            chosen: (0, 0),
            count: marks,
        };
        let (mut tracked, mut ignored) = (0, 0);
        if let Some(tree) = &self.tree {
            for (path, choice) in &tree.marks {
                match choice {
                    TreeChoice::Track => {
                        // A new file is tracked already by its folder: it's captured.
                        match self.new_row(path).filter(|_| tree.captures(path)) {
                            Some(row) => write.picks.push(Pick {
                                repo_path: row.file.repo_path.clone(),
                                action: Action::Track,
                            }),
                            None => write.tracks.push((path.clone(), None)),
                        }
                        tracked += 1;
                    }
                    TreeChoice::Whole => {
                        write.wholes.push(path.clone());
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
        write.chosen = (tracked, ignored);
        self.requests.push(Request::Plan(write));
    }

    /// The tree's choices, not saved yet.
    pub(crate) fn unsaved(&self) -> usize {
        self.tree.as_ref().map_or(0, |tree| tree.marks.len())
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
        if let Some(tree) = &mut self.tree {
            tree.unchoose_all();
        }
        self.info(&format!("Discarded {}.", plans::count(n, "choice")));
    }

    /// What `space` (`None`) or `t`/`i` does on the tree's selected row: the choices that apply
    /// to it, in cycle order, or why there are none.
    fn tree_choose(&mut self, set: Option<TreeChoice>) {
        let Some(tree) = &self.tree else {
            return;
        };
        let Some(row) = tree.selected_row() else {
            return;
        };
        let node = row.node.clone();
        let options = tree_options(tree, &node);
        let options = match options {
            Ok(options) => options,
            Err(why) => return self.info(&why),
        };
        let current = tree.marks.get(&node.path).copied();
        // `t` picks the first way to track the row.
        let set = match set {
            Some(TreeChoice::Track) => options.iter().find(|o| o.tracks()).copied().or(set),
            set => set,
        };
        let next = match set {
            Some(choice) if options.contains(&choice) => Some(choice),
            Some(_) => {
                let words: Vec<&str> = options.iter().map(|o| choice_word(&node, *o)).collect();
                let what = words.join(" or ");
                return self.info(&format!("For {}, space chooses {what}.", node.path));
            }
            None => match current.and_then(|c| options.iter().position(|o| *o == c)) {
                None => options.first().copied(),
                Some(at) => options.get(at + 1).copied(),
            },
        };
        if let Some(tree) = &mut self.tree {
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

    /// Tab order: the panels, then the pane.
    fn cycle(&mut self, step: isize) {
        let pane = Panel::COUNT;
        let at = if self.diff { pane } else { self.focus.index() };
        match (at as isize + step).rem_euclid(pane as isize + 1) as usize {
            next if next == pane => self.diff = true,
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

    /// Shows or hides the selected folder's files; false when it isn't one.
    fn toggle_fold(&mut self) -> bool {
        let lines = self.lines(self.focus);
        let Some(PanelRow::Folder { path, .. }) = lines.get(self.selected[self.focus.index()])
        else {
            return false;
        };
        let path = (*path).clone();
        if !self.open.remove(&path) {
            self.open.insert(path);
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
        let slot = inside(inner)
            .then(|| layout::slots(self, panel, inner.height))
            .and_then(|slots| slots.get((row - inner.y) as usize).copied());
        let index = match slot {
            Some(Slot::Line(index)) => Some(index),
            _ => None,
        };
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
                    let folds = !matches!(
                        self.lines(panel).get(index),
                        Some(
                            PanelRow::File { .. }
                                | PanelRow::Elsewhere(_)
                                | PanelRow::CantCompare(_)
                        ) | None
                    );
                    if again && folds && self.selected[panel.index()] == index {
                        self.enter();
                        return;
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
            let height = self.visible_rows(panel);
            let (scroll, visible) = layout::scrolling(self, panel, height as u16);
            let visible = visible.max(1);
            let selected = self.selected[i];
            // What stays at the top or the bottom is in view already.
            if scroll.contains(&selected) {
                if selected < self.offset[i] {
                    self.offset[i] = selected;
                } else if selected >= self.offset[i] + visible {
                    self.offset[i] = selected + 1 - visible;
                }
            }
            let last = scroll.end.saturating_sub(visible).max(scroll.start);
            self.offset[i] = self.offset[i].clamp(scroll.start, last);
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

    /// How many lines the panel has.
    pub(crate) fn len(&self, panel: Panel) -> usize {
        self.lines(panel).len()
    }

    /// How many of the panel's lines, the first ones, can't be compared: they have their own
    /// place in Tracked.
    pub(crate) fn above(&self, panel: Panel) -> usize {
        match panel {
            Panel::Tracked => self.data.overview.cant_compare.len(),
            _ => 0,
        }
    }

    /// How many of the panel's lines, the last ones, aren't tracked here: they have their own
    /// place in Tracked.
    pub(crate) fn apart(&self, panel: Panel) -> usize {
        match panel {
            Panel::Tracked => {
                self.data.inventory.recipes.len() + self.data.inventory.elsewhere.len()
            }
            _ => 0,
        }
    }

    /// The panel's files, in path order.
    pub(crate) fn rows(&self, panel: Panel) -> &[Row] {
        let overview = &self.data.overview;
        match panel {
            Panel::Capture => &overview.capture,
            Panel::Apply => &overview.restore,
            Panel::Conflicts => &overview.conflicts,
            Panel::Tracked => &self.data.tracked,
        }
    }

    /// The panel's lines: its files, with two or more of one folder as one line, their own under
    /// it while it's open. In Capture those are new files that came with a tracked folder; in
    /// Tracked, a tracked folder's; what can't be compared comes first, and what isn't tracked
    /// here last.
    pub(crate) fn lines(&self, panel: Panel) -> Vec<PanelRow<'_>> {
        let inventory = &self.data.inventory;
        let folder_of = |row: &'_ Row| -> Option<&HomePath> {
            inventory
                .folders
                .iter()
                .find(|folder| folder.contains(&row.file.path))
        };
        let mut lines = match panel {
            Panel::Tracked => {
                let cant = self.data.overview.cant_compare.iter();
                let mut lines: Vec<PanelRow> = cant.map(PanelRow::CantCompare).collect();
                lines.extend(grouped(self.rows(panel), &self.open, folder_of));
                lines
            }
            _ => return grouped(self.rows(panel), &self.open, |row| row.folder.as_ref()),
        };
        lines.extend(
            inventory
                .recipes
                .iter()
                .map(|(path, name)| PanelRow::Recipe { path, name }),
        );
        lines.extend(inventory.elsewhere.iter().map(PanelRow::Elsewhere));
        lines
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
                if self.can_ignore() {
                    actions.push(("i", "ignore".into()));
                }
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
        let enter = match self.lines(self.focus).get(selected) {
            Some(PanelRow::Folder { open: true, .. }) => "hide files",
            Some(PanelRow::Folder { .. }) => "show files",
            Some(PanelRow::Recipe { .. }) => "see what it takes",
            _ if self.focus == Panel::Tracked => "view",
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

    /// The row of a file new in a tracked folder, not captured yet.
    fn new_row(&self, path: &HomePath) -> Option<&Row> {
        self.data
            .overview
            .capture
            .iter()
            .find(|row| row.file.path == *path && row.file.state == State::Untracked)
    }

    /// `i` has a new file to ignore: one is chosen, or selected.
    fn can_ignore(&self) -> bool {
        let i = self.focus.index();
        let new = |row: &Row| row.file.state == State::Untracked;
        if self.marked[i].is_empty() {
            let lines = self.lines(self.focus);
            return lines
                .get(self.selected[i])
                .is_some_and(|line| line.files().into_iter().any(new));
        }
        self.rows(self.focus)
            .iter()
            .any(|row| new(row) && self.marked[i].contains(&row.file.path))
    }
}

/// `rows` as lines, two or more of one folder (by `folder_of`) as one, in place of the first.
fn grouped<'a>(
    rows: &'a [Row],
    opened: &BTreeSet<HomePath>,
    folder_of: impl Fn(&'a Row) -> Option<&'a HomePath>,
) -> Vec<PanelRow<'a>> {
    let mut folders: BTreeMap<&HomePath, Vec<&Row>> = BTreeMap::new();
    for row in rows {
        if let Some(folder) = folder_of(row) {
            folders.entry(folder).or_default().push(row);
        }
    }
    let mut lines = Vec::new();
    for row in rows {
        let folder = folder_of(row).filter(|f| folders.get(f).is_none_or(|r| r.len() > 1));
        let Some(folder) = folder else {
            lines.push(PanelRow::File { row, inside: None });
            continue;
        };
        // On its first file, for all of them.
        let Some(together) = folders.remove(folder) else {
            continue;
        };
        let open = opened.contains(folder);
        lines.push(PanelRow::Folder {
            path: folder,
            rows: together.clone(),
            open,
        });
        if open {
            let inside = Some(folder);
            let files = together.into_iter();
            lines.extend(files.map(|row| PanelRow::File { row, inside }));
        }
    }
    lines
}

/// A new file that choosing all leaves for the person to choose: it only came with its folder, and
/// a tool may have written it, or another profile has a copy, and it may belong only there.
pub(crate) fn left_to_choose(row: &Row) -> bool {
    row.file.state == State::Untracked && row.capture.is_none()
}

/// The choices `space` cycles through on a tree row, in order, or why the row can't be chosen.
pub(crate) fn tree_options(tree: &Tree, node: &Node) -> Result<Vec<TreeChoice>, String> {
    let path = &node.path;
    if matches!(node.status, NodeStatus::LeftOut { .. }) {
        return Err(format!("dotlens never tracks {path}."));
    }
    if let Some(what) = holds_own(tree, node) {
        return Err(format!(
            "{path} holds {what} tracked on their own: choose inside it."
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
    let comes_along = implied.is_some_and(|(_, choice)| choice.tracks())
        && tree.outcomes.get(path).copied().flatten() == Some(Outcome::Track);
    let held_back = match (node.too_large, &node.leads_into) {
        (Some(too_large), _) => Some(too_large_said(too_large)),
        (_, Some(repo)) => Some(format!(
            "{path} is a link into {repo}: dotlens track {path} replaces the link with a real copy."
        )),
        _ => None,
    };
    if let Some(why) = held_back {
        return match node.membership {
            Membership::Taken if !kept => Ok(vec![TreeChoice::Ignore]),
            _ => Err(why),
        };
    }
    let has_tracked = matches!(node.status, NodeStatus::Tracked | NodeStatus::HasTracked);
    Ok(match node.membership {
        _ if kept => vec![TreeChoice::Track],
        _ if comes_along && has_tracked => vec![TreeChoice::StopTracking],
        _ if comes_along => vec![TreeChoice::Ignore],
        _ if has_tracked && node.rest => vec![TreeChoice::Whole, TreeChoice::StopTracking],
        _ if has_tracked => vec![TreeChoice::StopTracking],
        _ if recipe_applies(node) => vec![TreeChoice::Track, TreeChoice::Whole],
        Membership::Entry if node.status == NodeStatus::New || node.rest => {
            vec![TreeChoice::Track, TreeChoice::StopTracking]
        }
        Membership::Entry => vec![TreeChoice::StopTracking],
        // A new file, or a folder of them.
        Membership::Taken if node.rest => vec![TreeChoice::Whole, TreeChoice::Ignore],
        Membership::Taken if node.kind != NodeKind::Folder => {
            vec![TreeChoice::Track, TreeChoice::Ignore]
        }
        Membership::Taken => vec![TreeChoice::Ignore],
        Membership::Ignored => vec![TreeChoice::Track],
        _ if tree.marks.get(path) == Some(&TreeChoice::Ignore) && node.entry.is_none() => {
            vec![TreeChoice::Ignore]
        }
        _ if node.entry.is_some() => vec![TreeChoice::Track, TreeChoice::Ignore],
        _ => vec![TreeChoice::Track],
    })
}

/// What a folder holds that's tracked on its own, when that keeps it from being chosen itself:
/// "folders", "files", or both.
pub(crate) fn holds_own(tree: &Tree, node: &Node) -> Option<&'static str> {
    if node.membership != Membership::HoldsTaken || node.entry.is_some() {
        return None;
    }
    let inside = tree.insides.get(&node.path).and_then(Option::as_ref);
    let (mut files, mut folders) = (false, false);
    for held in inside.iter().flat_map(|inside| &inside.nodes) {
        // A file in a tracked folder stands for that folder.
        match (held.membership, held.kind) {
            (Membership::Entry, NodeKind::File | NodeKind::Link) => files = true,
            (Membership::Entry, NodeKind::Folder) => folders = true,
            _ => folders |= held.entry.is_some(),
        }
    }
    Some(match (files, folders) {
        (true, true) => "files and folders",
        (true, false) => "files",
        _ => "folders",
    })
}

/// Tracking the folder takes its recipe's list, so taking all of it is another choice.
fn recipe_applies(node: &Node) -> bool {
    node.kind == NodeKind::Folder
        && node.recipe.is_some()
        && node.entry.is_none()
        && node.membership != Membership::Entry
}

/// A choice for a row, in words.
pub(crate) fn choice_word(node: &Node, choice: TreeChoice) -> &'static str {
    match choice {
        TreeChoice::Track if recipe_applies(node) => "track recommended",
        TreeChoice::Track => "track",
        TreeChoice::Whole if node.status == NodeStatus::HasTracked => "track the rest",
        TreeChoice::Whole if recipe_applies(node) => "track everything",
        TreeChoice::Whole => "track",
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
