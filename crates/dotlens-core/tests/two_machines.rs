//! Everyday steps in random order on two machines that share a remote, checked against the promise
//! dotlens makes: no edit is overwritten or dropped unless dotlens reported a conflict, or its
//! plan showed it.
//!
//! The rule, checked after every step. For each file, each machine has *seen* one version: the
//! last one its own copy and the data repo agreed on, when dotlens last ran there. An edit is
//! *unseen* when a copy differs from that version. Then:
//!
//! 1. What dotlens says about a file is what happened: "changed here" when only this machine's
//!    copy has an unseen edit, "changed there" when only the data repo's has one, a conflict when
//!    both do, in sync when the copies are the same. Nothing reads as changed that nobody changed.
//! 2. A capture replaces the data repo's version, and an apply replaces this machine's. When the
//!    version replaced has an unseen edit, a capture or apply of everything never touches it. It
//!    takes naming that file (`--keep-live`, `--take-snapshot`), and a plan that says *that side*
//!    changed, with the lines and the permission that go. A plan that says "changed here" while it
//!    drops the other machine's edit has shown nothing.
//! 3. A merge, in `apply --merge` or in `pull --rebase`, asks nobody about the edits it joins, so
//!    its result holds every one of both machines', and nothing else. The exception is a change both had captured:
//!    each knows that one, and may have moved on from it.
//! 4. A push only adds to what the machine pulled, and a step touches nothing else.
//!
//! At the end both machines sync until nothing is left, and must hold the same files.
//!
//! It runs the engine, as the full-screen view does, and picks files as the commands do. So it
//! doesn't cover the commands' own words and flags, questions on a terminal, or a view kept open
//! while files change. Hand edits in the data repo are left out on purpose, so a sequence ends
//! where `pull --rebase` says to resolve a conflict with git.
//!
//! See CONTRIBUTING.md for a longer run.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, Permissions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use dotlens_core::{
    Action, CaptureView, Context, Env, Error, FileDiff, FileStatus, FixedClock, HomePath, LineKind,
    MachineName, MergeTool, Overview, Pick, ProfileName, RestoreView, Row, Side, StartProfile,
    State, Status, clone_repo, init,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestCaseError, TestError, TestRng, TestRunner};
use tempfile::TempDir;

const MACHINES: [&str; 2] = ["mini", "laptop"];
const FOLDER: &str = ".config/app";
/// Both machines start with the first two in sync; nobody has the third yet.
const FILES: [&str; 3] = ["one", "two", "three"];

/// What CI runs: the same sequences every time. With this seed they find both bugs known to need
/// an unusual order, when their fixes are taken out: a pull that doesn't record what matches, and
/// a rebase that lets git guess renames.
const SEED: u64 = 20;
const SEQUENCES: u32 = 12;
const WORKERS: u64 = 4;

/// One version of a file. The lines are far enough apart for git to merge an edit to each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Version {
    top: u8,
    bottom: u8,
    /// 0600 rather than 0644.
    private: bool,
}

/// What one place holds of a file; `None` when it isn't there.
type Held = Option<Version>;
type Files = [Held; FILES.len()];

const FIRST: Version = Version {
    top: 0,
    bottom: 0,
    private: false,
};

const START: Files = [Some(FIRST), Some(FIRST), None];

impl Version {
    fn text(&self) -> String {
        format!("top {}\n-\n-\n-\nbottom {}\n", self.top, self.bottom)
    }

    fn mode(&self) -> u32 {
        if self.private { 0o600 } else { 0o644 }
    }

    fn read(text: &str, mode: u32) -> Option<Version> {
        let mut lines = text.lines();
        let version = Version {
            top: lines.next()?.strip_prefix("top ")?.parse().ok()?,
            bottom: lines.last()?.strip_prefix("bottom ")?.parse().ok()?,
            private: mode == 0o600,
        };
        (version.text() == text && version.mode() == mode).then_some(version)
    }
}

/// What `side` changed since `before` that none of `results` has: each line and the permission by
/// itself. A deletion is only kept where the file is gone.
fn lost(before: Held, side: Held, results: &[Held]) -> Vec<&'static str> {
    type Part = (&'static str, fn(Version) -> u8);
    let parts: [Part; 3] = [
        ("top line", |version| version.top),
        ("bottom line", |version| version.bottom),
        ("permission", |version| version.private as u8),
    ];
    let is_lost = |(_, part): &Part| {
        let changed = side.map(part);
        changed != before.map(part) && results.iter().all(|held| held.map(part) != changed)
    };
    let gone = parts.into_iter().filter(is_lost);
    gone.map(|(name, _)| name).collect()
}

