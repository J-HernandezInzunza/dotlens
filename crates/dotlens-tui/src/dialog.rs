//! Boxes over the screen: "Keys and setup" (`?`), every key that works by group with the data
//! repo, this machine, its profiles and the settings; a plan, what a write will do, shown
//! before it's confirmed; and the viewer, a file read-only.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Widget};

use dotlens_core::{HomePath, Preview};

use crate::app::{App, Backup, Request};
use crate::pane::{PaneLine, cut, flow, prose, wrap};
use crate::plans::{count, kind_word};
use crate::theme::Palette;
use crate::ui::{bold, fg};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Dialog {
    Keys {
        scroll: usize,
    },
    Plan(Plan),
    /// "Quit": what isn't saved or pushed; `esc` or `q` again quits, `enter` goes back.
    Quit(Plan),
    /// A file, read-only, over the tree: `esc` goes back to it as it was.
    View(View),
    /// "Undo an apply or merge": the backups, newest first, one selected.
    Undo {
        backups: Vec<Backup>,
        selected: usize,
        scroll: usize,
    },
}

impl Dialog {
    /// The first line shown.
    pub(crate) fn scroll_mut(&mut self) -> &mut usize {
        match self {
            Dialog::Keys { scroll }
            | Dialog::Plan(Plan { scroll, .. })
            | Dialog::Quit(Plan { scroll, .. })
            | Dialog::View(View { scroll, .. })
            | Dialog::Undo { scroll, .. } => scroll,
        }
    }
}

/// The undo list's line holding its first backup, below the heading and a blank line.
pub(crate) const UNDO_FIRST: usize = 2;
const UNDO_WIDTH: u16 = 84;

/// What a write will do: its files and diffs, what it leaves out, the commit. Nothing is written
/// until it's confirmed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Plan {
    pub title: String,
    pub lines: Vec<PaneLine>,
    /// `None` when there's nothing to confirm (everything was left out): esc closes it.
    pub confirm: Option<Confirm>,
    pub scroll: usize,
}

/// A file in the viewer: its numbered lines, or why it isn't shown.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct View {
    /// "~/.claude/settings.json · 12 lines".
    pub title: String,
    pub lines: Vec<PaneLine>,
    pub scroll: usize,
}

/// The viewer on `path`: every line numbered and cut at the box's edge, or why it isn't shown.
pub(crate) fn viewer(p: &Palette, path: &HomePath, preview: &Result<Preview, String>) -> View {
    let (title, lines) = match preview {
        Ok(Preview::Text { lines, masked }) => {
            let count = match lines.len() {
                1 => "1 line".to_string(),
                n => format!("{n} lines"),
            };
            let width = lines.len().to_string().len();
            let numbered = if lines.is_empty() {
                vec![prose(Line::styled("Empty.", fg(p.muted)))]
            } else {
                lines
                    .iter()
                    .enumerate()
                    .map(|(k, line)| {
                        cut(Line::from(vec![
                            Span::styled(format!("{:>width$}  ", k + 1), fg(p.muted)),
                            Span::raw(line.clone()),
                        ]))
                    })
                    .collect()
            };
            let masked = match masked {
                0 => String::new(),
                n => format!(" · {n} masked"),
            };
            (format!("{path} · {count}{masked}"), numbered)
        }
        other => (
            path.to_string(),
            vec![prose(Line::styled(not_shown(other), fg(p.muted)))],
        ),
    };
    View {
        title,
        lines,
        scroll: 0,
    }
}

/// Why a file's contents aren't shown, as a sentence; `Text` has nothing to say.
pub(crate) fn not_shown(preview: &Result<Preview, String>) -> String {
    match preview {
        Ok(Preview::Text { .. }) => String::new(),
        Ok(Preview::TooLarge { bytes, limit }) => format!(
            "Not shown: {} KiB. dotlens tracks files up to {} KiB: raise max_file_kib under [limits] in dotlens.toml for bigger ones.",
            bytes.div_ceil(1024),
            limit / 1024
        ),
        Ok(Preview::Binary) => "Not shown: it isn't text.".into(),
        Ok(Preview::LeftOut { .. }) => "Not shown: dotlens leaves it out.".into(),
        Ok(Preview::Link { target }) => format!("A link to {target}: dotlens doesn't follow it."),
        Err(err) => format!("Not shown: {err}"),
    }
}

/// What `enter` does, named on the box and in the hints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Confirm {
    /// "apply 2 files", "delete ~/.npmrc".
    pub label: String,
    /// It deletes something: the label is red.
    pub danger: bool,
    /// What `enter` does next.
    pub then: Then,
}

