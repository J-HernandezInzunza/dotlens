use dotlens_core::Theme;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use crate::app::{App, Notice, NoticeKind};
use crate::fixture;

fn screen(app: &App, width: u16, height: u16) -> Terminal<TestBackend> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| super::draw(app, frame)).unwrap();
    terminal
}

#[test]
fn the_main_screen_at_100_by_30() {
    let app = App::new(fixture::scenario(), Theme::Dark);
    insta::assert_snapshot!(screen(&app, 100, 30).backend());
}

#[test]
fn the_main_screen_at_80_by_24() {
    let app = App::new(fixture::scenario(), Theme::Dark);
    insta::assert_snapshot!(screen(&app, 80, 24).backend());
}

#[test]
fn the_dark_theme_colors() {
    let app = App::new(fixture::scenario(), Theme::Dark);
    insta::assert_debug_snapshot!(screen(&app, 100, 30).backend().buffer());
}

#[test]
fn the_light_theme_colors() {
    let app = App::new(fixture::scenario(), Theme::Light);
    insta::assert_debug_snapshot!(screen(&app, 100, 30).backend().buffer());
}

#[test]
fn nothing_to_do_and_no_upstream() {
    let app = App::new(fixture::quiet(), Theme::Dark);
    insta::assert_snapshot!(screen(&app, 80, 24).backend());
}

#[test]
fn a_notice_above_the_hints() {
    let mut app = App::new(fixture::scenario(), Theme::Dark);
    app.notice = Some(Notice {
        kind: NoticeKind::Done,
        text: "Captured 2 files".into(),
        warning: Some("1 left out (secret)".into()),
    });
    let terminal = screen(&app, 100, 30);
    let row: String = (0..100)
        .map(|x| terminal.backend().buffer()[(x, 27)].symbol().to_string())
        .collect();
    assert_eq!(row.trim_end(), " ✓ Captured 2 files · 1 left out (secret)");
}