#[derive(Debug, Clone, Copy)]
enum Do {
    /// Writes a line, making the file when it isn't there.
    Edit {
        file: usize,
        top: bool,
        to: u8,
    },
    /// Makes the file the same as on the other machine by hand, as people do.
    SameEdit(usize),
    Chmod(usize),
    Delete(usize),
    /// Gives a file a name nobody has, when there is one.
    Move(usize),
    Capture,
    Push,
    Pull,
    PullRebase,
    Apply,
    KeepLive(usize),
    TakeSnapshot(usize),
    Merge(usize),
}

/// A step, and the machine it's on.
type Step = (usize, Do);

/// What someone does at one machine before going to the other one. Each part is optional, so visits
/// in a row still make every order there is.
fn visit(machine: usize) -> impl Strategy<Value = Vec<Step>> {
    // The first file most often, so the machines meet on it.
    let file = || prop_oneof![5 => Just(0usize), 2 => Just(1), 2 => Just(2)];
    let edits = || {
        let line = prop_oneof![2 => Just(0u8), 3 => Just(1), 1 => Just(2)];
        prop_oneof![
            4 => (file(), prop::bool::weighted(0.7), line)
                .prop_map(|(file, top, to)| Do::Edit { file, top, to }),
            3 => file().prop_map(Do::SameEdit),
            1 => file().prop_map(Do::Chmod),
            1 => file().prop_map(Do::Delete),
            2 => file().prop_map(Do::Move),
        ]
    };
    let pull = prop_oneof![Just(Do::Pull), Just(Do::PullRebase)];
    let settle = prop_oneof![
        3 => Just(Do::Apply),
        1 => file().prop_map(Do::KeepLive),
        1 => file().prop_map(Do::TakeSnapshot),
        1 => file().prop_map(Do::Merge),
    ];
    let maybe = prop::option::weighted::<BoxedStrategy<Do>>;
    let visit = (
        prop::collection::vec(edits(), 0..3),
        maybe(0.6, pull.boxed()),
        maybe(0.4, settle.boxed()),
        maybe(0.4, edits().boxed()),
        maybe(0.6, Just(Do::Capture).boxed()),
        maybe(0.7, Just(Do::Push).boxed()),
    );
    visit.prop_map(move |(mut steps, pull, settle, again, capture, push)| {
        steps.extend([pull, settle, again, capture, push].into_iter().flatten());
        steps.into_iter().map(|step| (machine, step)).collect()
    })
}

/// One machine, and what the test knows about it.
struct Machine {
    name: &'static str,
    env: Env,
    live: Files,
    /// The last version of each file its own copy and the data repo agreed on.
    seen: Files,
    /// The data repo here.
    repo: Files,
    /// How much of the remote's history this machine has.
    pulled: usize,
    /// The data repo after each capture that isn't pushed yet.
    captured: Vec<Files>,
}

struct World {
    /// Removed with everything in it at the end.
    _dir: TempDir,
    machines: [Machine; 2],
    /// The remote after each capture pushed to it, from the start.
    remote: Vec<Files>,
    /// What was done, for a failure to print.
    log: Vec<String>,
}

/// A broken promise, in words.
type Checked<T = ()> = Result<T, String>;

fn failed(err: Error) -> String {
    format!("dotlens failed: {err}")
}

/// Two machines in sync, made once and copied for each sequence.
struct Start {
    dir: TempDir,
    git: PathBuf,
}

impl Start {
    fn new() -> Start {
        let dir = TempDir::new().unwrap();
        let start = Start {
            git: isolated_git(dir.path()),
            dir,
        };
        let world = start.dir.path().join("world");
        for name in MACHINES {
            let folder = world.join(name).join(FOLDER);
            fs::create_dir_all(&folder).unwrap();
            for (file, held) in FILES.iter().zip(START) {
                write(&folder.join(file), held);
            }
        }
        start.git(&world, &["init", "-q", "--bare", "-b", "main", "hub.git"]);
        let hub = world.join("hub.git");
        let base = ProfileName::try_from("base".to_string()).unwrap();
        let name = |machine: usize| MachineName::try_from(MACHINES[machine].to_string()).unwrap();
        // The remote's place seen from a data repo, so it's still right in a copy.
        let remote = "../../hub.git";

        let mini = start.env(&world, MACHINES[0]);
        let repo = mini.home.join("dotfiles");
        let mut ctx = init(mini, &repo, name(0), base.clone()).unwrap();
        let target = HomePath::try_from(format!("~/{FOLDER}")).unwrap();
        let plan = ctx.plan_track(&target, &base).unwrap();
        ctx.apply_track(plan).unwrap();
        start.git(&repo, &["remote", "add", "origin", remote]);
        ctx.push(&ctx.plan_push().unwrap()).unwrap();

        let laptop = start.env(&world, MACHINES[1]);
        let repo = laptop.home.join("dotfiles");
        let cloned = clone_repo(&laptop, hub.to_str().unwrap(), &repo).unwrap();
        let base = StartProfile::Existing(base);
        let mut ctx = cloned.set_up(laptop, name(1), base).unwrap();
        start.git(&repo, &["remote", "set-url", "origin", remote]);
        ctx.record_matching().unwrap();
        start
    }

