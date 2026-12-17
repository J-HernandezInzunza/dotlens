//! The dotlens full-screen view: panels for what to capture, restore and decide, with the
//! selected file's diff beside them.

use std::io;

use dotlens_core::Context;
use ratatui::crossterm::event::{self, Event, KeyCode};

/// Takes over the terminal until the person quits, then puts it back as it was.
pub fn run(ctx: &Context) -> io::Result<()> {
    let title = format!(" dotlens   this machine: {}", &*ctx.config().machine);
    ratatui::run(|terminal| {
        loop {
            terminal.draw(|frame| frame.render_widget(title.as_str(), frame.area()))?;
            if let Event::Key(key) = event::read()?
                && key.is_press()
                && key.code == KeyCode::Char('q')
            {
                return Ok(());
            }
        }
    })
}
