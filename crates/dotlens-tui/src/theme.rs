//! Colors by role. Both themes pick from the terminal's 16 named colors, so the terminal's own
//! palette decides the exact shades.

use dotlens_core::Theme;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier, Style};

#[derive(Debug, Clone, Copy)]
pub(crate) struct Palette {
    pub border: Color,
    pub focus: Color,
    pub muted: Color,
    /// Only keys are blue.
    pub key: Color,
    pub capture: Color,
    pub restore: Color,
    pub conflict: Color,
    pub fresh: Color,
    pub gone: Color,
    pub added: Color,
    pub removed: Color,
    pub hunk: Color,
    pub ok: Color,
    pub error: Color,
    pub info: Color,
    pub mark: Color,
    /// A folder dotlens has a recipe for: told apart from gray, quieter than an outcome.
    pub recipe: Color,
    /// Some of a folder is tracked: `fresh`'s green, a step quieter.
    pub partly: Color,
    /// What the user ignores: a choice of theirs, quieter than a loss.
    pub ignored: Color,
}

impl Palette {
    /// The selected row: the terminal's own text and background colors, swapped, so it reads
    /// in every theme (a fixed pair like white on blue is unreadable where blue is pastel).
    pub(crate) fn selected(&self) -> Style {
        Style::new()
            .fg(Color::Reset)
            .bg(Color::Reset)
            .add_modifier(Modifier::REVERSED)
    }

    pub(crate) fn of(theme: Theme) -> Palette {
        use Color::*;
        match theme {
            Theme::Dark => Palette {
                border: DarkGray,
                focus: LightGreen,
                muted: DarkGray,
                key: LightBlue,
                capture: Yellow,
                restore: LightCyan,
                conflict: LightMagenta,
                fresh: LightGreen,
                gone: LightRed,
                added: Green,
                removed: Red,
                hunk: Cyan,
                ok: LightGreen,
                error: LightRed,
                info: LightCyan,
                mark: LightYellow,
                recipe: Cyan,
                partly: Green,
                ignored: Red,
            },
            Theme::Light => Palette {
                border: DarkGray,
                focus: Green,
                muted: DarkGray,
                key: Blue,
                capture: Yellow,
                restore: Cyan,
                conflict: Magenta,
                fresh: Green,
                gone: Red,
                added: Green,
                removed: Red,
                hunk: Cyan,
                ok: Green,
                error: Red,
                info: Cyan,
                mark: Yellow,
                recipe: Cyan,
                partly: Green,
                ignored: LightRed,
            },
        }
    }
}

/// Takes the colors out of what's drawn. With `NO_COLOR` set, crossterm writes every change of
/// color as an empty code, which resets bold and reverse video too; without a change there's
/// nothing to write. A filled background becomes reverse video, and gray becomes dim.
pub(crate) fn without_color(buf: &mut Buffer) {
    for cell in &mut buf.content {
        if cell.bg != Color::Reset {
            cell.modifier |= Modifier::REVERSED;
        }
        if cell.fg == Color::DarkGray {
            cell.modifier |= Modifier::DIM;
        }
        cell.fg = Color::Reset;
        cell.bg = Color::Reset;
    }
}