    fn env(&self, world: &Path, name: &str) -> Env {
        let home = world.join(name);
        let env = Env::from_vars(|var| (var == "HOME").then(|| OsString::from(&home))).unwrap();
        Env {
            git: self.git.clone(),
            clock: Arc::new(FixedClock(UNIX_EPOCH + Duration::from_secs(1_765_000_000))),
            ..env
        }
    }

    fn git(&self, dir: &Path, args: &[&str]) {
        run(Command::new(&self.git).arg("-C").arg(dir).args(args));
    }
}

impl World {
    fn new(start: &Start) -> World {
        let dir = TempDir::new().unwrap();
        let world = dir.path().join("world");
        run(Command::new("cp")
            .arg("-Rp")
            .arg(start.dir.path().join("world"))
            .arg(&world));
        let machines = MACHINES.map(|name| Machine {
            name,
            env: start.env(&world, name),
            live: START,
            seen: START,
            repo: START,
            pulled: 1,
            captured: Vec::new(),
        });
        World {
            _dir: dir,
            machines,
            remote: vec![START],
            log: Vec::new(),
        }
    }

    /// Takes one step. One with nothing to do is skipped, to spend the time on the others; what
    /// dotlens says is checked at the next one. `false` when git is needed by hand to go on.
    fn take(&mut self, machine: usize, step: Do) -> Checked<bool> {
        let other = self.machines[1 - machine].live;
        let machine = &mut self.machines[machine];
        let skip = match step {
            Do::Capture => !machine.any((true, false)),
            Do::Apply => !machine.any((false, true)),
            Do::KeepLive(file) => !machine.changed(file).1,
            Do::TakeSnapshot(file) => !machine.changed(file).0,
            Do::Merge(file) => machine.changed(file) != (true, true),
            Do::Push => machine.captured.is_empty(),
            Do::Pull | Do::PullRebase => machine.pulled == self.remote.len(),
            _ => false,
        };
        if skip {
            return Ok(true);
        }
        let log = &mut self.log;
        match step {
            Do::Edit { file, top, to } => {
                let before = machine.live[file];
                let mut after = before.unwrap_or(FIRST);
                match top {
                    true => after.top = to,
                    false => after.bottom = to,
                }
                machine.person_writes(log, file, Some(after));
            }
            Do::Chmod(file) => {
                let after = machine.live[file].map(|version| Version {
                    private: !version.private,
                    ..version
                });
                machine.person_writes(log, file, after);
            }
            Do::SameEdit(file) => machine.person_writes(log, file, other[file]),
            Do::Delete(file) => machine.person_writes(log, file, None),
            Do::Move(file) => {
                let free = (0..FILES.len()).find(|to| machine.live[*to].is_none());
                if let (Some(to), Some(version)) = (free, machine.live[file]) {
                    machine.person_writes(log, file, None);
                    machine.person_writes(log, to, Some(version));
                }
            }
            Do::Capture => machine.capture(log, None)?,
            Do::KeepLive(file) => machine.capture(log, Some(file))?,
            Do::Apply => machine.apply(log, None)?,
            Do::TakeSnapshot(file) => machine.apply(log, Some(file))?,
            Do::Merge(file) => {
                machine.merge(log, file)?;
            }
            Do::Push => machine.push(log, &mut self.remote)?,
            Do::Pull => return machine.pull(log, &self.remote, false),
            Do::PullRebase => return machine.pull(log, &self.remote, true),
        }
        Ok(true)
    }

