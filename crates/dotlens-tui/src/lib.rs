//! The dotlens full-screen view: panels for what to capture, restore and decide, with the
//! selected file's diff beside them.
//!
//! `app` holds the state and changes it on messages, `ui` draws it, and `run` owns the terminal
//! and is the only part that calls the engine.

mod app;
#[cfg(test)]
mod fixture;
mod theme;
mod ui;

use std::collections::BTreeMap;
use std::fmt;
use std::io;

use dotlens_core::{Context, Direction, Overview, State, view};
use ratatui::crossterm::event::{self, Event};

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
        while !app.quit {
            terminal.draw(|frame| ui::draw(&app, frame))?;
            if let Event::Key(key) = event::read()?
                && key.is_press()
            {
                app.update(Msg::Key(key));
            }
        }
        Ok(())
    })?;
    Ok(())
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
