//! The screen's only caller of the engine: answers what `App` asks for, and holds a plan from
//! the moment it's shown until it's confirmed, so what's applied is what was shown.

use std::collections::BTreeSet;
use std::io;

use dotlens_core::{
    BackupKind, CapturePlan, CaptureView, Context, Error, HomePath, LeftOutReason, MergePlan,
    MergeTool, MergeView, Merged, ProfileName, PushPlan, PushView, RestorePlan, RestoreView,
    UndoView,
};
use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::app::{
    App, Backup, Msg, Notice, NoticeKind, Planned, Reason, Request, Write, WriteKind,
};
use crate::feedback::error_text;
use crate::load;
use crate::plans::{CaptureKind, count, kind_word};
use crate::time::readable;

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
        chosen: (usize, usize, usize),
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
        }
    }

    /// An engine error as the screen says it: every cause, home as `~`, as sentences.
    fn say(&self, err: &Error) -> String {
        error_text(err, &self.ctx.env().home)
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
                let fetched = matches!(request, Request::PlanPush | Request::Pull);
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
            }
        }
    }

    fn answer(&mut self, request: Request) -> Msg {
        match request {
            Request::List(dir) => Msg::Listed {
                listing: self
                    .ctx
                    .list_home(dir.as_ref())
                    .map_err(|err| self.say(&err)),
                dir,
            },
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
            Request::Pull => self.pull(),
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
        let paths = view
            .commits
            .iter()
            .flat_map(|commit| &commit.files)
            .chain(view.findings.iter().map(|found| &found.path));
        let shown = paths
            .filter_map(|path| Some((path.clone(), self.shown(path)?)))
            .collect();
        self.pending = Some(Pending::Push(plan));
        Msg::Planned(Ok(Box::new(Planned::Push { view, times, shown })))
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
    fn pull(&mut self) -> Msg {
        self.pending = None;
        let outcome = match self.ctx.pull() {
            Ok(outcome) => outcome,
            Err(Error::Diverged { ahead, behind }) => {
                return Msg::Planned(Ok(Box::new(Planned::Diverged { ahead, behind })));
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
        if outcome.commits.is_empty() {
            return Msg::Notice(Notice {
                kind: NoticeKind::Info,
                text: "Already up to date.".into(),
                warning: None,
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
        text.push('.');
        match self.read() {
            Ok(data) => {
                let (apply, conflicts) =
                    (data.overview.restore.len(), data.overview.conflicts.len());
                if apply > 0 {
                    text.push_str(&format!(" {} to apply.", count(apply, "file")));
                }
                if conflicts > 0 {
                    text.push_str(&format!(
                        " {} changed on both sides; see Conflicts.",
                        count(conflicts, "file")
                    ));
                }
                Msg::Applied {
                    data: Some(Box::new(data)),
                    notice: Notice {
                        kind: NoticeKind::Done,
                        text,
                        warning: None,
                    },
                }
            }
            Err(err) => Msg::Applied {
                data: None,
                notice: error(format!(
                    "{text} Then reading the repo failed. {}",
                    self.say(&err)
                )),
            },
        }
    }

    /// Each track's profile: as given, or the profile of the tracked folder around the path,
    /// or this machine's first.
    fn profiles(&self, tracks: &[(HomePath, Option<ProfileName>)]) -> Vec<(HomePath, ProfileName)> {
        let config = self.ctx.config();
        tracks
            .iter()
            .map(|(path, profile)| {
                let profile = profile.clone().unwrap_or_else(|| {
                    self.ctx
                        .manifest()
                        .entries
                        .iter()
                        .filter(|entry| config.profiles.contains(&entry.profile))
                        .find(|entry| entry.target.contains(path))
                        .map_or_else(|| config.profiles[0].clone(), |e| e.profile.clone())
                });
                (path.clone(), profile)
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
                    left_out: left_out(&view),
                });
                Ok(Planned::Capture(view, kind))
            }
            WriteKind::Choices => {
                let tracks = self.profiles(&write.tracks);
                let planned = self.ctx.plan_choices(
                    &tracks,
                    &write.picks,
                    &write.ignores,
                    &write.untracks,
                )?;
                self.pending = Some(Pending::Choices {
                    plan: planned.plan,
                    chosen: write.chosen,
                    left_out: left_out(&planned.view),
                });
                Ok(Planned::Choices {
                    view: planned.view,
                    tracks: write.tracks.into_iter().map(|(path, _)| path).collect(),
                    warnings: planned.warnings,
                    chosen: write.count,
                    capture_on_track: self.ctx.config().capture_on_track,
                })
            }
            WriteKind::Apply => {
                let plan = self.ctx.plan_restore(&write.picks)?;
                let view = RestoreView::new(self.ctx, &plan, &status)?;
                let deletes = view.items.iter().filter(|item| item.deletes).count();
                self.pending = Some(Pending::Apply { plan, deletes });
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
            Pending::Apply { plan, deletes } => self.ctx.apply_restore(plan).map(|outcome| {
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
                    warning: None,
                }
            }),
            Pending::Choices {
                plan,
                chosen,
                left_out,
            } => self.ctx.apply_capture(plan).map(|outcome| Notice {
                kind: NoticeKind::Done,
                text: saved(chosen, outcome.captured.len()),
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
fn saved((tracked, ignored, stopped): (usize, usize, usize), captured: usize) -> String {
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
    if stopped > 0 {
        let entries = if stopped == 1 {
            "1 entry".to_string()
        } else {
            format!("{stopped} entries")
        };
        parts.push(format!("stopped tracking {entries}"));
    }
    let text = parts.join(", ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => "Saved.".into(),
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
fn left_out(view: &CaptureView) -> Option<String> {
    if view.left_out.is_empty() {
        return None;
    }
    let mut why: Vec<&str> = view
        .left_out
        .iter()
        .map(|entry| match entry.reason {
            LeftOutReason::Secrets { .. } => "secret",
            LeftOutReason::TooLarge { .. } => "too large",
        })
        .collect();
    why.sort_unstable();
    why.dedup();
    Some(format!(
        "{} left out ({})",
        view.left_out.len(),
        why.join(", ")
    ))
}

#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod sync_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tree_tests;
#[cfg(test)]
mod undecided_tests;
