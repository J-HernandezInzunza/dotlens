use dotlens_core::Theme;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use crate::app::{App, Notice, NoticeKind, Request};
use crate::fixture;

pub(crate) fn screen(app: &App, width: u16, height: u16) -> Terminal<TestBackend> {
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

#[test]
fn notes_drop_their_detail_before_a_path_is_cut() {
    let app = App::new(fixture::scenario(), Theme::Dark);
    let terminal = screen(&app, 80, 24);
    let row = |y: u16| -> String {
        (0..32)
            .map(|x| terminal.backend().buffer()[(x, y)].symbol().to_string())
            .collect()
    };
    // At 80 columns the conflict row can't hold "changed here and on laptop" beside ~/.zshrc.
    let conflict = (0..24).map(row).find(|r| r.contains("~/.zshrc")).unwrap();
    assert!(conflict.contains("both sides"), "{conflict}");
}

#[test]
fn a_title_too_long_for_its_box_ends_in_an_ellipsis() {
    let app = App::new(fixture::scenario(), Theme::Dark);
    let terminal = screen(&app, 80, 24);
    // Undecided's box is 33 columns wide here.
    let top: String = (0..33)
        .map(|x| terminal.backend().buffer()[(x, 14)].symbol().to_string())
        .collect();
    assert!(top.starts_with("╭ 4 Undecided (3 new"), "{top}");
    assert!(top.ends_with("… ╮"), "{top}");
}

#[test]
fn the_keys_screen() {
    let mut app = App::new(fixture::scenario(), Theme::Dark);
    app.update(crate::app::Msg::Key(
        ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Char('?')),
    ));
    insta::assert_snapshot!(screen(&app, 100, 30).backend());
}

fn tree_with_claude_open(width: u16, height: u16) -> App {
    let mut app = crate::tree::tests::opened();
    app.update(crate::app::Msg::Resize { width, height });
    app.update(crate::app::Msg::Key(
        ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Enter),
    ));
    crate::tree::tests::answer(&mut app);
    app
}

#[test]
fn the_tree_at_100_by_30() {
    let app = tree_with_claude_open(100, 30);
    insta::assert_snapshot!(screen(&app, 100, 30).backend());
}

#[test]
fn the_tree_at_80_by_24() {
    let app = tree_with_claude_open(80, 24);
    insta::assert_snapshot!(screen(&app, 80, 24).backend());
}

#[test]
fn the_tree_details_for_each_kind_of_row() {
    let mut app = tree_with_claude_open(100, 30);
    let mut all = Vec::new();
    let rows = app.tree.as_ref().unwrap().rows().len();
    for row in 0..rows {
        app.tree.as_mut().unwrap().selected = row;
        let (title, lines) = super::tree::details(&app, 40);
        let body: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        all.push(format!("[{title}]\n{}", body.join("\n")));
    }
    insta::assert_snapshot!(all.join("\n\n"));
}

#[test]
fn below_80_columns_the_diff_goes_under_the_lists() {
    let app = App::new(fixture::scenario(), Theme::Dark);
    insta::assert_snapshot!(screen(&app, 64, 24).backend());
}

#[test]
fn a_narrow_tree_has_no_details() {
    let app = tree_with_claude_open(64, 24);
    insta::assert_snapshot!(screen(&app, 64, 24).backend());
}

#[test]
fn the_selected_row_starts_with_its_path_no_marker() {
    let app = App::new(fixture::scenario(), Theme::Dark);
    let terminal = screen(&app, 100, 30);
    let row = text_row(&terminal, 2);
    // The border, the mark's two cells, then the path.
    assert!(row.starts_with("│  ~/.config/gh/config.yml"), "{row}");
    let all: String = (0..30).map(|y| text_row(&terminal, y)).collect();
    assert!(!all.contains('›'), "{all}");
}

#[test]
fn the_keys_box_says_it_holds_the_setup_too() {
    let mut app = App::new(fixture::scenario(), Theme::Dark);
    app.update(crate::app::Msg::Key(
        ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Char('?')),
    ));
    let terminal = screen(&app, 100, 30);
    let top: String = (0..100)
        .map(|x| terminal.backend().buffer()[(x, 1)].symbol().to_string())
        .collect();
    assert!(top.contains("╭ Keys and setup ─"), "{top}");
}

fn with_plan(label: &str, danger: bool) -> App {
    let mut app = App::new(fixture::scenario(), Theme::Dark);
    app.dialog = Some(crate::dialog::Dialog::Plan(fixture::plan(Some(
        crate::dialog::Confirm {
            label: label.into(),
            danger,
            then: crate::dialog::Then::Ask(Request::Apply),
        },
    ))));
    app
}

