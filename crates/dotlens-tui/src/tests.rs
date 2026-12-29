use dotlens_core::Theme;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::style::Colored;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::{Terminal, TerminalOptions, Viewport};

use crate::app::App;
use crate::{Frame, draw, fixture, ui};

const WIDTH: u16 = 100;
const HEIGHT: u16 = 30;

/// What the terminal is sent for one screen.
fn written(app: &App, draw: impl FnOnce(&App, &mut Frame)) -> String {
    let mut out = Vec::new();
    let viewport = Viewport::Fixed(Rect::new(0, 0, WIDTH, HEIGHT));
    let backend = CrosstermBackend::new(&mut out);
    let mut terminal = Terminal::with_options(backend, TerminalOptions { viewport }).unwrap();
    terminal.draw(|frame| draw(app, frame)).unwrap();
    drop(terminal);
    String::from_utf8(out).unwrap()
}

/// How `text` looks where it's first written. The codes are read as a terminal reads them: an
/// empty one resets everything, as `0` does.
fn look(written: &str, text: &str) -> Modifier {
    let mut look = Modifier::empty();
    let mut looks = Vec::new();
    let mut screen = String::new();
    for (k, part) in written.split("\x1b[").enumerate() {
        let end = part.find(|c: char| c.is_ascii_alphabetic());
        let (code, shown) = match end {
            Some(end) if k > 0 => part.split_at(end + 1),
            _ => ("", part),
        };
        if let Some(codes) = code.strip_suffix('m') {
            for code in codes.split(';') {
                match code {
                    "" | "0" => look = Modifier::empty(),
                    "1" => look |= Modifier::BOLD,
                    "2" => look |= Modifier::DIM,
                    "7" => look |= Modifier::REVERSED,
                    "22" => look -= Modifier::BOLD | Modifier::DIM,
                    "27" => look -= Modifier::REVERSED,
                    "39" | "49" | "59" => {}
                    other => panic!("not expected without colors: {other}"),
                }
            }
        }
        screen.push_str(shown);
        looks.resize(screen.len(), look);
    }
    let at = screen.find(text);
    looks[at.unwrap_or_else(|| panic!("no {text:?} in {screen}"))]
}

/// One test for both, since crossterm's switch is the whole process's. The screen tests read
/// cells, before crossterm writes them, so they can't see this.
#[test]
fn no_color_keeps_what_isnt_color() {
    let app = App::new(fixture::scenario(), Theme::Dark);
    // With the two cells of a row's mark, which the pane's title doesn't have.
    let row = |k: usize| format!("  {}", app.data.overview.capture[k].file.path);

    Colored::set_ansi_color_disabled(true);
    let plain = written(&app, draw);
    Colored::set_ansi_color_disabled(false);
    let colored = written(&app, draw);

    assert_eq!(
        look(&plain, " dotlens "),
        Modifier::BOLD | Modifier::REVERSED
    );
    assert_eq!(look(&plain, &row(0)), Modifier::BOLD | Modifier::REVERSED);
    assert_eq!(look(&plain, &row(1)), Modifier::BOLD);
    // The box with the keys, and one without them.
    assert_eq!(look(&plain, "╭ 1 Capture"), Modifier::BOLD);
    assert_eq!(look(&plain, "╭ 2 Apply"), Modifier::DIM);
    // With colors on, nothing changes.
    assert_eq!(colored, written(&app, ui::draw));
}
