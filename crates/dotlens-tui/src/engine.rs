//! The screen's only caller of the engine: answers what `App` asks for, and holds a plan from
//! the moment it's shown until it's confirmed, so what's applied is what was shown.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};

use dotlens_core::{
    BackupKind, CapturePlan, CaptureView, CommitInfo, Context, Error, HomePath, IgnoreItem,
    LeftOutEntry, LeftOutReason, MergePlan, MergeTool, MergeView, Merged, ProfileName, PushPlan,
    PushView, RestorePlan, RestoreView, Track, UndoView, view,
};
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::app::{
    App, Backup, Msg, Notice, NoticeKind, Planned, Read, Reason, Request, Write, WriteKind,
};
use crate::feedback::error_text;
use crate::load;
use crate::plans::{CaptureKind, count, kind_word};
use crate::time::readable;
use crate::tree::Unlisted;

pub(crate) struct Engine<'a> {
    ctx: &'a mut Context,
    /// The plan on screen, waiting for its confirm.
    pending: Option<Pending>,
    /// The merge tool opened when git can't merge on its own: the user's own, or a script in
    /// tests.
    pub tool: MergeTool,
    /// Where backup times are read: the system's timezone, or UTC in tests.
    pub tz: TimeZone,
    /// Everything was read again since the last `take_read`.
    read: bool,
    /// A fetch running on its own thread, and where its result comes back.
    fetch: Option<mpsc::Receiver<dotlens_core::Result<()>>>,
    /// The tree's search running on its own thread: how to stop it, and where its matches come
    /// back (as messages for the screen).
    search: Option<(Arc<AtomicBool>, mpsc::Receiver<Msg>)>,
}

/// The merge tool needs the terminal: `run` gives it up before the tool and takes it back
/// after.
pub(crate) enum Handover<'b> {
    /// Leave the screen; print the banner (which side is which) above the tool.
    Suspend {
        banner: &'b str,
    },
    Resume,
}

enum Pending {
    Capture {
        plan: CapturePlan,
        kind: CaptureKind,
        /// The files it writes, for the notice.
        items: Vec<HomePath>,
        /// What the notice says it left out.
        left_out: Option<String>,
    },
    Apply {
        plan: RestorePlan,
        /// Files it deletes here, for the notice.
        deletes: usize,
        /// What the notice says it left out.
        left_out: Option<String>,
    },
    Merge {
        plan: MergePlan,
        paths: Vec<HomePath>,
    },
    Undo {
        id: String,
        kind: BackupKind,
        at: String,
    },
    Choices {
        plan: CapturePlan,
        /// Files chosen to track and to ignore.
        chosen: (usize, usize),
        /// What it stops tracking, for the notice.
        stopped: Option<String>,
        left_out: Option<String>,
    },
    Push(PushPlan),
}