fn text_row(terminal: &Terminal<TestBackend>, y: u16) -> String {
    let width = terminal.backend().buffer().area.width;
    (0..width)
        .map(|x| terminal.backend().buffer()[(x, y)].symbol().to_string())
        .collect()
}

#[test]
fn a_plan_at_100_by_30() {
    let app = with_plan("apply 1 file", false);
    insta::assert_snapshot!(screen(&app, 100, 30).backend());
}

#[test]
fn a_plan_wraps_its_prose_and_cuts_its_diffs() {
    let mut app = with_plan("apply 1 file", false);
    app.update(crate::app::Msg::Resize {
        width: 100,
        height: 30,
    });
    let terminal = screen(&app, 100, 30);
    let rows: Vec<String> = (0..30).map(|y| text_row(&terminal, y)).collect();
    let path = rows.iter().position(|r| r.contains("export PATH")).unwrap();
    assert!(
        !rows[path + 1].contains("homebrew"),
        "the diff line isn't wrapped: {}",
        rows[path + 1]
    );
    app.update(crate::app::Msg::Key(
        ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Char('G')),
    ));
    let terminal = screen(&app, 100, 30);
    let rows: Vec<String> = (0..30).map(|y| text_row(&terminal, y)).collect();
    let first = rows
        .iter()
        .position(|r| r.contains("Afterwards ~/.zshrc"))
        .unwrap();
    assert!(
        rows[first + 1].contains("if this turns out wrong"),
        "the prose wraps onto the next line: {}",
        rows[first + 1]
    );
}

#[test]
fn a_plan_that_deletes_says_so_in_red() {
    let app = with_plan("delete ~/.npmrc", true);
    let terminal = screen(&app, 100, 30);
    let buffer = terminal.backend().buffer();
    let (y, row) = (0..30)
        .map(|y| (y, text_row(&terminal, y)))
        .find(|(_, r)| r.contains("enter delete ~/.npmrc · esc cancel"))
        .expect("the confirm key on the box's bottom edge");
    let x = row[..row.find("delete").unwrap()].chars().count() as u16;
    let cell = &buffer[(x, y)];
    assert_eq!(cell.fg, app.palette.error);
    assert!(cell.modifier.contains(ratatui::style::Modifier::BOLD));
    // Keys look like keys; only the action that deletes is red.
    let column = |text: &str| row[..row.find(text).unwrap()].chars().count() as u16;
    assert_eq!(buffer[(column("enter"), y)].fg, app.palette.key);
    assert_eq!(buffer[(column("esc"), y)].fg, app.palette.key);
    assert_ne!(buffer[(column("cancel"), y)].fg, app.palette.error);

    let app = with_plan("apply 1 file", false);
    let terminal = screen(&app, 100, 30);
    let (y, row) = (0..30)
        .map(|y| (y, text_row(&terminal, y)))
        .find(|(_, r)| r.contains("enter apply 1 file · esc cancel"))
        .unwrap();
    let x = row[..row.find("apply 1").unwrap()].chars().count() as u16;
    assert_ne!(terminal.backend().buffer()[(x, y)].fg, app.palette.error);
}

#[test]
fn marked_rows_and_their_count_show() {
    let mut app = App::new(fixture::scenario(), Theme::Dark);
    app.update(crate::app::Msg::Resize {
        width: 100,
        height: 30,
    });
    for c in "2 j ".chars() {
        app.update(crate::app::Msg::Key(
            ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Char(c)),
        ));
    }
    let terminal = screen(&app, 100, 30);
    let rows: Vec<String> = (0..30).map(|y| text_row(&terminal, y)).collect();
    assert!(
        rows.iter().any(|r| r.contains("╭ 2 Apply (3) · 2 marked ")),
        "{rows:#?}"
    );
    // The mark has its own column, first after the border.
    let marked = rows
        .iter()
        .filter(|r| r.chars().nth(1) == Some('●'))
        .count();
    assert_eq!(marked, 2, "{rows:#?}");
}

#[test]
fn a_tall_dialog_leaves_the_header_and_notice_line_showing() {
    let mut app = with_plan("apply 1 file", false);
    app.notice = Some(Notice {
        kind: NoticeKind::Info,
        text: "Back from the merge tool: review the result, then confirm.".into(),
        warning: None,
    });
    let terminal = screen(&app, 100, 30);
    assert!(text_row(&terminal, 0).starts_with(" dotlens "));
    assert_eq!(
        text_row(&terminal, 27).trim_end(),
        " ↻ Back from the merge tool: review the result, then confirm."
    );
}

