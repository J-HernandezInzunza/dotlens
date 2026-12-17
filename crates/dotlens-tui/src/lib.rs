//! The dotlens full-screen view: panels for what to capture, restore and decide, with the
//! selected file's diff beside them.
//!
//! `app` holds the state and changes it on messages, `ui` draws it, and `run` owns the terminal
//! and is the only part that calls the engine.

mod app;
#[cfg(test)]
mod fixture;
mod layout;
mod pane;
mod theme;
mod ui;

use std::collections::BTreeMap;
use std::fmt;
use std::io;

use dotlens_core::{Context, Direction, Overview, State, view};
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, MouseButton, MouseEventKind,
};
use ratatui::crossterm::execute;

use app::{App, Data, Msg};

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
pub fn run(ctx: &Context) -> Result<(), Error> {
    let mut app = App::new(load(ctx)?, ctx.config().theme);
    ratatui::run(|terminal| -> io::Result<()> {
        let _mouse = MouseCapture::start()?;
        let size = terminal.size()?;
        app.update(Msg::Resize {
            width: size.width,
            height: size.height,
        });
        while !app.quit {
            terminal.draw(|frame| ui::draw(&app, frame))?;
            if let Some(msg) = message(event::read()?) {
                app.update(msg);
            }
        }
        Ok(())
    })?;
    Ok(())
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

/// Status, the panels, commits to push and pull, suggestions, and every listed file's diff.
fn load(ctx: &Context) -> Result<Data, dotlens_core::Error> {
    let status = ctx.status()?;
    let overview = Overview::new(ctx, &status);
    let mut diffs = BTreeMap::new();
    let listed = overview
        .capture
        .iter()
        .chain(&overview.restore)
        .chain(&overview.conflicts)
        .chain(overview.undecided.iter().flat_map(|group| &group.files));
    for row in listed {
        let direction = match row.file.state {
            State::ChangedThere { .. } | State::DeletedThere | State::MissingHere => {
                Direction::ToHome
            }
            _ => Direction::ToRepo,
        };
        let diff = ctx
            .diff(&row.file, direction)
            .map_err(|err| err.to_string());
        diffs.insert(row.file.path.clone(), diff);
    }
    Ok(Data {
        upstream: view::upstream(ctx)?,
        suggested: view::suggested(ctx)?,
        overview,
        diffs,
    })
}