impl<'a> Engine<'a> {
    pub(crate) fn new(ctx: &'a mut Context) -> Engine<'a> {
        Engine {
            ctx,
            pending: None,
            tool: MergeTool::Configured,
            tz: TimeZone::system(),
            read: false,
            fetch: None,
            search: None,
        }
    }

    /// Starts a search on its own thread, stopping the one running. Its matches come back
    /// through [`Engine::poll_search`].
    fn start_search(
        &mut self,
        generation: u64,
        from: Option<HomePath>,
        query: String,
        show_hidden: bool,
    ) -> Msg {
        self.stop_search();
        let lister = match self.ctx.lister() {
            Ok(lister) => lister,
            Err(err) => {
                return Msg::Searched {
                    generation,
                    end: Err(self.say(&err)),
                };
            }
        };
        let home = self.ctx.env().home.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let (send, found) = mpsc::channel();
        std::thread::spawn(move || {
            let end = lister.search(
                from.as_ref(),
                &query,
                show_hidden,
                &|| stopped.load(Ordering::Relaxed),
                &mut |found| {
                    let _ = send.send(Msg::Found { generation, found });
                },
            );
            let end = end.map_err(|err| error_text(&err, &home));
            let _ = send.send(Msg::Searched { generation, end });
        });
        self.search = Some((stop, found));
        Msg::Nothing
    }

    fn stop_search(&mut self) {
        if let Some((stop, _)) = self.search.take() {
            stop.store(true, Ordering::Relaxed);
        }
    }

    /// What the running search found since the last poll; empty when there's none.
    pub(crate) fn poll_search(&mut self) -> Vec<Msg> {
        let Some((_, found)) = &self.search else {
            return Vec::new();
        };
        let mut msgs = Vec::new();
        loop {
            match found.try_recv() {
                Ok(msg) => {
                    let done = matches!(msg, Msg::Searched { .. });
                    msgs.push(msg);
                    if done {
                        self.search = None;
                        break;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.search = None;
                    break;
                }
            }
        }
        msgs
    }

    /// Everything the running search finds, once it's done; for tests, which answer one key at
    /// a time.
    #[cfg(test)]
    pub(crate) fn wait_search(&mut self) -> Vec<Msg> {
        let Some((_, found)) = self.search.take() else {
            return Vec::new();
        };
        found.iter().collect()
    }

    /// Starts a fetch of the upstream on its own thread, unless one is running or there's no
    /// upstream.
    fn start_fetch(&mut self) -> Msg {
        if self.fetch.is_some() {
            return Msg::Fetching;
        }
        match self.ctx.fetcher() {
            Ok(Some(fetcher)) => {
                let (send, result) = mpsc::channel();
                std::thread::spawn(move || {
                    let _ = send.send(fetcher.run());
                });
                self.fetch = Some(result);
                Msg::Fetching
            }
            Ok(None) => Msg::Nothing,
            Err(err) => Msg::Fetched(Err(self.say(&err))),
        }
    }

    /// The finished fetch's answer, if it's done.
    pub(crate) fn poll_fetch(&mut self) -> Option<Msg> {
        let result = match self.fetch.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.fetch = None;
                return Some(Msg::Fetched(Err("the fetch stopped".into())));
            }
        };
        self.fetch = None;
        Some(self.fetched(result))
    }

    /// Waits for the running fetch, as the run loop would see it finish.
    pub(crate) fn wait_fetch(&mut self) -> Option<Msg> {
        let result = self.fetch.take()?.recv().ok()?;
        Some(self.fetched(result))
    }

    fn fetched(&mut self, result: dotlens_core::Result<()>) -> Msg {
        let read = result.and_then(|()| self.read());
        Msg::Fetched(read.map(Box::new).map_err(|err| self.say(&err)))
    }

    /// An engine error as the screen says it: every cause, home as `~`, as sentences.
    fn say(&self, err: &Error) -> String {
        error_text(err, &self.ctx.env().home)
    }

    /// Why a folder can't be listed.
    fn unlisted(&self, err: &Error) -> Unlisted {
        match err {
            Error::Read { source, .. } if source.kind() == io::ErrorKind::PermissionDenied => {
                Unlisted::Unreadable("permission denied".into())
            }
            Error::Read { source, .. } => Unlisted::Unreadable(source.to_string()),
            _ => Unlisted::Failed(self.say(err)),
        }
    }

    /// A plan for the screen, or why it couldn't be made.
    fn planned(&self, planned: dotlens_core::Result<Planned>) -> Msg {
        Msg::Planned(planned.map(Box::new).map_err(|err| self.say(&err)))
    }

    /// Everything the screen shows, read again, starting from the machine config, the manifest
    /// and the sync state: another dotlens, or a hand edit, may have changed them. If they no
    /// longer load, the screen keeps what it had.
    fn read(&mut self) -> dotlens_core::Result<crate::app::Data> {
        self.read = true;
        self.ctx.refresh()?;
        load(self.ctx)
    }