    /// Syncs both machines until nothing is left, then compares them. A conflict is merged when
    /// git can, and otherwise settled each way in turn.
    fn sync_all(&mut self) -> Checked<bool> {
        self.log
            .push("then both sync until nothing is left:".into());
        let mut keep_live = true;
        for turn in 0.. {
            let done = |machine: &Machine| {
                machine.pulled == self.remote.len()
                    && machine.captured.is_empty()
                    && (0..FILES.len()).all(|file| machine.changed(file) == (false, false))
            };
            if self.machines.iter().all(done) {
                break;
            }
            if turn == 12 {
                return Err("the machines never settle".into());
            }
            let machine = &mut self.machines[turn % 2];
            if !machine.pull(&mut self.log, &self.remote, true)? {
                return Ok(false);
            }
            if machine.any((false, true)) {
                machine.apply(&mut self.log, None)?;
            }
            for file in 0..FILES.len() {
                if machine.changed(file) == (true, true) && !machine.merge(&mut self.log, file)? {
                    match keep_live {
                        true => machine.capture(&mut self.log, Some(file))?,
                        false => machine.apply(&mut self.log, Some(file))?,
                    };
                    keep_live = !keep_live;
                }
            }
            if machine.any((true, false)) {
                machine.capture(&mut self.log, None)?;
            }
            if !machine.captured.is_empty() {
                machine.push(&mut self.log, &mut self.remote)?;
            }
        }
        let [mini, laptop] = &self.machines;
        for (file, name) in FILES.iter().enumerate() {
            let (here, there) = (mini.live[file], laptop.live[file]);
            if here != there {
                return Err(format!(
                    "nothing is left to sync, but {name} is {} on mini and {} on laptop",
                    Shown(here),
                    Shown(there)
                ));
            }
        }
        for machine in &self.machines {
            machine.look()?;
        }
        Ok(true)
    }
}

/// Whose version a step replaced.
enum Replaced {
    ThisMachines,
    DataRepos,
}

/// What a plan showed about one file before it ran.
struct Planned {
    file: usize,
    state: State,
    diff: FileDiff,
}

/// Whether a state says that this machine's copy changed, and that the data repo's did.
fn says(state: State) -> (bool, bool) {
    match state {
        State::Clean { .. } => (false, false),
        State::ChangedHere { .. } | State::DeletedHere | State::Untracked => (true, false),
        State::ChangedThere { .. } | State::DeletedThere | State::MissingHere => (false, true),
        State::Conflict { .. } => (true, true),
    }
}

impl Machine {
    fn person_writes(&mut self, log: &mut Vec<String>, file: usize, after: Held) {
        let before = self.live[file];
        if before == after {
            return;
        }
        write(&self.env.home.join(FOLDER).join(FILES[file]), after);
        self.live[file] = after;
        let (name, file) = (self.name, FILES[file]);
        log.push(match (before, after) {
            (None, _) => format!("{name}: create {file}: {}", Shown(after)),
            (_, None) => format!("{name}: delete {file}"),
            (Some(a), Some(b)) if a.private != b.private => {
                format!("{name}: chmod {:04o} {file}", b.mode())
            }
            _ => format!("{name}: edit {file}: {} -> {}", Shown(before), Shown(after)),
        });
    }

    /// Which copies of a file have an edit the other side hasn't: this machine's, the data repo's.
    fn changed(&self, file: usize) -> (bool, bool) {
        let (live, repo, seen) = (self.live[file], self.repo[file], self.seen[file]);
        match live == repo {
            true => (false, false),
            false => (live != seen, repo != seen),
        }
    }

    fn any(&self, changed: (bool, bool)) -> bool {
        (0..FILES.len()).any(|file| self.changed(file) == changed)
    }

    /// Starts dotlens and compares, as every command does, and checks what it says of each file.
    fn look(&self) -> Checked<(Context, Status)> {
        let ctx = Context::load(self.env.clone()).map_err(failed)?;
        let status = ctx.status().map_err(failed)?;
        if !status.issues.is_empty() {
            return Err(format!("{} can't compare: {:?}", self.name, status.issues));
        }
        for (file, name) in FILES.iter().enumerate() {
            let (live, repo, seen) = (self.live[file], self.repo[file], self.seen[file]);
            let state = status.files.iter().find(|f| f.repo_path == repo_path(file));
            let state = state.map_or(State::Clean { record_base: false }, |f| f.state);
            let happened = self.changed(file);
            if says(state) != happened {
                let what = match happened {
                    (false, false) => "nothing differs",
                    (true, false) => "only this machine changed it",
                    (false, true) => "only the other machine changed it",
                    (true, true) => "both machines changed it",
                };
                return Err(format!(
                    "on {}, {name} reads as \"{}\", but {what}: it has {}, the data repo {}, and they last agreed on {}",
                    self.name,
                    state.name(),
                    Shown(live),
                    Shown(repo),
                    Shown(seen)
                ));
            }
        }
        Ok((ctx, status))
    }

