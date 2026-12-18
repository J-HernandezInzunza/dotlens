//! Live refresh: paths the file-system watcher reports, judged by the engine's watch plan and
//! debounced, so a burst of writes (an app saving its settings) reads everything again once.
//! Time comes in as `Instant`s, so the tests set it.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use dotlens_core::WatchPlan;

use crate::app::{Notice, NoticeKind};

/// How long the disk stays quiet before the screen reads it again.
pub(crate) const QUIET: Duration = Duration::from_millis(300);
/// How often the loop looks for changes while nothing is waiting.
pub(crate) const POLL: Duration = Duration::from_millis(100);

pub(crate) struct Live {
    paths: Receiver<PathBuf>,
    plan: Option<WatchPlan>,
    /// When the last change that counts came in, while a refresh is waiting.
    last: Option<Instant>,
}

impl Live {
    pub(crate) fn new(paths: Receiver<PathBuf>) -> Live {
        Live {
            paths,
            plan: None,
            last: None,
        }
    }

    /// Judge changes by this plan from now on: made after every read, since the manifest may
    /// have changed.
    pub(crate) fn set_plan(&mut self, plan: WatchPlan) {
        self.plan = Some(plan);
    }

    /// Takes every path reported since the last call; true once a change that counts is
    /// `QUIET` old, with nothing after it.
    pub(crate) fn due(&mut self, now: Instant) -> bool {
        // Every path is taken, even after one counts, so a burst ends here.
        let mut counts = false;
        for path in self.paths.try_iter() {
            counts = counts
                || self
                    .plan
                    .as_ref()
                    .is_some_and(|plan| plan.affects_status(&path));
        }
        if counts {
            self.last = Some(now);
        }
        match self.last {
            Some(last) if now.duration_since(last) >= QUIET => {
                self.last = None;
                true
            }
            _ => false,
        }
    }

    /// How long the loop may wait for a key before calling `due` again.
    pub(crate) fn wait(&self, now: Instant) -> Duration {
        match self.last {
            Some(last) => QUIET.saturating_sub(now.duration_since(last)),
            None => POLL,
        }
    }
}

/// How long a success or an info notice stays. Errors stay until the next notice.
pub(crate) const NOTICE: Duration = Duration::from_secs(8);

/// When the notice on screen came up, to clear it once it's old.
#[derive(Default)]
pub(crate) struct Expiry {
    shown: Option<(Notice, Instant)>,
}

impl Expiry {
    /// True when `notice`, the one on screen now, should be cleared.
    pub(crate) fn due(&mut self, notice: Option<&Notice>, now: Instant) -> bool {
        let Some(notice) = notice else {
            self.shown = None;
            return false;
        };
        match &self.shown {
            Some((shown, since)) if shown == notice => {
                notice.kind != NoticeKind::Error && now.duration_since(*since) >= NOTICE
            }
            _ => {
                self.shown = Some((notice.clone(), now));
                false
            }
        }
    }
}

#[cfg(test)]
mod tests;