    /// True when everything was read again since the last call: the manifest may have changed,
    /// so the watch plan should be made again.
    pub(crate) fn take_read(&mut self) -> bool {
        std::mem::take(&mut self.read)
    }

    /// What to watch, and which changes count, as of the manifest now.
    pub(crate) fn watch_plan(&self) -> dotlens_core::Result<dotlens_core::WatchPlan> {
        self.ctx.watch_plan()
    }

    /// Answers every request, and any the answers lead to, handing the terminal over around
    /// the merge tool.
    pub(crate) fn answer_all(
        &mut self,
        app: &mut App,
        mut handover: impl FnMut(Handover) -> io::Result<()>,
    ) -> io::Result<()> {
        loop {
            let requests = app.take_requests();
            if requests.is_empty() {
                return Ok(());
            }
            for request in requests {
                let fetched = matches!(
                    request,
                    Request::PlanPush | Request::Pull | Request::PullRebase { .. }
                );
                let then_push = matches!(request, Request::PullRebase { push: true });
                // Push and pull fetch too: never two fetches at once.
                if fetched && let Some(msg) = self.wait_fetch() {
                    app.update(msg);
                }
                let msg = match &request {
                    Request::MergeTool { banner, .. } => {
                        handover(Handover::Suspend { banner })?;
                        let msg = self.answer(request);
                        handover(Handover::Resume)?;
                        msg
                    }
                    _ => self.answer(request),
                };
                // Push and pull fetch: when the answer doesn't read everything again itself,
                // read it here, so the header counts what's on the remote now.
                if fetched
                    && !matches!(msg, Msg::Applied { .. })
                    && let Ok(data) = self.read()
                {
                    app.update(Msg::Reloaded(Box::new(data), Reason::Fetch));
                }
                app.update(msg);
                // A rebase from the push plan shows the push again, now that it can go.
                if then_push
                    && app
                        .notice
                        .as_ref()
                        .is_some_and(|n| n.kind == NoticeKind::Done)
                {
                    let msg = self.plan_push();
                    app.update(msg);
                }
            }
        }
    }

    fn answer(&mut self, request: Request) -> Msg {
        match request {
            Request::Search {
                generation,
                from,
                query,
                show_hidden,
            } => self.start_search(generation, from, query, show_hidden),
            Request::StopSearch => {
                self.stop_search();
                Msg::Nothing
            }
            Request::Preview(path) => Msg::Previewed {
                preview: self.ctx.preview(&path).map_err(|err| self.say(&err)),
                path,
            },
            Request::List(dir) => Msg::Listed {
                listing: self
                    .ctx
                    .list_home(dir.as_ref())
                    .map_err(|err| self.unlisted(&err)),
                dir,
            },
            Request::Read { path, repo_path } => {
                let captured = view::last_capture(self.ctx, &repo_path)
                    .map(|last| last.map(|last| (self.readable(last.time), last.machine)))
                    .map_err(|err| self.say(&err));
                let preview = self.ctx.preview(&path).map_err(|err| self.say(&err));
                Msg::Read {
                    path,
                    read: Read { captured, preview },
                }
            }
            Request::Look(path) => Msg::Looked {
                inside: self.ctx.inside(&path).map_err(|err| self.say(&err)),
                path,
            },
            Request::Weigh { choices, nodes } => {
                let outcomes = self.ctx.outcomes(&choices, &nodes);
                let paths = nodes.into_iter().map(|node| node.path);
                Msg::Weighed {
                    outcomes: outcomes
                        .map(|outcomes| paths.zip(outcomes).collect())
                        .map_err(|err| self.say(&err)),
                    choices,
                }
            }
            Request::Plan(write) => {
                let planned = self.plan(write);
                self.planned(planned)
            }
            Request::Merge(repo_path) => {
                self.pending = None;
                let merged = self.ctx.merge(&repo_path, &MergeTool::GitOnly);
                match merged {
                    Ok(Some(merged)) => self.plan_merge(merged, false),
                    Ok(None) => self.planned(self.ask_tool(repo_path)),
                    Err(err) => Msg::Planned(Err(self.say(&err))),
                }
            }
            Request::MergeTool { repo_path, .. } => {
                self.pending = None;
                match self.ctx.merge(&repo_path, &self.tool) {
                    Ok(Some(merged)) => self.plan_merge(merged, true),
                    Ok(None) => Msg::Notice(Notice {
                        kind: NoticeKind::Info,
                        text: format!(
                            "The merge of {} wasn't finished; nothing written.",
                            self.home_path(&repo_path)
                        ),
                        warning: None,
                    }),
                    Err(err) => Msg::Planned(Err(self.say(&err))),
                }
            }
            Request::Backups => Msg::Backups(self.backups().map_err(|err| self.say(&err))),
            Request::PlanUndo(id) => {
                self.pending = None;
                let planned = self.plan_undo(id);
                self.planned(planned)
            }
            Request::PlanPush => {
                self.pending = None;
                self.plan_push()
            }
            Request::Pull => self.pull(false),
            Request::PullRebase { .. } => self.pull(true),
            Request::Fetch => self.start_fetch(),
            Request::Reload => match self.read() {
                Ok(data) => Msg::Reloaded(Box::new(data), Reason::Refresh),
                Err(err) => Msg::Notice(error(format!(
                    "Reading the repo again failed. {}",
                    self.say(&err)
                ))),
            },
            Request::Apply => self.apply(),
        }
    }