/// What a confirm does next: ask the engine (apply the plan, or a next step such as the merge
/// tool), or something on the screen itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Then {
    Ask(Request),
    /// Drop every unsaved choice.
    DiscardChoices,
    /// Close the tree, dropping the choices made in it.
    LeaveTree,
    Quit,
}

impl Confirm {
    /// Enter applies the plan.
    pub(crate) fn apply(label: String, danger: bool) -> Confirm {
        Confirm {
            label,
            danger,
            then: Then::Ask(Request::Apply),
        }
    }
}

/// Where a dialog goes: its box, and the lines inside it (a blank line above and below).
pub(crate) struct Place {
    pub frame: Rect,
    pub body: Rect,
}

const KEYS_WIDTH: u16 = 72;
/// Plans are wider: their diffs aren't wrapped, and a secret's allow snippet (a 64-digit
/// fingerprint) fits whole from a 100-column screen.
const PLAN_WIDTH: u16 = 96;
/// The key column, indent included.
const KEY_COLUMN: usize = 26;

/// The dialog's box, centered over the panels, as tall as its lines need.
pub(crate) fn place(app: &App, screen: Rect) -> Option<Place> {
    let widest = match app.dialog.as_ref()? {
        Dialog::Keys { .. } | Dialog::Quit(_) => KEYS_WIDTH,
        Dialog::Plan(_) => PLAN_WIDTH,
        Dialog::Undo { .. } => UNDO_WIDTH,
        // As wide as the screen allows: lines are cut, never wrapped.
        Dialog::View(_) => u16::MAX,
    };
    let width = screen.width.saturating_sub(4).min(widest);
    let lines = lines(app, width.saturating_sub(4)).len() as u16;
    // Between the header and the notice line, so what just happened stays in sight.
    let room = screen.height.saturating_sub(4);
    let height = (lines + 4).min(room);
    if width < 10 || height < 5 {
        return None;
    }
    let frame = Rect {
        x: screen.x + (screen.width - width) / 2,
        y: screen.y + 1 + (room - height) / 2,
        width,
        height,
    };
    let body = Rect {
        x: frame.x + 2,
        y: frame.y + 2,
        width: width - 4,
        height: height - 4,
    };
    Some(Place { frame, body })
}

/// The dialog's lines at `width` cells.
pub(crate) fn lines(app: &App, width: u16) -> Vec<Line<'static>> {
    match &app.dialog {
        Some(Dialog::Keys { .. }) => keys(app, width as usize),
        Some(Dialog::Plan(plan) | Dialog::Quit(plan)) => flow(plan.lines.iter().cloned(), width),
        Some(Dialog::View(view)) => flow(view.lines.iter().cloned(), width),
        Some(Dialog::Undo {
            backups, selected, ..
        }) => undo(app, backups, *selected, width as usize),
        None => Vec::new(),
    }
}

/// Each backup on one line, when, what kind and which files, the selected one highlighted.
fn undo(app: &App, backups: &[Backup], selected: usize, width: usize) -> Vec<Line<'static>> {
    let p = &app.palette;
    let mut lines = vec![
        Line::styled(
            "Put back what an apply or merge replaced here:",
            bold().fg(p.restore),
        ),
        Line::raw(""),
    ];
    let when = backups
        .iter()
        .map(|b| b.at.chars().count())
        .max()
        .unwrap_or(0);
    for (i, backup) in backups.iter().enumerate() {
        let files: Vec<String> = backup.files.iter().map(|f| f.to_string()).collect();
        let text = format!(
            " {:<when$}  {:<7}  {}: {}",
            backup.at,
            kind_word(backup.kind),
            count(files.len(), "file"),
            files.join(", ")
        );
        let line = if i == selected {
            let padded = format!("{text:<width$}");
            Line::styled(padded, p.selected())
        } else {
            Line::raw(text)
        };
        lines.push(line);
    }
    lines
}