#[test]
fn the_undo_lists_hints_are_labelled_undo() {
    let mut app = App::new(fixture::scenario(), Theme::Dark);
    app.dialog = Some(crate::dialog::Dialog::Undo {
        backups: vec![crate::app::Backup {
            id: "20261218T143200Z".into(),
            kind: dotlens_core::BackupKind::Restore,
            at: "today 14:32".into(),
            files: vec![fixture::path("~/.zshrc")],
        }],
        selected: 0,
        scroll: 0,
    });
    let terminal = screen(&app, 100, 30);
    assert!(
        text_row(&terminal, 28).starts_with(" Undo:      j/k choose"),
        "{}",
        text_row(&terminal, 28)
    );
}

#[test]
fn undecided_rows_show_what_is_chosen_folded_or_open() {
    let mut app = App::new(fixture::scenario(), Theme::Dark);
    app.update(crate::app::Msg::Resize {
        width: 100,
        height: 30,
    });
    let key = |app: &mut App, c: char| {
        app.update(crate::app::Msg::Key(
            ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Char(c)),
        ))
    };
    // keys.toml: track. themes/: ignore, then dawn.toml back to nothing.
    for c in "4 jij ".chars() {
        key(&mut app, c);
    }
    let terminal = screen(&app, 100, 30);
    // The panels only: the right pane's title names a file too.
    let rows: Vec<String> = (0..30)
        .map(|y| text_row(&terminal, y).chars().take(41).collect())
        .collect();
    let find = |needle: &str| {
        rows.iter()
            .find(|r| r.contains(needle))
            .unwrap_or_else(|| panic!("{needle}: {rows:#?}"))
            .clone()
    };
    assert!(find("╭ 4 Undecided").contains("· 2 chosen"), "{rows:#?}");
    let keys = find("keys.toml");
    assert!(
        keys.starts_with("│+ ") && keys.contains("→ track"),
        "{keys}"
    );
    let themes = find("themes/");
    assert!(themes.starts_with("│± "), "{themes}");
    assert!(
        themes.contains("1 ignore"),
        "the folder says what's chosen: {themes}"
    );
    let dusk = find("dusk.toml");
    assert!(
        dusk.starts_with("│× ") && dusk.contains("→ ignore"),
        "{dusk}"
    );
    assert!(find("dawn.toml").contains(" new "), "dawn has no choice");
    let x = keys.chars().position(|c| c == '+').unwrap() as u16;
    let y = rows.iter().position(|r| r.contains("keys.toml")).unwrap() as u16;
    assert_eq!(terminal.backend().buffer()[(x, y)].fg, app.palette.fresh);
}

#[test]
fn a_tight_undecided_title_keeps_its_choices_and_drops_the_count() {
    use dotlens_core::view::Choice;
    let mut app = App::new(fixture::scenario(), Theme::Dark);
    for path in [
        "~/.config/herdr/keys.toml",
        "~/.config/herdr/themes/dawn.toml",
    ] {
        app.choices.insert(fixture::path(path), Choice::Track);
    }
    let terminal = screen(&app, 100, 30);
    let title = (0..30)
        .map(|y| text_row(&terminal, y))
        .find(|r| r.contains("4 Undecided"))
        .unwrap();
    assert!(title.starts_with("╭ 4 Undecided · 2 chosen ─"), "{title}");
}

#[test]
fn tree_rows_show_choices_and_folders_what_is_chosen_inside() {
    let mut app = tree_with_claude_open(100, 30);
    let key = |app: &mut App, c: char| {
        app.update(crate::app::Msg::Key(
            ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Char(c)),
        ))
    };
    let select = |app: &mut App, at: &str| {
        app.tree.as_mut().unwrap().select_path(&fixture::path(at));
    };
    select(&mut app, "~/.npmrc");
    key(&mut app, ' ');
    select(&mut app, "~/.claude/CLAUDE.md");
    key(&mut app, 'i');
    let terminal = screen(&app, 100, 30);
    // The rows only: the details beside them name the selected path too.
    let rows: Vec<String> = (0..30)
        .map(|y| text_row(&terminal, y).chars().take(54).collect())
        .collect();
    let find = |needle: &str| {
        rows.iter()
            .find(|r| r.contains(needle))
            .unwrap_or_else(|| panic!("{needle}: {rows:#?}"))
            .clone()
    };
    let npmrc = find(".npmrc ");
    assert!(npmrc.starts_with("│− "), "{npmrc}");
    assert!(npmrc.contains("→ stop tracking"), "{npmrc}");
    let claude_md = find("CLAUDE.md ");
    assert!(claude_md.contains("→ ignore"), "{claude_md}");
    let claude = find(".claude/ ");
    assert!(claude.starts_with("│± "), "{claude}");
    assert!(claude.contains("1 chosen inside"), "{claude}");

    let (_, lines) = super::tree::details(&app, 40);
    let details: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    let details = details.join("\n");
    assert!(details.starts_with("Chosen: ignore."), "{details}");
    assert!(details.contains("space: ignore · nothing"), "{details}");
}