    /// `dotlens capture`, saying yes to new files; or `--keep-live` for one file.
    fn capture(&mut self, log: &mut Vec<String>, keep_live: Option<usize>) -> Checked {
        let (mut ctx, status) = self.look()?;
        let picks = picks(&ctx, &status, |row| match keep_live {
            Some(file) => offered(row, file, Action::KeepLive),
            None if row.file.state == State::Untracked => Some(Action::Track),
            None => row.capture,
        });
        if picks.is_empty() {
            return Ok(());
        }
        let plan = ctx.plan_capture(&picks).map_err(failed)?;
        let view = CaptureView::new(&ctx, &plan, &status).map_err(failed)?;
        let items = view.items.into_iter();
        let planned: Vec<Planned> = items.map(|i| Planned::new(&i.file, i.diff)).collect();
        let flag = keep_live.map_or("", |_| " --keep-live");
        log.push(format!("{}: capture{flag}{}", self.name, listed(&planned)));
        ctx.apply_capture(plan).map_err(failed)?;

        let mut wanted = self.repo;
        for item in &planned {
            wanted[item.file] = self.live[item.file];
            self.may_replace(Replaced::DataRepos, item, keep_live.is_some())?;
        }
        self.wrote(&ctx, self.live, wanted)?;
        self.captured.push(self.repo);
        Ok(())
    }

    /// `dotlens apply`, or `--take-snapshot` for one file.
    fn apply(&mut self, log: &mut Vec<String>, take_snapshot: Option<usize>) -> Checked {
        let (mut ctx, status) = self.look()?;
        let picks = picks(&ctx, &status, |row| match (take_snapshot, row.file.state) {
            (Some(file), State::DeletedHere) => offered(row, file, Action::Restore),
            (Some(file), _) => offered(row, file, Action::TakeSnapshot),
            (None, _) => row.restore,
        });
        if picks.is_empty() {
            return Ok(());
        }
        let plan = ctx.plan_restore(&picks).map_err(failed)?;
        let view = RestoreView::new(&ctx, &plan, &status).map_err(failed)?;
        let items = view.items.into_iter();
        let planned: Vec<Planned> = items.map(|i| Planned::new(&i.file, i.diff)).collect();
        let flag = take_snapshot.map_or("", |_| " --take-snapshot");
        log.push(format!("{}: apply{flag}{}", self.name, listed(&planned)));
        ctx.apply_restore(plan).map_err(failed)?;

        let mut wanted = self.live;
        for item in &planned {
            wanted[item.file] = self.repo[item.file];
            self.may_replace(Replaced::ThisMachines, item, take_snapshot.is_some())?;
        }
        self.wrote(&ctx, wanted, self.repo)?;
        Ok(())
    }

    /// `dotlens apply --merge` for one file, when git can merge it alone.
    fn merge(&mut self, log: &mut Vec<String>, file: usize) -> Checked<bool> {
        let (mut ctx, status) = self.look()?;
        let picks = picks(&ctx, &status, |row| offered(row, file, Action::Merge));
        if picks.is_empty() {
            return Ok(false);
        }
        let merged = ctx.merge(&repo_path(file), &MergeTool::GitOnly);
        let Some(merged) = merged.map_err(failed)? else {
            return Ok(false);
        };
        let plan = ctx.plan_merge(&[merged]).map_err(failed)?;
        log.push(format!("{}: apply --merge {}", self.name, FILES[file]));
        ctx.apply_merge(plan).map_err(failed)?;

        let (result, _) = on_disk(&ctx)?;
        let (live, repo, seen) = (self.live[file], self.repo[file], self.seen[file]);
        let dropped = [live, repo].map(|side| lost(seen, side, &[result[file]]));
        if dropped.iter().any(|parts| !parts.is_empty()) {
            return Err(format!(
                "the merge of {} dropped an edit: {} and {}, from {}, became {}",
                FILES[file],
                Shown(live),
                Shown(repo),
                Shown(seen),
                Shown(result[file])
            ));
        }
        let (mut live, mut wanted) = (self.live, self.repo);
        live[file] = result[file];
        wanted[file] = result[file];
        self.wrote(&ctx, live, wanted)?;
        self.captured.push(self.repo);
        Ok(true)
    }

    fn push(&mut self, log: &mut Vec<String>, remote: &mut Vec<Files>) -> Checked {
        let ctx = Context::load(self.env.clone()).map_err(failed)?;
        let plan = ctx.plan_push().map_err(failed)?;
        if plan.commits().is_empty() {
            // A rebase left out captures the remote has already.
            self.captured.clear();
            return Ok(());
        }
        match ctx.push(&plan) {
            Ok(()) => log.push(format!("{}: push", self.name)),
            Err(Error::RemoteAhead { .. }) => {
                log.push(format!("{}: push (refused: pull first)", self.name));
                return Ok(());
            }
            Err(err) => return Err(failed(err)),
        }
        if self.pulled != remote.len() {
            return Err("the push dropped commits this machine hadn't pulled".into());
        }
        remote.append(&mut self.captured);
        self.pulled = remote.len();
        Ok(())
    }