    fn plan_push(&mut self) -> Msg {
        let plan = match self.ctx.plan_push() {
            Ok(plan) => plan,
            Err(err) => return Msg::Planned(Err(self.say(&err))),
        };
        if plan.commits().is_empty() {
            return Msg::Notice(Notice {
                kind: NoticeKind::Info,
                text: format!(
                    "Nothing to push: {}/{} has every commit.",
                    plan.remote(),
                    plan.branch()
                ),
                warning: None,
            });
        }
        let view = PushView::new(&plan);
        let times = view
            .commits
            .iter()
            .map(|commit| self.readable(commit.time))
            .collect();
        let incoming = if view.behind > 0 {
            match self.incoming() {
                Ok(incoming) => incoming,
                Err(err) => return Msg::Planned(Err(self.say(&err))),
            }
        } else {
            Vec::new()
        };
        let paths = view
            .commits
            .iter()
            .chain(incoming.iter().map(|(commit, _)| commit))
            .flat_map(|commit| &commit.files)
            .chain(view.findings.iter().map(|found| &found.path));
        let shown = self.shown_all(paths);
        self.pending = Some(Pending::Push(plan));
        Msg::Planned(Ok(Box::new(Planned::Push {
            view,
            times,
            shown,
            incoming,
        })))
    }

    /// The commits the remote has that this machine doesn't, with their times.
    fn incoming(&self) -> dotlens_core::Result<Vec<(CommitInfo, String)>> {
        Ok(self
            .ctx
            .incoming()?
            .into_iter()
            .map(|commit| {
                let time = self.readable(commit.time);
                (commit, time)
            })
            .collect())
    }