fn keys(app: &App, width: usize) -> Vec<Line<'static>> {
    let p = &app.palette;
    let header = &app.data.overview.header;
    let settings = &app.data.settings;
    let profiles: Vec<&str> = header.profiles.iter().map(|p| p.as_str()).collect();
    let mut lines = Vec::new();
    lines.extend(wrap(
        Line::from(vec![
            Span::styled("Data repo  ", fg(p.muted)),
            Span::styled(settings.repo.clone(), bold()),
            Span::styled("  ·  this machine  ", fg(p.muted)),
            Span::styled(header.machine.to_string(), bold()),
            Span::styled(
                if profiles.len() == 1 {
                    "  ·  profile  "
                } else {
                    "  ·  profiles  "
                },
                fg(p.muted),
            ),
            Span::styled(profiles.join(", "), bold()),
        ]),
        width,
    ));
    lines.extend(wrap(
        Line::from(vec![
            Span::styled("Settings   ", fg(p.muted)),
            Span::styled(
                format!(
                    "capture_on_track = {} · theme = \"{}\"",
                    settings.capture_on_track, settings.theme
                ),
                bold(),
            ),
        ]),
        width,
    ));
    for note in [
        format!("in {}", settings.config),
        "capture_on_track: tracking a file also captures it, in the same commit".to_string(),
    ] {
        lines.extend(wrap(
            Line::styled(format!("           {note}"), fg(p.muted)),
            width,
        ));
    }
    for (group, keys) in groups() {
        lines.push(Line::raw(""));
        lines.push(Line::styled(group, bold().fg(p.focus)));
        for (key, what) in keys {
            let room = width.saturating_sub(KEY_COLUMN).max(10);
            for (i, piece) in wrap(Line::raw(what), room).into_iter().enumerate() {
                let lead = if i == 0 {
                    format!("  {key:<width$}", width = KEY_COLUMN - 2)
                } else {
                    " ".repeat(KEY_COLUMN)
                };
                let mut spans = vec![Span::styled(lead, bold().fg(p.key))];
                spans.extend(piece.spans);
                lines.push(Line::from(spans));
            }
        }
    }
    lines
}

/// Keys by group: only the ones that work.
fn groups() -> Vec<(&'static str, Vec<(&'static str, &'static str)>)> {
    vec![
        (
            "Move",
            vec![
                ("1–4", "focus a panel"),
                (
                    "tab / shift-tab",
                    "next / previous panel; the diff comes last",
                ),
                ("j k  ↑ ↓", "move"),
                ("g / G", "first / last"),
                ("0 or enter", "focus the diff"),
                ("J K  ctrl-d/u", "scroll the diff"),
                (
                    "esc",
                    "back: out of the diff, off the marks, then asks to quit",
                ),
            ],
        ),
        (
            "Capture and apply",
            vec![
                ("space", "choose the file (marks it ●); again to unchoose"),
                (
                    "A",
                    "choose every file in the panel, but new ones that only came with a folder or that another profile has too; again to clear",
                ),
                ("c", "capture the chosen files, or the selected one"),
                (
                    "i in Capture",
                    "ignore the chosen new files, or the selected one, on every machine; on a folder, all of it",
                ),
                ("enter on a folder", "show or hide its new files"),
                ("a", "apply the chosen files, or the selected one"),
                (
                    "c in Apply",
                    "keep this machine's version, for every machine on its profile: capture it over the incoming change",
                ),
                ("esc", "clear the choices"),
            ],
        ),
        (
            "Conflicts",
            vec![
                (
                    "c",
                    "keep this machine's version, for every machine on its profile",
                ),
                ("a", "apply the other machine's version"),
                (
                    "m",
                    "merge both: git first; if it can't, your merge tool, after asking",
                ),
            ],
        ),
        (
            "Tracked",
            vec![(
                "enter",
                "on a file, read it; on a folder, show or hide its files; on a folder with a recipe, see what it takes",
            )],
        ),
        (
            "Track more (+)",
            vec![
                (
                    "+",
                    "browse home's config: what's tracked, recommended, ignored or left out",
                ),
                (
                    "space",
                    "choose for the row: track, ignore or stop tracking, whichever applies; again for the next, then nothing. Some folders can be tracked in part (recommended) or whole (everything, the rest)",
                ),
                ("t / i", "choose track / ignore"),
                ("s", "review and save every choice in one commit"),
                ("d", "discard every unsaved choice (asks first)"),
                (
                    "← →  h l",
                    "move between folders: → goes into the selected one, ← back out; they stop at home, at a file and at a search's results",
                ),
                (
                    "enter",
                    "open: go into a folder, or read a file, secrets masked; nothing there changes what's tracked",
                ),
                (
                    "/",
                    "search below the folder shown, every word anywhere in the path; the arrows move in the text, ↓ or enter to the results, where keys work again",
                ),
                (
                    ".",
                    "show or hide what's hidden: what dotlens leaves out, backup copies, macOS files and toolchains",
                ),
                (
                    "esc",
                    "one step back: out of a file, the search, back to the results a folder was opened from, up a folder, then to the panels",
                ),
            ],
        ),
        (
            "Sync",
            vec![
                (
                    "P",
                    "push: see the commits and the secret scan of everything outgoing, then confirm",
                ),
                (
                    "p",
                    "pull: fast-forwards; if both sides moved on, offers to put this machine's commits after the remote's",
                ),
                (
                    "R",
                    "read everything again (the screen does this on its own when tracked files change)",
                ),
            ],
        ),
        (
            "Undo (u)",
            vec![(
                "u",
                "undo an apply or merge: choose one, see what goes back, confirm",
            )],
        ),
        (
            "Mouse",
            vec![
                ("click", "select a row and focus its panel"),
                ("click a folder again", "show or hide its files"),
                ("wheel", "scroll what's under the pointer"),
            ],
        ),
        (
            "Marks",
            vec![
                ("●", "chosen for the panel's action (Capture, Apply)"),
                ("+  ×", "chosen to track / to ignore"),
                ("−", "chosen to stop tracking (the tree)"),
                ("±", "a mix of choices inside this folder"),
            ],
        ),
        (
            "App",
            vec![
                ("?", "this list"),
                (
                    "q  or  esc",
                    "quit, after asking: the question says what isn't saved or pushed yet",
                ),
            ],
        ),
    ]
}