    /// `false` when git can't put this machine's captures after the remote's, and says to resolve
    /// it by hand.
    fn pull(&mut self, log: &mut Vec<String>, remote: &[Files], rebase: bool) -> Checked<bool> {
        let mut ctx = Context::load(self.env.clone()).map_err(failed)?;
        let command = if rebase { "pull --rebase" } else { "pull" };
        let pulled = match rebase {
            true => ctx.pull_rebase(),
            false => ctx.pull(),
        };
        let (note, new) = match &pulled {
            Ok(outcome) => match &outcome.unrecorded {
                Some(err) => return Err(format!("the pull recorded nothing: {err}")),
                None => ("", !outcome.commits.is_empty()),
            },
            Err(Error::Diverged { .. }) => (" (refused: both have new commits)", false),
            Err(Error::RebaseConflict(_)) => (" (refused: resolve the conflict with git)", false),
            Err(err) => return Err(format!("dotlens failed: {err}")),
        };
        log.push(format!("{}: {command}{note}", self.name));

        // It records what matches before the repo moves, and again after.
        self.agree();
        let (_, repo) = on_disk(&ctx)?;
        if !new {
            self.wrote(&ctx, self.live, self.repo)?;
            if pulled.is_ok() && self.pulled != remote.len() {
                return Err("the pull says there's nothing new, but there is".into());
            }
            return Ok(!matches!(pulled, Err(Error::RebaseConflict(_))));
        }
        let (old, theirs) = remote.split_at(self.pulled);
        let (before, mine) = (old[old.len() - 1], &self.captured);
        for (file, name) in FILES.iter().enumerate() {
            let captured = mine.iter().chain(theirs).map(|files| files[file]);
            if !lost(before[file], repo[file], &captured.collect::<Vec<_>>()).is_empty() {
                return Err(format!(
                    "{command} on {} made {name} {}, which nobody captured",
                    self.name,
                    Shown(repo[file])
                ));
            }
        }
        for (who, ours, others) in [
            ("this", &mine[..], theirs),
            ("the other", theirs, &mine[..]),
        ] {
            let Some(last) = ours.last() else { continue };
            for (file, name) in FILES.iter().enumerate() {
                let (before, after) = (before[file], repo[file]);
                let mut has = vec![after];
                has.extend(others.iter().map(|files| files[file]));
                let dropped = lost(before, last[file], &has);
                // Known, and left for now: the data repo keeps permissions in dotlens.toml, so git
                // doesn't see that a permission and its file belong together. When both machines
                // captured a change to one file, a rebase drops a permission if one of them deleted
                // the file, or if both made it with two permissions. Contents never go this way.
                let both = others.iter().any(|files| files[file] != before);
                let known = both && (after.is_none() || before.is_none());
                if dropped.is_empty() || (known && dropped == ["permission"]) {
                    continue;
                }
                return Err(format!(
                    "{command} on {} dropped {who} machine's edit to {name} without a word: {}, from {}, became {}",
                    self.name,
                    Shown(last[file]),
                    Shown(before),
                    Shown(after)
                ));
            }
        }
        if mine.is_empty() && Some(&repo) != remote.last() {
            return Err("the pull brought something else than what was pushed".into());
        }
        self.wrote(&ctx, self.live, repo)?;
        self.pulled = remote.len();
        if !self.captured.is_empty() {
            self.captured.push(repo);
        }
        Ok(true)
    }

    /// Fails when a step replaces an unseen edit that nobody chose to give up, or that its plan
    /// didn't show. Called with the copies as they were before the step.
    fn may_replace(&self, replaced: Replaced, plan: &Planned, chosen: bool) -> Checked {
        let (live, repo) = (self.live[plan.file], self.repo[plan.file]);
        let (here, there) = says(plan.state);
        let (old, new, told) = match replaced {
            Replaced::ThisMachines => (live, repo, here),
            Replaced::DataRepos => (repo, live, there),
        };
        if old == self.seen[plan.file] || old == new {
            return Ok(());
        }
        if chosen && told && plan.shows(old, new) {
            return Ok(());
        }
        Err(format!(
            "{} on {} lost {}, an edit nobody chose to drop; the plan said \"{}\"",
            FILES[plan.file],
            match replaced {
                Replaced::ThisMachines => self.name,
                Replaced::DataRepos => "the data repo",
            },
            Shown(old),
            plan.state.name()
        ))
    }

    /// Checks that a step left exactly this on disk, and takes it as what's there now.
    fn wrote(&mut self, ctx: &Context, live: Files, repo: Files) -> Checked {
        let (now_live, now_repo) = on_disk(ctx)?;
        for (file, name) in FILES.iter().enumerate() {
            for (place, wanted, got) in [
                ("home", live[file], now_live[file]),
                ("data repo", repo[file], now_repo[file]),
            ] {
                if wanted != got {
                    return Err(format!(
                        "{name} in {}'s {place} should be {}, but is {}",
                        self.name,
                        Shown(wanted),
                        Shown(got)
                    ));
                }
            }
        }
        (self.live, self.repo) = (live, repo);
        self.agree();
        Ok(())
    }

