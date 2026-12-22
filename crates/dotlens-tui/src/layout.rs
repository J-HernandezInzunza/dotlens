//! Where each part of the screen goes. Drawing and mouse hit testing both use it, so a click
//! lands on what was drawn there.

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

/// Each panel's height: what it lists plus borders. The last, Tracked, takes the room the others
/// leave: with nothing to do it's most of the screen, and it never crowds out what needs doing.
/// When the others don't fit beside it, they share as before, the focused one getting the most.
fn panel_heights(app: &App, total: u16) -> [u16; Panel::COUNT] {
    const LEAST: u16 = 3;
    let want = Panel::ALL.map(|p| u16::try_from(app.len(p).max(1)).unwrap_or(total) + 2);
    let last = Panel::COUNT - 1;
    let focus = app.focus.index();
    let others: u16 = want[..last].iter().fold(0, |sum, h| sum.saturating_add(*h));
    // Focused, it asks for more than a glance's worth.
    let least = if focus == last { total / 2 } else { LEAST };
    let mut heights = want;
    if others.saturating_add(least) <= total {
        heights[last] = total - others;
        return heights;
    }
    let cap = (total / 6).max(LEAST);
    for (i, h) in heights.iter_mut().enumerate() {
        *h = if i == focus { 0 } else { want[i].min(cap) };
    }
    let mut rest = total.saturating_sub(heights.iter().sum());
    if rest < LEAST {
        for (i, h) in heights.iter_mut().enumerate() {
            *h = if i == focus { 0 } else { 2 };
        }
        rest = total.saturating_sub(heights.iter().sum());
    }
    // What the focused one doesn't need goes to the last.
    heights[focus] = rest.max(LEAST);
    if focus != last && heights[focus] > want[focus] {
        heights[last] += heights[focus] - want[focus];
        heights[focus] = want[focus];
    }
    heights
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