pub(crate) fn draw(app: &App, buf: &mut Buffer, screen: Rect) {
    let p = &app.palette;
    let (Some(place), Some(dialog)) = (place(app, screen), &app.dialog) else {
        return;
    };
    // Keys look like keys (as in the hints); only an action that deletes is red.
    let key = |key: &'static str| Span::styled(key, bold().fg(p.key));
    let said = |text: String, danger: bool| {
        Span::styled(
            text,
            if danger {
                bold().fg(p.error)
            } else {
                fg(p.focus)
            },
        )
    };
    let footer = |pairs: Vec<(&'static str, String, bool)>| {
        let mut spans = vec![Span::raw(" ")];
        for (i, (k, what, danger)) in pairs.into_iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled(" · ", fg(p.focus)));
            }
            spans.push(key(k));
            spans.push(said(format!(" {what}"), danger));
        }
        spans.push(Span::raw(" "));
        Line::from(spans)
    };
    let close = || footer(vec![("esc", "close".into(), false)]);
    let lines = lines(app, place.body.width);
    let visible = place.body.height as usize;
    // Which lines show, when they don't all fit.
    let shown = |scroll: usize| {
        let (first, last) = (scroll + 1, (scroll + visible).min(lines.len()));
        (lines.len() > visible).then(|| format!(" {first}–{last} of {} ", lines.len()))
    };
    let (title, footer, scroll) = match dialog {
        Dialog::Keys { scroll } => (" Keys and setup ".to_string(), close(), *scroll),
        Dialog::Undo { scroll, .. } => (
            " Undo an apply or merge ".to_string(),
            footer(vec![
                ("enter", "see what goes back".into(), false),
                ("esc", "close".into(), false),
            ]),
            *scroll,
        ),
        Dialog::Quit(plan) => {
            let danger = plan.confirm.as_ref().is_some_and(|c| c.danger);
            (
                " Quit ".to_string(),
                footer(vec![
                    ("esc/q", "quit".into(), danger),
                    ("enter", "go back".into(), false),
                ]),
                plan.scroll,
            )
        }
        Dialog::View(view) => {
            let footer = Line::from(vec![
                Span::styled(
                    " looking only: nothing here changes what's tracked · ",
                    fg(p.focus),
                ),
                key("esc"),
                Span::styled(" back ", fg(p.focus)),
            ]);
            (format!(" {} ", view.title), footer, view.scroll)
        }
        Dialog::Plan(plan) => {
            let footer = match &plan.confirm {
                Some(confirm) => {
                    let with = |label: String| {
                        footer(vec![
                            ("enter", label, confirm.danger),
                            ("esc", "cancel".into(), false),
                        ])
                    };
                    // The way out always shows, so a label too long for the box is cut.
                    let beside = shown(plan.scroll).map_or(0, |shown| shown.chars().count());
                    let room = (place.frame.width as usize).saturating_sub(2 + beside);
                    let over = with(confirm.label.clone()).width().saturating_sub(room);
                    let length = confirm.label.chars().count();
                    with(match over {
                        0 => confirm.label.clone(),
                        _ => {
                            let kept = length.saturating_sub(over + 1);
                            let kept: String = confirm.label.chars().take(kept).collect();
                            format!("{kept}…")
                        }
                    })
                }
                None => close(),
            };
            (format!(" {} ", plan.title), footer, plan.scroll)
        }
    };
    Clear.render(place.frame, buf);
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(bold().fg(p.focus))
        .title(Line::styled(title, bold().fg(p.focus)))
        .title_bottom(footer.right_aligned());
    if let Some(shown) = shown(scroll) {
        block = block.title_bottom(Line::styled(shown, fg(p.focus)));
    }
    block.render(place.frame, buf);
    for (k, line) in lines.into_iter().skip(scroll).take(visible).enumerate() {
        line.render(
            Rect {
                y: place.body.y + k as u16,
                height: 1,
                ..place.body
            },
            buf,
        );
    }
}