    /// A command that writes also takes note of every file that's the same on both sides, so the
    /// same edit made on two machines counts as one.
    fn agree(&mut self) {
        for file in 0..FILES.len() {
            if self.live[file] == self.repo[file] {
                self.seen[file] = self.live[file];
            }
        }
    }
}

impl Planned {
    fn new(file: &FileStatus, diff: FileDiff) -> Planned {
        let index = (0..FILES.len()).find(|index| repo_path(*index) == file.repo_path);
        Planned {
            file: index.expect("a plan only has tracked files"),
            state: file.state,
            diff,
        }
    }

    /// Whether the diff has what goes: every line of `old` that `new` doesn't have, and its
    /// permission.
    fn shows(&self, old: Held, new: Held) -> bool {
        let old_side = match (old, &self.diff.old) {
            (None, Side::Absent) => true,
            (Some(old), Side::Text { mode }) => old.mode() == mode.bits(),
            _ => false,
        };
        let text = |held: Held| held.map_or(String::new(), |version| version.text());
        let (old, new) = (text(old), text(new));
        let removed = |line: &str| {
            let mut lines = self.diff.hunks.iter().flat_map(|hunk| &hunk.lines);
            lines.any(|shown| shown.kind == LineKind::Removed && shown.text == line)
        };
        let mut gone = (old.lines()).filter(|line| !new.lines().any(|kept| kept == *line));
        old_side && gone.all(removed)
    }
}

/// The files `choose` picks an action for.
fn picks(ctx: &Context, status: &Status, choose: impl Fn(&Row) -> Option<Action>) -> Vec<Pick> {
    let overview = Overview::new(ctx, status);
    let picked = overview.rows().into_iter().filter_map(|row| {
        Some(Pick {
            repo_path: row.file.repo_path.clone(),
            action: choose(row)?,
        })
    });
    picked.collect()
}

/// `action` when `row` is `file` and offers it.
fn offered(row: &Row, file: usize, action: Action) -> Option<Action> {
    let is_offered = row.file.repo_path == repo_path(file) && row.actions.contains(&action);
    is_offered.then_some(action)
}

fn repo_path(file: usize) -> String {
    format!("base/{FOLDER}/{}", FILES[file])
}

/// What's really in this machine's home and in its data repo.
fn on_disk(ctx: &Context) -> Checked<(Files, Files)> {
    let read = |path: &Path| match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("{}: {err}", path.display())),
    };
    let version = |text: Option<String>, mode: u32| match text {
        None => Ok(None),
        Some(text) => match Version::read(&text, mode) {
            None => Err(format!("a file nobody wrote, mode {mode:o}:\n{text}")),
            version => Ok(version),
        },
    };
    let (mut live, mut repo) = ([None; FILES.len()], [None; FILES.len()]);
    for (file, name) in FILES.iter().enumerate() {
        let path = ctx.env().home.join(FOLDER).join(name);
        let mode = fs::metadata(&path).map_or(0, |found| found.permissions().mode() & 0o777);
        live[file] = version(read(&path)?, mode)?;
        // The data repo keeps a permission in dotlens.toml.
        let mode = ctx.manifest().modes.get(&repo_path(file));
        let mode = mode.map_or(0o644, |mode| mode.bits());
        repo[file] = version(read(&ctx.repo().join(repo_path(file)))?, mode)?;
    }
    Ok((live, repo))
}

fn write(path: &Path, held: Held) {
    let Some(version) = held else {
        let _ = fs::remove_file(path);
        return;
    };
    fs::write(path, version.text()).unwrap();
    fs::set_permissions(path, Permissions::from_mode(version.mode())).unwrap();
}

struct Shown(Held);

impl fmt::Display for Shown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            None => write!(f, "no file"),
            Some(v) => write!(f, "[top {}, bottom {}, {:04o}]", v.top, v.bottom, v.mode()),
        }
    }
}

fn listed(planned: &[Planned]) -> String {
    let files = planned.iter();
    let files = files.map(|item| format!("{} ({})", FILES[item.file], item.state.name()));
    format!(" {}", files.collect::<Vec<_>>().join(", "))
}

fn run(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{command:?}: {output:?}");
}

