//! Where each part of the screen goes. Drawing and mouse hit testing both use it, so a click
//! lands on what was drawn there.

use std::ops::Range;

use ratatui::layout::Rect;

use crate::app::{App, Panel};

#[derive(Debug, Clone, Copy)]
pub(crate) struct Areas {
    pub header: Rect,
    /// By `Panel::index`; a panel with no room left has an empty rect.
    pub panels: [Rect; Panel::COUNT],
    pub pane: Rect,
    pub notice: Rect,
    /// The panel's hints, then the global ones.
    pub hints: [Rect; 2],
}

/// From this width the diff sits beside the lists; below it, under them.
const WIDE_FROM: u16 = 80;

/// The smallest screen anything is drawn on.
pub(crate) const MIN_WIDTH: u16 = 20;
pub(crate) const MIN_HEIGHT: u16 = 5;

pub(crate) fn areas(app: &App, area: Rect) -> Option<Areas> {
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        return None;
    }
    let line = |y: u16| Rect {
        y,
        height: 1,
        ..area
    };
    let middle = Rect {
        y: area.y + 1,
        height: area.height - 4,
        ..area
    };
    let (left, pane) = if area.width >= WIDE_FROM {
        let left_width = (area.width * 42 / 100).clamp(32, 48);
        (
            Rect {
                width: left_width,
                ..middle
            },
            Rect {
                x: middle.x + left_width,
                width: middle.width - left_width,
                ..middle
            },
        )
    } else {
        // Narrow: the diff goes under the lists.
        let lists = middle.height * 56 / 100;
        (
            Rect {
                height: lists,
                ..middle
            },
            Rect {
                y: middle.y + lists,
                height: middle.height - lists,
                ..middle
            },
        )
    };
    let mut panels = [Rect::default(); Panel::COUNT];
    let mut y = left.y;
    for (rect, height) in panels.iter_mut().zip(panel_heights(app, left.height)) {
        let height = height.min(left.bottom().saturating_sub(y));
        if height >= 2 {
            *rect = Rect { y, height, ..left };
        }
        y += height;
    }
    Some(Areas {
        header: line(area.y),
        panels,
        pane,
        notice: line(area.bottom() - 3),
        hints: [line(area.bottom() - 2), line(area.bottom() - 1)],
    })
}

/// Rows a panel shows at least, when there's room: one alone reads as a caption.
const FEW: u16 = 2;
/// A box's border, above and below.
const BORDER: u16 = 2;

/// Each panel's height. Every panel first gets a couple of rows; then the focused one what it
/// lists, then the others. Tracked, which asks for nothing to be done, comes last and stays within
/// half the screen unless it has the keys. What's left goes to the other three, evenly.
fn panel_heights(app: &App, total: u16) -> [u16; Panel::COUNT] {
    let last = Panel::Tracked.index();
    let focus = app.focus.index();
    let need = Panel::ALL.map(|panel| rows_needed(app, panel).max(1).saturating_add(BORDER));

    let mut heights = need.map(|h| h.min(FEW + BORDER));
    if heights.iter().sum::<u16>() > total {
        heights = [1 + BORDER; Panel::COUNT];
    }
    if heights.iter().sum::<u16>() > total {
        // Only titles, but for the focused one.
        heights = [BORDER; Panel::COUNT];
        let others = BORDER * (Panel::COUNT as u16 - 1);
        heights[focus] = total.saturating_sub(others).max(1 + BORDER);
        return heights;
    }
    let mut left = total - heights.iter().sum::<u16>();
    let mut grow = |i: usize, to: u16| {
        let more = to.saturating_sub(heights[i]).min(left);
        heights[i] += more;
        left -= more;
    };
    let half = total / 2;
    grow(
        focus,
        if focus == last {
            need[last].min(half)
        } else {
            need[focus]
        },
    );
    (0..last).for_each(|i| grow(i, need[i]));
    (0..last).for_each(|i| grow(i, FEW + BORDER));
    grow(
        last,
        if focus == last {
            need[last]
        } else {
            need[last].min(half)
        },
    );
    for (i, h) in heights[..last].iter_mut().enumerate() {
        let share = left / last as u16;
        *h += share + u16::from((i as u16) < left % last as u16);
    }
    heights
}

