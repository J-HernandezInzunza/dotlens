//! The screen's only caller of the engine: answers what `App` asks for, and holds a plan from
//! the moment it's shown until it's confirmed, so what's applied is what was shown.

use dotlens_core::{
    CapturePlan, CaptureView, Context, HomePath, LeftOutReason, RestorePlan, RestoreView,
};

use crate::app::{App, Msg, Notice, NoticeKind, Planned, Request, Write, WriteKind};
use crate::load;
use crate::plans::{CaptureKind, count};

pub(crate) struct Engine<'a> {
    ctx: &'a mut Context,
    /// The plan on screen, waiting for its confirm.
    pending: Option<Pending>,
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
    Restore(RestorePlan),
}

impl<'a> Engine<'a> {
    pub(crate) fn new(ctx: &'a mut Context) -> Engine<'a> {
        Engine { ctx, pending: None }
    }

    /// Answers every request, and any the answers lead to.
    pub(crate) fn answer_all(&mut self, app: &mut App) {
        loop {
            let requests = app.take_requests();
            if requests.is_empty() {
                return;
            }
            for request in requests {
                app.update(self.answer(request));
            }
        }
    }

    fn answer(&mut self, request: Request) -> Msg {
        match request {
            Request::List(dir) => Msg::Listed {
                listing: self
                    .ctx
                    .list_home(dir.as_ref())
                    .map_err(|err| err.to_string()),
                dir,
            },
            Request::Plan(write) => Msg::Planned(self.plan(write).map_err(|err| err.to_string())),
            Request::Apply => self.apply(),
        }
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
            WriteKind::Restore => {
                let plan = self.ctx.plan_restore(&write.picks)?;
                let view = RestoreView::new(self.ctx, &plan, &status)?;
                self.pending = Some(Pending::Restore(plan));
                Ok(Planned::Restore(view))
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
            Pending::Restore(plan) => self.ctx.apply_restore(plan).map(|outcome| {
                let n = count(outcome.restored.len(), "file");
                Notice {
                    kind: NoticeKind::Done,
                    text: match outcome.backup {
                        Some(_) => format!("Restored {n}, after a backup."),
                        None => format!("Restored {n}."),
                    },
                    warning: None,
                }
            }),
        }
        .unwrap_or_else(|err| error(err.to_string()));
        match load(self.ctx) {
            Ok(data) => Msg::Applied {
                data: Some(Box::new(data)),
                notice,
            },
            // The apply's own result matters more than why the reread failed.
            Err(_) if notice.kind == NoticeKind::Error => Msg::Applied { data: None, notice },
            Err(err) => Msg::Applied {
                data: None,
                notice: error(format!(
                    "{} Then reading the repo failed: {err}",
                    notice.text
                )),
            },
        }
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
mod tests;