    /// Each repo path named as this machine's file, where it is one.
    fn shown_all<'p>(&self, paths: impl Iterator<Item = &'p String>) -> BTreeMap<String, String> {
        paths
            .filter_map(|path| Some((path.clone(), self.shown(path)?)))
            .collect()
    }

    /// A data repo path as the file it stands for, `~/.zshrc` for `base/.zshrc`; `None` for the
    /// repo's own files (`dotlens.toml`).
    fn shown(&self, repo_path: &str) -> Option<String> {
        let (profile, inside) = repo_path.split_once('/')?;
        let known = self
            .ctx
            .manifest()
            .profiles
            .keys()
            .any(|name| name.as_str() == profile);
        known.then(|| format!("~/{inside}"))
    }

    /// Fetches and fast-forwards, then reads everything again; says what came in and what now
    /// waits here.
    fn pull(&mut self, rebase: bool) -> Msg {
        self.pending = None;
        let pulled = if rebase {
            self.ctx.pull_rebase()
        } else {
            self.ctx.pull()
        };
        let outcome = match pulled {
            Ok(outcome) => outcome,
            Err(Error::Diverged { ahead, behind }) => {
                let incoming = match self.incoming() {
                    Ok(incoming) => incoming,
                    Err(err) => return Msg::Notice(error(self.say(&err))),
                };
                let paths = incoming.iter().flat_map(|(commit, _)| &commit.files);
                let shown = self.shown_all(paths);
                return Msg::Planned(Ok(Box::new(Planned::Diverged {
                    ahead,
                    behind,
                    incoming,
                    shown,
                })));
            }
            Err(Error::NoUpstream(_)) => {
                return Msg::Notice(Notice {
                    kind: NoticeKind::Info,
                    text: "Nothing to pull yet: this data repo hasn't been pushed. P pushes it."
                        .into(),
                    warning: None,
                });
            }
            Err(err) => return Msg::Notice(error(self.say(&err))),
        };
        let warning = outcome.unrecorded.as_ref().map(|err| {
            let err = self.say(err);
            format!("Couldn't record which files already match. {err}")
        });
        if outcome.commits.is_empty() {
            return Msg::Notice(Notice {
                kind: NoticeKind::Info,
                text: "Already up to date.".into(),
                warning,
            });
        }
        let machines: BTreeSet<&str> = outcome
            .commits
            .iter()
            .filter_map(|commit| commit.machine.as_deref())
            .collect();
        let mut text = format!("Pulled {}", count(outcome.commits.len(), "commit"));
        if !machines.is_empty() {
            let machines: Vec<&str> = machines.into_iter().collect();
            text.push_str(&format!(" from {}", machines.join(", ")));
        }
        match self.read() {
            Ok(data) => {
                let ahead = data.upstream.map_or(0, |up| up.ahead);
                if rebase && ahead > 0 {
                    let machine = self.ctx.config().machine.to_string();
                    let it = if outcome.commits.len() == 1 {
                        "it"
                    } else {
                        "them"
                    };
                    text.push_str(&format!(", with {machine}'s {ahead} after {it}"));
                }
                text.push('.');
                let (apply, conflicts) =
                    (data.overview.restore.len(), data.overview.conflicts.len());
                // Short, to fit the notice line: "4 files to apply, 1 in Conflicts."
                let mut waiting = Vec::new();
                if apply > 0 {
                    waiting.push(format!("{} to apply", count(apply, "file")));
                }
                if conflicts > 0 {
                    waiting.push(format!("{conflicts} in Conflicts"));
                }
                if !waiting.is_empty() {
                    text.push_str(&format!(" {}.", waiting.join(", ")));
                }
                Msg::Applied {
                    data: Some(Box::new(data)),
                    notice: Notice {
                        kind: NoticeKind::Done,
                        text,
                        warning,
                    },
                }
            }
            Err(err) => Msg::Applied {
                data: None,
                notice: error(format!(
                    "{text}. Then reading the repo failed. {}",
                    self.say(&err)
                )),
            },
        }
    }

    /// Each track's profile: as given, or the profile of the tracked folder around the path,
    /// or this machine's first.
    fn profiles(&self, tracks: &[(HomePath, Option<ProfileName>)]) -> Vec<Track> {
        tracks
            .iter()
            .map(|(path, profile)| {
                let profile = profile.clone();
                let profile = profile.unwrap_or_else(|| self.ctx.profile_for(path));
                Track::new(path.clone(), profile)
            })
            .collect()
    }

    /// A time as this machine's user reads it, against the engine's clock.
    fn readable(&self, at: Timestamp) -> String {
        let now = Timestamp::try_from(self.ctx.env().clock.now()).unwrap_or(at);
        readable(at, now, &self.tz)
    }

    /// Backups, newest first, with what each wrote.
    fn backups(&self) -> dotlens_core::Result<Vec<Backup>> {
        Ok(self
            .ctx
            .backups()?
            .into_iter()
            .map(|backup| Backup {
                at: self.readable(backup.at),
                files: backup.entries.into_iter().map(|entry| entry.path).collect(),
                id: backup.id,
                kind: backup.kind,
            })
            .collect())
    }

    fn plan_undo(&mut self, id: String) -> dotlens_core::Result<Planned> {
        let plan = self.ctx.plan_undo(&id)?;
        let view = UndoView::new(self.ctx, &plan)?;
        let at = self.readable(plan.at);
        self.pending = Some(Pending::Undo {
            id,
            kind: plan.kind,
            at: at.clone(),
        });
        Ok(Planned::Undo { view, at })
    }

    /// "Backup from today 14:32; u to undo.", for the notice after a write that made one.
    fn backup_note(&self, id: &str) -> String {
        let at = self
            .ctx
            .backups()
            .ok()
            .and_then(|backups| backups.into_iter().find(|backup| backup.id == id))
            .map(|backup| self.readable(backup.at));
        match at {
            Some(at) => format!("Backup from {at}; u to undo."),
            None => format!("Backup {id}; u to undo."),
        }
    }

    /// The home path a repo path stands for, as status lists it.
    fn home_path(&self, repo_path: &str) -> String {
        self.ctx
            .status()
            .ok()
            .and_then(|status| {
                status
                    .files
                    .into_iter()
                    .find(|file| file.repo_path == repo_path)
                    .map(|file| file.path.to_string())
            })
            .unwrap_or_else(|| repo_path.to_string())
    }

    fn ask_tool(&self, repo_path: String) -> dotlens_core::Result<Planned> {
        let status = self.ctx.status()?;
        let path = status
            .files
            .into_iter()
            .find(|file| file.repo_path == repo_path)
            .map(|file| file.path)
            .ok_or_else(|| dotlens_core::Error::NotInStatus(repo_path.clone()))?;
        Ok(Planned::AskTool {
            path,
            repo_path,
            tool: self.ctx.merge_tool()?,
        })
    }

    fn plan_merge(&mut self, merged: Merged, from_tool: bool) -> Msg {
        let planned = (|| {
            let lost_base = self.ctx.lost_base(&merged.repo_path)?.is_some();
            let status = self.ctx.status()?;
            let plan = self.ctx.plan_merge(std::slice::from_ref(&merged))?;
            let view = MergeView::new(self.ctx, &plan, &status)?;
            let paths = view
                .items
                .iter()
                .map(|item| item.file.path.clone())
                .collect();
            self.pending = Some(Pending::Merge { plan, paths });
            Ok(Planned::Merge {
                view,
                lost_base,
                from_tool,
            })
        })();
        self.planned(planned)
    }

    fn plan(&mut self, write: Write) -> dotlens_core::Result<Planned> {
        self.pending = None;
        let status = self.ctx.status()?;
        match write.kind {
            WriteKind::Capture | WriteKind::KeepMine => {
                let plan = self.ctx.plan_capture(&write.picks)?;
                let view = CaptureView::new(self.ctx, &plan, &status)?;
                let kind = if write.kind == WriteKind::Capture {
                    CaptureKind::Capture
                } else {
                    CaptureKind::KeepMine
                };
                self.pending = Some(Pending::Capture {
                    plan,
                    kind,
                    items: view
                        .items
                        .iter()
                        .map(|item| item.file.path.clone())
                        .collect(),
                    left_out: left_out(&view.left_out),
                });
                Ok(Planned::Capture(view, kind))
            }
            WriteKind::Choices | WriteKind::Ignore => {
                let mut tracks = self.profiles(&write.tracks);
                let whole =
                    |path: &HomePath| Track::whole(path.clone(), self.ctx.profile_for(path));
                tracks.extend(write.wholes.iter().map(whole));
                let planned = self.ctx.plan_choices(
                    &tracks,
                    &write.picks,
                    &write.ignores,
                    &write.untracks,
                )?;
                self.pending = Some(Pending::Choices {
                    plan: planned.plan,
                    chosen: write.chosen,
                    stopped: stopped(&planned.view.untracks),
                    left_out: left_out(&planned.view.left_out),
                });
                Ok(Planned::Choices {
                    view: planned.view,
                    tracks: write.tracks.into_iter().map(|(path, _)| path).collect(),
                    wholes: write.wholes,
                    warnings: planned.warnings,
                    chosen: write.count,
                    capture_on_track: self.ctx.config().capture_on_track,
                    ignoring: write.kind == WriteKind::Ignore,
                })
            }
            WriteKind::Apply => {
                let plan = self.ctx.plan_restore(&write.picks)?;
                let view = RestoreView::new(self.ctx, &plan, &status)?;
                let deletes = view.items.iter().filter(|item| item.deletes).count();
                self.pending = Some(Pending::Apply {
                    plan,
                    deletes,
                    left_out: left_out(&view.left_out),
                });
                Ok(Planned::Apply(view))
            }
        }
    }

    /// Applies the pending plan, then reads everything again: the screen shows the repo as it
    /// is after, whether the apply worked or not.
    fn apply(&mut self) -> Msg {
        let Some(pending) = self.pending.take() else {
            return Msg::Applied {
                data: None,
                notice: error("Nothing to apply: the plan was closed.".into()),
            };
        };
        let machine = self.ctx.config().machine.to_string();
        let notice = match pending {
            Pending::Capture {
                plan,
                kind,
                items,
                left_out,
            } => self.ctx.apply_capture(plan).map(|_| {
                let text = match (kind, items.as_slice()) {
                    (CaptureKind::KeepMine, [one]) => format!("Kept {machine}'s version of {one}."),
                    (CaptureKind::KeepMine, all) => {
                        format!("Kept {machine}'s version of {}.", count(all.len(), "file"))
                    }
                    (CaptureKind::Capture, all) => {
                        format!("Captured {}.", count(all.len(), "file"))
                    }
                };
                Notice {
                    kind: NoticeKind::Done,
                    text,
                    warning: left_out,
                }
            }),
            Pending::Merge { plan, paths } => self.ctx.apply_merge(plan).map(|outcome| {
                let what = match paths.as_slice() {
                    [one] => one.to_string(),
                    all => count(all.len(), "file"),
                };
                let it = if paths.len() == 1 { "it" } else { "them" };
                let backup = self.backup_note(&outcome.backup);
                Notice {
                    kind: NoticeKind::Done,
                    text: match outcome.commit {
                        Some(_) => format!("Merged {what} and captured {it}. {backup}"),
                        None => format!("Merged {what}. {backup}"),
                    },
                    warning: None,
                }
            }),
            Pending::Apply {
                plan,
                deletes,
                left_out,
            } => self.ctx.apply_restore(plan).map(|outcome| {
                let written = outcome.restored.len().saturating_sub(deletes);
                let done = match (written, deletes) {
                    (n, 0) => format!("Applied {}", count(n, "file")),
                    (0, d) => format!("Deleted {}", count(d, "file")),
                    (n, d) => format!("Applied {} and deleted {d}", count(n, "file")),
                };
                Notice {
                    kind: NoticeKind::Done,
                    text: match outcome.backup {
                        Some(id) => format!("{done}. {}", self.backup_note(&id)),
                        None => format!("{done}."),
                    },
                    warning: left_out,
                }
            }),
            Pending::Choices {
                plan,
                chosen,
                stopped,
                left_out,
            } => self.ctx.apply_capture(plan).map(|outcome| Notice {
                kind: NoticeKind::Done,
                text: saved(chosen, stopped, outcome.captured.len()),
                warning: left_out,
            }),
            Pending::Push(plan) => self.ctx.push(&plan).map(|()| Notice {
                kind: NoticeKind::Done,
                text: format!(
                    "Pushed {} to {}/{}.",
                    count(plan.commits().len(), "commit"),
                    plan.remote(),
                    plan.branch()
                ),
                warning: None,
            }),
            Pending::Undo { id, kind, at } => self.ctx.undo_restore(&id).map(|undone| Notice {
                kind: NoticeKind::Done,
                text: format!(
                    "Put back {} from the {} at {at}.",
                    count(undone.len(), "file"),
                    kind_word(kind)
                ),
                warning: None,
            }),
        }
        .unwrap_or_else(|err| error(self.say(&err)));
        match self.read() {
            Ok(data) => Msg::Applied {
                data: Some(Box::new(data)),
                notice,
            },
            // The apply's own result matters more than why the reread failed.
            Err(_) if notice.kind == NoticeKind::Error => Msg::Applied { data: None, notice },
            Err(err) => Msg::Applied {
                data: None,
                notice: error(format!(
                    "{} Then reading the repo failed. {}",
                    notice.text,
                    self.say(&err)
                )),
            },
        }
    }
}

