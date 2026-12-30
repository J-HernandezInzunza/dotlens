//! The dotlens full-screen view: panels for what to capture, apply and decide, with the
//! selected file's diff beside them.
//!
//! `app` holds the state and changes it on messages, `ui` draws it, and `run` owns the terminal
//! and is the only part that calls the engine.

mod app;
mod dialog;
mod engine;
mod feedback;
#[cfg(test)]
mod fixture;
mod layout;
mod live;
mod pane;
mod plans;
#[cfg(test)]
mod tests;
mod theme;
mod time;
mod tree;
mod ui;
#[cfg(test)]
mod world;

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::sync::mpsc;
use std::time::Instant;

use dotlens_core::{
    Action, CaptureView, Context, Direction, LeftOutEntry, LeftOutReason, MachineConfig, Overview,
    Pick, RepoState, State, Theme, WatchRoot, git, view,
};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use ratatui::Frame;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, MouseButton, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::style::Colored;
use ratatui::crossterm::terminal::{EnterAlternateScreen, enable_raw_mode};

use app::{App, Data, Msg, Settings};
use engine::{Engine, Handover};
use live::{Expiry, Live};

#[derive(Debug)]
pub enum Error {
    Engine(dotlens_core::Error),
    /// The terminal: drawing, reading keys, or setting it up.
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Engine(err) => err.fmt(f),
            Error::Io(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Engine(err) => err.source(),
            Error::Io(err) => err.source(),
        }
    }
}

impl From<dotlens_core::Error> for Error {
    fn from(err: dotlens_core::Error) -> Error {
        Error::Engine(err)
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Error {
        Error::Io(err)
    }
}

/// Reads what the screen shows, then takes over the terminal until the person quits and puts it
/// back as it was. Reading comes first, so an engine error prints like any command's.
/// `theme` overrides the machine config's.
pub fn run(ctx: &mut Context, theme: Option<Theme>) -> Result<(), Error> {
    let mut app = App::new(load(ctx)?, theme.unwrap_or(ctx.config().theme));
    let mut engine = Engine::new(ctx);
    let (send, paths) = mpsc::channel();
    let mut live = Live::new(paths);
    // Without a watcher the screen still works; `R` reads everything again.
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        for path in event.map(|event| event.paths).unwrap_or_default() {
            let _ = send.send(path);
        }
    })
    .ok();
    let mut watched = Vec::new();
    rewatch(&engine, &mut live, watcher.as_mut(), &mut watched);
    ratatui::run(|terminal| -> io::Result<()> {
        let _mouse = MouseCapture::start()?;
        let size = terminal.size()?;
        app.update(Msg::Resize {
            width: size.width,
            height: size.height,
        });
        let mut dirty = true;
        let mut expiry = Expiry::default();
        // After the first draw: the header's pull count is only as good as the last fetch.
        app.fetch();
        while !app.quit {
            if dirty {
                terminal.draw(|frame| draw(&app, frame))?;
                dirty = false;
            }
            // Wait for a key only as long as a refresh can wait.
            if event::poll(live.wait(Instant::now()))?
                && let Some(msg) = message(event::read()?)
            {
                app.update(msg);
                dirty = true;
            }
            if live.due(Instant::now()) {
                app.update(Msg::Changed);
                dirty = true;
            }
            if let Some(msg) = engine.poll_fetch() {
                app.update(msg);
                dirty = true;
            }
            for msg in engine.poll_search() {
                app.update(msg);
                dirty = true;
            }
            if expiry.due(app.notice.as_ref(), Instant::now()) {
                app.update(Msg::ClearNotice);
                dirty = true;
            }
            engine.answer_all(&mut app, |handover| match handover {
                Handover::Suspend { banner } => {
                    execute!(io::stdout(), DisableMouseCapture)?;
                    ratatui::try_restore()?;
                    println!("{banner}");
                    Ok(())
                }
                Handover::Resume => {
                    enable_raw_mode()?;
                    execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
                    terminal.clear()
                }
            })?;
            // The manifest may have changed: what's tracked, and so what's watched.
            if engine.take_read() {
                rewatch(&engine, &mut live, watcher.as_mut(), &mut watched);
                dirty = true;
            }
        }
        Ok(())
    })?;
    Ok(())
}

/// The screen as it's written out: without colors when `NO_COLOR` turns them off.
fn draw(app: &App, frame: &mut Frame) {
    ui::draw(app, frame);
    // The same check the writer makes, so an empty `NO_COLOR` doesn't count here either.
    if Colored::ansi_color_disabled_memoized() {
        theme::without_color(frame.buffer_mut());
    }
}