#[test]
fn a_chosen_suggested_folder_no_longer_says_nothing_is_chosen() {
    let mut app = tree_with_claude_open(100, 30);
    app.tree
        .as_mut()
        .unwrap()
        .select_path(&fixture::path("~/.claude/commands"));
    app.update(crate::app::Msg::Key(
        ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Char('t')),
    ));
    let (_, lines) = super::tree::details(&app, 40);
    let text: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    let text = text.join(" ");
    assert!(text.contains("Chosen: track."), "{text}");
    assert!(!text.contains("until you choose"), "{text}");
}

#[test]
fn a_marked_row_shows_its_mark_where_the_lead_starts() {
    let mut app = App::new(fixture::scenario(), Theme::Dark);
    for c in "2 ".chars() {
        app.update(crate::app::Msg::Key(
            ratatui::crossterm::event::KeyEvent::from(ratatui::crossterm::event::KeyCode::Char(c)),
        ));
    }
    let terminal = screen(&app, 100, 30);
    let marked: Vec<String> = (0..30)
        .map(|y| text_row(&terminal, y))
        .filter(|r| r.starts_with("│● ~"))
        .collect();
    assert_eq!(marked.len(), 1, "the mark, then the path");
}

#[test]
fn the_undo_list_marks_the_selected_backup() {
    let mut app = App::new(fixture::scenario(), Theme::Dark);
    let backup = |at: &str| crate::app::Backup {
        id: at.into(),
        kind: dotlens_core::BackupKind::Restore,
        at: at.into(),
        files: vec![fixture::path("~/.zshrc")],
    };
    app.dialog = Some(crate::dialog::Dialog::Undo {
        backups: vec![backup("today 14:32"), backup("today 14:30")],
        selected: 1,
        scroll: 0,
    });
    let terminal = screen(&app, 100, 30);
    let rows: Vec<String> = (0..30).map(|y| text_row(&terminal, y)).collect();
    assert!(
        rows.iter()
            .any(|r| r.contains(" today 14:30") && !r.contains('›')),
        "{rows:#?}"
    );
    assert!(
        rows.iter().any(|r| r.contains("  today 14:32")),
        "{rows:#?}"
    );
}

/// The header row as text.
fn header(app: &App) -> String {
    screen(app, 120, 30).backend().buffer().content[..120]
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

#[test]
fn the_header_counts_files_in_sync_against_every_tracked_file() {
    // Capture 2, Apply 3, Conflicts 1, in sync 3; Undecided's new files aren't tracked yet.
    let app = App::new(fixture::scenario(), Theme::Dark);
    assert!(
        header(&app).contains("· 3 of 9 files in sync"),
        "{}",
        header(&app)
    );

    let app = App::new(fixture::quiet(), Theme::Dark);
    assert!(
        header(&app).contains("all 3 files in sync"),
        "{}",
        header(&app)
    );

    let mut data = fixture::quiet();
    data.overview.in_sync.truncate(1);
    let app = App::new(data, Theme::Dark);
    assert!(
        header(&app).contains("· 1 file in sync"),
        "{}",
        header(&app)
    );

    let mut data = fixture::quiet();
    data.overview.in_sync.clear();
    let app = App::new(data, Theme::Dark);
    assert!(
        header(&app).contains("nothing tracked yet"),
        "{}",
        header(&app)
    );
}

#[test]
fn the_selected_row_is_drawn_in_reverse_with_the_terminals_own_colors() {
    use ratatui::style::{Color, Modifier};
    for theme in [Theme::Dark, Theme::Light] {
        let app = App::new(fixture::scenario(), theme);
        let terminal = screen(&app, 100, 30);
        let buffer = terminal.backend().buffer();
        // Row 2 is Capture's first row, selected: its text and the rest of the row.
        for x in [4, 30] {
            let cell = &buffer[(x, 2)];
            assert!(
                cell.modifier.contains(Modifier::REVERSED),
                "{theme:?} {x}: {cell:?}"
            );
            assert_eq!(
                (cell.fg, cell.bg),
                (Color::Reset, Color::Reset),
                "{theme:?} {x}"
            );
        }
    }
}