/// A `git` that ignores the developer's config, and answers `rev-parse --git-path` by itself: it's
/// two calls in five, and the test's time is all git. Written by a process of its own: a file open for
/// writing can't be run on Linux.
fn isolated_git(dir: &Path) -> PathBuf {
    let path = dir.join("isolated-git");
    let script = "#!/bin/sh\n\
        export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\n\
        export GIT_AUTHOR_NAME=Test GIT_AUTHOR_EMAIL=test@example.com\n\
        export GIT_COMMITTER_NAME=Test GIT_COMMITTER_EMAIL=test@example.com\n\
        export GIT_AUTHOR_DATE=2026-01-01T00:00:00Z GIT_COMMITTER_DATE=2026-01-01T00:00:00Z\n\
        case \"$5 $6\" in \"rev-parse --git-path\") echo \".git/$7\";; *) exec git \"$@\";; esac\n";
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(&path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = writer.stdin.take().unwrap();
    stdin.write_all(script.as_bytes()).unwrap();
    drop(stdin);
    assert!(writer.wait().unwrap().success());
    path
}

/// Runs one sequence; on a broken promise, what was done and what broke.
fn play(start: &Start, steps: &[Step]) -> Checked<bool> {
    let mut world = World::new(start);
    let played = (|| {
        for (machine, step) in steps {
            if !world.take(*machine, *step)? {
                return Ok(false);
            }
        }
        world.sync_all()
    })();
    played.map_err(|broken| {
        let numbered = world.log.iter().enumerate();
        let log: Vec<String> = numbered
            .map(|(i, line)| format!("  {:2}. {line}", i + 1))
            .collect();
        format!("{}\n\n{broken}", log.join("\n"))
    })
}

/// Takes steps out while what's left still fails, many at once first, then one by one. Returns what
/// was done, and what broke.
fn shorten(start: &Start, mut steps: Vec<Step>) -> String {
    let mut why = play(start, &steps).expect_err("the same steps fail again");
    // One by one more than once: a step that was needed may not be any more.
    for size in [8, 4, 2, 1, 1, 1] {
        let mut end = steps.len();
        while end > 0 {
            let from = end.saturating_sub(size);
            let fewer = [&steps[..from], &steps[end..]].concat();
            if let Err(still) = play(start, &fewer) {
                (steps, why) = (fewer, still);
            }
            end = from;
        }
    }
    why
}

fn from_env(name: &str) -> Option<u64> {
    let value = std::env::var(name).ok()?;
    Some(
        value
            .parse()
            .unwrap_or_else(|_| panic!("{name}={value} isn't a number")),
    )
}

#[test]
fn no_edit_is_lost_between_two_machines_whatever_the_order() {
    let long = from_env("TWO_MACHINES_SEQUENCES");
    let sequences = long.map_or(SEQUENCES, |sequences| sequences as u32);
    let new_seed = || UNIX_EPOCH.elapsed().unwrap().as_secs();
    let seed = from_env("TWO_MACHINES_SEED").unwrap_or_else(|| long.map_or(SEED, |_| new_seed()));
    let start = Start::new();
    let finished = AtomicUsize::new(0);

    let worker = &|seed: u64| {
        let config = Config {
            cases: sequences.div_ceil(WORKERS as u32),
            failure_persistence: None,
            // `shorten` does it: proptest takes away whole visits, and is slow to get to the steps.
            max_shrink_iters: 0,
            ..Config::default()
        };
        let mut bytes = [0; 32];
        bytes[..8].copy_from_slice(&seed.to_le_bytes());
        let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &bytes);
        let steps = prop::collection::vec((visit(0), visit(1)), 1..9).prop_map(|pairs| {
            pairs
                .into_iter()
                .flat_map(|(mini, laptop)| [mini, laptop].concat())
                .collect::<Vec<Step>>()
        });
        let ran = TestRunner::new_with_rng(config, rng).run(&steps, |steps| {
            let synced = play(&start, &steps).map_err(TestCaseError::fail)?;
            finished.fetch_add(synced as usize, Ordering::Relaxed);
            Ok(())
        });
        match ran {
            Ok(()) => None,
            Err(TestError::Fail(_, steps)) => Some((seed, steps)),
            Err(TestError::Abort(why)) => panic!("{why}"),
        }
    };
    let failures: Vec<(u64, Vec<Step>)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..WORKERS)
            .map(|i| scope.spawn(move || worker(seed + i)))
            .collect();
        workers
            .into_iter()
            .filter_map(|worker| worker.join().unwrap())
            .collect()
    });

    println!(
        "{sequences} sequences, {} synced to the end",
        finished.into_inner()
    );
    let shortest = failures.into_iter().min_by_key(|(_, steps)| steps.len());
    if let Some((seed, steps)) = shortest {
        let why = shorten(&start, steps);
        panic!(
            "an edit was lost, or misread. The shortest sequence that shows it:\n\n{why}\n\n\
             To run it again: TWO_MACHINES_SEED={seed} TWO_MACHINES_SEQUENCES={sequences} \
             cargo test -p dotlens-core --test two_machines\n"
        );
    }
}