/// The rows a panel would fill: its lines, and in Tracked the separators, and the line that says
/// nothing is tracked.
fn rows_needed(app: &App, panel: Panel) -> u16 {
    let Pinned { top, bottom } = pinned(app, panel);
    let nothing = usize::from(bottom > 0 && app.len(panel) == app.apart(panel));
    let files = app.len(panel) - app.above(panel) - app.apart(panel);
    u16::try_from(top + files + nothing + bottom).unwrap_or(u16::MAX)
}

/// The rows with their own place in a panel, separators included.
struct Pinned {
    top: usize,
    bottom: usize,
}

fn pinned(app: &App, panel: Panel) -> Pinned {
    let (above, apart) = (app.above(panel), app.apart(panel));
    let files = app.len(panel) - above - apart;
    let top = match above {
        0 => 0,
        n => 1 + n + usize::from(files > 0),
    };
    let bottom = match apart {
        0 => 0,
        n => 1 + n,
    };
    Pinned { top, bottom }
}

/// What one row of a panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Slot {
    /// A line, by its index in the panel.
    Line(usize),
    Rule(Rule),
    /// That the panel has nothing to list.
    Nothing,
    Blank,
}

/// A separator in Tracked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rule {
    /// Above what can't be compared.
    CantCompare,
    /// Between that and the files.
    Files,
    /// Above what isn't tracked here.
    NotTracked,
}

/// Which of the panel's lines scroll, and in how many rows: all of them, but where the first or
/// the last ones have their own place.
pub(crate) fn scrolling(app: &App, panel: Panel, height: u16) -> (Range<usize>, usize) {
    const FILES: usize = 3;
    let (lines, height) = (app.len(panel), height as usize);
    let Pinned { top, bottom } = pinned(app, panel);
    let files = app.above(panel)..lines - app.apart(panel);
    // Without files, a row says nothing is tracked, unless something can't be compared.
    let least = files.len().clamp(usize::from(top == 0), FILES);
    // With too little room for all, they scroll as one list.
    if top + bottom == 0 || height < top + least + bottom {
        return (0..lines, height);
    }
    (files, height - top - bottom)
}

/// What each row of a panel shows, `height` rows from its top.
pub(crate) fn slots(app: &App, panel: Panel, height: u16) -> Vec<Slot> {
    let (scroll, room) = scrolling(app, panel, height);
    let lines = app.len(panel);
    let offset = app.offset[panel.index()].max(scroll.start);
    let mut slots = Vec::new();
    if scroll.start > 0 {
        slots.push(Slot::Rule(Rule::CantCompare));
        slots.extend((0..scroll.start).map(Slot::Line));
        if !scroll.is_empty() {
            slots.push(Slot::Rule(Rule::Files));
        }
    }
    let above = slots.len();
    slots.extend((offset..scroll.end).take(room).map(Slot::Line));
    if scroll.is_empty() && scroll.start == 0 && room > 0 {
        slots.push(Slot::Nothing);
    }
    if scroll.end < lines {
        slots.resize(above + room, Slot::Blank);
        slots.push(Slot::Rule(Rule::NotTracked));
        slots.extend((scroll.end..lines).map(Slot::Line));
    }
    slots
}

/// The rows inside a box: its area less the border.
pub(crate) fn inner(rect: Rect) -> Rect {
    Rect {
        x: rect.x + 1,
        y: rect.y + 1,
        width: rect.width.saturating_sub(2),
        height: rect.height.saturating_sub(2),
    }
}

/// Where the pane's lines go: inside its border, a cell of margin on each side.
pub(crate) fn pane_text(pane: Rect) -> Rect {
    let inner = inner(pane);
    Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    }
}

/// The tree's parts: its box between the header and the notice line, the rows, and the details
/// beside them when there's room.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TreeAreas {
    pub frame: Rect,
    pub list: Rect,
    /// Starts at the divider's column.
    pub details: Option<Rect>,
}

/// Room the box needs inside for details beside the rows.
const DETAILS_FROM: u16 = 76;

pub(crate) fn tree(area: Rect) -> Option<TreeAreas> {
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        return None;
    }
    let frame = Rect {
        y: area.y + 1,
        height: area.height - 4,
        ..area
    };
    let inner = inner(frame);
    if inner.width < DETAILS_FROM {
        return Some(TreeAreas {
            frame,
            list: inner,
            details: None,
        });
    }
    let list_width = (inner.width * 55 / 100).min(58);
    Some(TreeAreas {
        frame,
        list: Rect {
            width: list_width,
            ..inner
        },
        details: Some(Rect {
            x: inner.x + list_width,
            width: inner.width - list_width,
            ..inner
        }),
    })
}