/// What saving choices did: "Tracked and captured 3 files, ignoring 2 on every machine.",
/// "Tracked 2 files; they wait in Capture."
fn saved((tracked, ignored): (usize, usize), stopped: Option<String>, captured: usize) -> String {
    let mut parts = Vec::new();
    if tracked > 0 {
        let files = count(tracked, "file");
        // A folder chosen to track is one choice; the count is of files captured.
        parts.push(if captured >= tracked {
            format!("tracked and captured {}", count(captured, "file"))
        } else if captured == 0 {
            format!("tracked {files}; they wait in Capture")
        } else {
            format!("tracked {files} and captured {captured}; the rest wait in Capture")
        });
    }
    if ignored > 0 {
        parts.push(format!("ignoring {ignored} on every machine"));
    }
    if let Some(stopped) = stopped {
        parts.push(format!("stopped tracking {stopped}"));
    }
    let text = parts.join(", ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => "Saved.".into(),
    }
}

/// What a save stops tracking, as its notice says it: the path when it's one, else how many files
/// leave the data repo.
fn stopped(stops: &[IgnoreItem]) -> Option<String> {
    let files: usize = stops.iter().map(|stop| stop.removed.len()).sum();
    match stops {
        [] => None,
        [one] => Some(one.path.to_string()),
        // Nothing in them was captured yet.
        several if files == 0 => Some(count(several.len(), "path")),
        _ => Some(count(files, "file")),
    }
}

fn error(text: String) -> Notice {
    Notice {
        kind: NoticeKind::Error,
        text,
        warning: None,
    }
}

/// "1 left out (secret)", "2 left out (secret, too large)".
fn left_out(left_out: &[LeftOutEntry]) -> Option<String> {
    if left_out.is_empty() {
        return None;
    }
    let mut why: Vec<&str> = left_out
        .iter()
        .map(|entry| match entry.reason {
            LeftOutReason::Secrets { .. } => "secret",
            LeftOutReason::TooLarge { .. } => "too large",
            LeftOutReason::RepoLink { .. } => "link into another repo",
            LeftOutReason::Mode { .. } => "permission not committed",
        })
        .collect();
    why.sort_unstable();
    why.dedup();
    Some(format!("{} left out ({})", left_out.len(), why.join(", ")))
}

#[cfg(test)]
mod cant_compare_tests;
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod new_file_tests;
#[cfg(test)]
mod sync_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tracked_tests;
#[cfg(test)]
mod tree_tests;
#[cfg(test)]
mod tree_words_tests;
#[cfg(test)]
mod uncommitted_mode_tests;