/// Watches what the engine's plan names now, and judges changes by it. A folder that can't be
/// watched (gone, or past the system's limit on watches) is left out: `R` still reads it.
fn rewatch(
    engine: &Engine,
    live: &mut Live,
    watcher: Option<&mut RecommendedWatcher>,
    watched: &mut Vec<WatchRoot>,
) {
    let Ok(plan) = engine.watch_plan() else {
        return;
    };
    if let Some(watcher) = watcher {
        let roots = plan.roots();
        for old in watched.iter().filter(|root| !roots.contains(root)) {
            let _ = watcher.unwatch(&old.path);
        }
        watched.retain(|root| roots.contains(root));
        for root in roots {
            if watched.contains(root) {
                continue;
            }
            let mode = if root.recursive {
                RecursiveMode::Recursive
            } else {
                RecursiveMode::NonRecursive
            };
            if watcher.watch(&root.path, mode).is_ok() {
                watched.push(root.clone());
            }
        }
    }
    live.set_plan(plan);
}

/// The message for a terminal event, if the screen cares about it.
fn message(event: Event) -> Option<Msg> {
    match event {
        Event::Key(key) if key.is_press() => Some(Msg::Key(key)),
        Event::Resize(width, height) => Some(Msg::Resize { width, height }),
        Event::Mouse(mouse) => {
            let (column, row) = (mouse.column, mouse.row);
            match mouse.kind {
                MouseEventKind::Down(MouseButton::Left) => Some(Msg::Click { column, row }),
                MouseEventKind::ScrollDown => Some(Msg::Wheel {
                    column,
                    row,
                    down: true,
                }),
                MouseEventKind::ScrollUp => Some(Msg::Wheel {
                    column,
                    row,
                    down: false,
                }),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Clicks and the wheel come to the screen while this lives; dropping it hands them back to the
/// terminal, on an error or a panic too.
struct MouseCapture;

impl MouseCapture {
    fn start() -> io::Result<MouseCapture> {
        execute!(io::stdout(), EnableMouseCapture)?;
        Ok(MouseCapture)
    }
}

impl Drop for MouseCapture {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableMouseCapture);
    }
}

/// Status, the panels, commits to push and pull, every listed file's diff (both sides for a
/// conflict), and what a capture would leave out.
fn load(ctx: &Context) -> Result<Data, dotlens_core::Error> {
    let status = ctx.status()?;
    let overview = Overview::new(ctx, &status);
    let mut diffs = BTreeMap::new();
    let mut conflicts = BTreeMap::new();
    let listed = overview
        .capture
        .iter()
        .chain(&overview.restore)
        .chain(&overview.conflicts);
    for row in listed {
        let path = row.file.path.clone();
        let direction = match row.file.state {
            State::Conflict { .. } => {
                let diff = ctx.diff_conflict(&row.file).map_err(|err| err.to_string());
                conflicts.insert(path, diff);
                continue;
            }
            State::ChangedThere { .. } | State::DeletedThere | State::MissingHere => {
                Direction::ToHome
            }
            _ => Direction::ToRepo,
        };
        let diff = ctx
            .diff(&row.file, direction)
            .map_err(|err| err.to_string());
        diffs.insert(path, diff);
    }
    let config = ctx.config();
    let repo_state = git::repo_state(ctx.env(), ctx.repo())?;
    // A capture can't be planned mid-merge or mid-rebase; the screen says so instead.
    let picks: Vec<Pick> = overview
        .capture
        .iter()
        .map(|row| Pick {
            repo_path: row.file.repo_path.clone(),
            action: row.capture.unwrap_or(Action::Track),
        })
        .collect();
    let mut held = BTreeMap::new();
    let modes = ctx.uncommitted_modes();
    for row in overview.restore.iter().chain(&overview.conflicts) {
        if let Some(why) = modes.why(&row.file.repo_path) {
            let entry = LeftOutEntry {
                file: row.file.clone(),
                reason: LeftOutReason::Mode { why },
                allow: Vec::new(),
            };
            held.insert(row.file.path.clone(), entry);
        }
    }
    if repo_state == RepoState::Ready && !picks.is_empty() {
        let plan = ctx.plan_capture(&picks)?;
        for entry in CaptureView::new(ctx, &plan, &status)?.left_out {
            held.insert(entry.file.path.clone(), entry);
        }
    }
    let tracked = overview
        .rows()
        .into_iter()
        .filter(|row| !app::came_along(row))
        .cloned()
        .collect();
    Ok(Data {
        upstream: view::upstream(ctx)?,
        tracked,
        inventory: view::inventory(ctx)?,
        overview,
        diffs,
        conflicts,
        held,
        repo_state,
        settings: Settings {
            repo: String::from(config.repo.clone()),
            config: shown(&MachineConfig::path(ctx.env()), &ctx.env().home),
            capture_on_track: config.capture_on_track,
            theme: match config.theme {
                Theme::Dark => "dark",
                Theme::Light => "light",
            },
        },
    })
}

/// A path with home shown as `~`.
fn shown(path: &std::path::Path, home: &std::path::Path) -> String {
    match path.strip_prefix(home) {
        Ok(inside) => format!("~/{}", inside.display()),
        Err(_) => path.display().to_string(),
    }
}
