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

/// A key, as the tree gets it.
fn tree_key(app: &mut App, code: ratatui::crossterm::event::KeyCode) {
    app.update(crate::app::Msg::Key(
        ratatui::crossterm::event::KeyEvent::from(code),
    ));
}

/// Back out of the folder shown, onto it.
fn back(app: &mut App) {
    tree_key(app, ratatui::crossterm::event::KeyCode::Esc);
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
    let mut each_row = |app: &mut App| {
        let rows = app.tree.as_ref().unwrap().rows().len();
        for row in 0..rows {
            app.tree.as_mut().unwrap().selected = row;
            let (title, lines) = super::tree::details(app, 40);
            let body: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
            all.push(format!("[{title}]\n{}", body.join("\n")));
        }
    };
    each_row(&mut app);
    back(&mut app);
    each_row(&mut app);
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
    // The rows only: the details beside them name the selected path too.
    let rows = |app: &App| -> Vec<String> {
        let terminal = screen(app, 100, 30);
        (0..30)
            .map(|y| text_row(&terminal, y).chars().take(54).collect())
            .collect()
    };
    let find = |rows: &[String], needle: &str| {
        rows.iter()
            .find(|r| r.contains(needle))
            .unwrap_or_else(|| panic!("{needle}: {rows:#?}"))
            .clone()
    };
    select(&mut app, "~/.claude/CLAUDE.md");
    key(&mut app, 'i');
    let claude_md = find(&rows(&app), "CLAUDE.md ");
    assert!(claude_md.contains("→ ignore"), "{claude_md}");
    let (_, lines) = super::tree::details(&app, 40);
    let details: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    let details = details.join("\n");
    assert!(details.starts_with("Chosen: ignore."), "{details}");
    assert!(details.contains("space: ignore · nothing"), "{details}");

    back(&mut app);
    select(&mut app, "~/.npmrc");
    key(&mut app, ' ');
    let rows = rows(&app);
    let npmrc = find(&rows, ".npmrc ");
    assert!(npmrc.starts_with("│− "), "{npmrc}");
    assert!(npmrc.contains("→ stop tracking"), "{npmrc}");
    let claude = find(&rows, ".claude/ ");
    assert!(claude.starts_with("│± "), "{claude}");
    assert!(claude.contains("1 chosen inside"), "{claude}");
}

#[test]
fn hidden_rows_say_why_and_an_apps_own_list_isnt_named_in_its_folder() {
    let mut app = tree_with_claude_open(100, 30);
    tree_key(&mut app, ratatui::crossterm::event::KeyCode::Char('.'));
    let rows = |app: &App| -> Vec<String> {
        let terminal = screen(app, 100, 30);
        (0..30)
            .map(|y| text_row(&terminal, y).chars().take(54).collect())
            .collect()
    };
    let find = |rows: &[String], needle: &str| {
        rows.iter()
            .find(|r| r.contains(needle))
            .unwrap_or_else(|| panic!("{needle}: {rows:#?}"))
            .trim_end_matches([' ', '│'])
            .to_string()
    };
    let credentials = find(&rows(&app), ".credentials.json");
    assert!(credentials.ends_with(" left out"), "{credentials}");
    assert!(!credentials.contains("Claude Code"), "{credentials}");
    app.tree
        .as_mut()
        .unwrap()
        .select_path(&fixture::path("~/.claude/.credentials.json"));
    let (_, lines) = super::tree::details(&app, 40);
    let text: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    assert!(
        text.join(" ").contains("Claude Code"),
        "the details name the list"
    );

    back(&mut app);
    let home = rows(&app);
    assert!(find(&home, ".zshrc.orig").ends_with("backup copy · not tracked"));
    assert!(find(&home, ".cargo/").ends_with("toolchain · not tracked"));
    assert!(
        find(&home, ".ssh/").ends_with("SSH keys · left out"),
        "home's own lists still say which"
    );
    app.tree
        .as_mut()
        .unwrap()
        .select_path(&fixture::path("~/.zshrc.orig"));
    let (_, lines) = super::tree::details(&app, 40);
    let text: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    let text = text.join(" ");
    assert!(
        text.contains("Hidden until you press . : a backup copy is rarely config."),
        "{text}"
    );
}

#[test]
fn a_folders_children_put_their_outcome_at_the_right_and_count_what_is_hidden() {
    let mut app = tree_with_claude_open(100, 30);
    // Back home, onto ~/.claude, its listing read.
    back(&mut app);
    let children = |app: &App| -> Vec<String> {
        let (_, lines) = super::tree::details(app, 40);
        lines
            .iter()
            .map(|l| l.to_string())
            .filter(|l| l.starts_with("  "))
            .collect()
    };
    let shown = children(&app);
    let statusline = shown.iter().find(|l| l.contains("statusline.sh")).unwrap();
    assert_eq!(statusline.chars().count(), 40, "{statusline:?}");
    assert!(statusline.ends_with("script"), "{statusline:?}");
    let settings = shown.iter().find(|l| l.contains("settings.json")).unwrap();
    assert!(settings.ends_with("✓ tracked"), "{settings:?}");
    assert_eq!(shown.last().unwrap(), "  2 more hidden · . shows them");
    assert!(!shown.iter().any(|l| l.contains(".credentials.json")));

    tree_key(&mut app, ratatui::crossterm::event::KeyCode::Char('.'));
    let shown = children(&app);
    let credentials = shown
        .iter()
        .find(|l| l.contains(".credentials.json"))
        .unwrap();
    assert!(credentials.ends_with("  left out"), "{credentials:?}");
    assert!(!shown.iter().any(|l| l.contains("more hidden")));
    // "Logs, caches and runtime files · left out" doesn't fit beside the name: the reason goes
    // before the name is cut.
    let ds_store = shown.iter().find(|l| l.contains(".DS_Store")).unwrap();
    assert!(ds_store.ends_with(" left out"), "{ds_store:?}");
    assert!(ds_store.chars().count() <= 40, "{ds_store:?}");
}

#[test]
fn a_new_file_among_a_folders_children_says_new() {
    let mut app = crate::tree::tests::opened();
    use ratatui::crossterm::event::KeyCode;
    for folder in ["~/.config", "~/.config/herdr"] {
        app.tree
            .as_mut()
            .unwrap()
            .select_path(&fixture::path(folder));
        tree_key(&mut app, KeyCode::Char('l'));
        crate::tree::tests::answer(&mut app);
    }
    back(&mut app);
    let (_, lines) = super::tree::details(&app, 40);
    let keys = lines
        .iter()
        .map(|l| l.to_string())
        .find(|l| l.contains("keys.toml"))
        .unwrap();
    assert!(keys.ends_with(" new"), "{keys:?}");
}

/// The tree at home with `/` and `text` typed, the fixture's search answered.
fn filtered(text: &str) -> App {
    let mut app = crate::tree::tests::opened();
    for c in format!("/{text}").chars() {
        tree_key(&mut app, ratatui::crossterm::event::KeyCode::Char(c));
    }
    crate::tree::tests::answer(&mut app);
    app
}

#[test]
fn the_tree_searched_while_typing() {
    let app = filtered("set");
    insta::assert_snapshot!(screen(&app, 100, 30).backend());
}

#[test]
fn the_searchs_results_with_a_match_selected() {
    let mut app = filtered("s");
    tree_key(&mut app, ratatui::crossterm::event::KeyCode::Down);
    insta::assert_snapshot!(screen(&app, 100, 30).backend());
}

#[test]
fn matched_letters_are_in_the_key_color_and_a_long_path_keeps_its_end() {
    let app = filtered("set");
    let terminal = screen(&app, 64, 24);
    let buffer = terminal.backend().buffer();
    let row = (0..24)
        .find(|y| text_row(&terminal, *y).contains("settings.json"))
        .unwrap();
    let text = text_row(&terminal, row);
    let at = text.find("settings").unwrap();
    let column = text[..at].chars().count() as u16;
    let key = app.palette.key;
    for k in 0..3 {
        assert_eq!(buffer[(column + k, row)].fg, key, "{text}");
    }
    assert_ne!(buffer[(column + 3, row)].fg, key, "{text}");

    // A path too long for the row keeps its end, where the file is.
    let mut app = filtered("statusline");
    app.update(crate::app::Msg::Resize {
        width: 32,
        height: 24,
    });
    let terminal = screen(&app, 32, 24);
    let row = (0..24)
        .map(|y| text_row(&terminal, y))
        .find(|r| r.contains("statusline.sh"))
        .unwrap();
    assert!(row.contains("…"), "{row}");
    assert!(row.contains("statusline.sh"), "{row}");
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

#[test]
fn a_capped_search_says_where_it_stopped() {
    let mut app = filtered("s");
    let tree = app.tree.as_mut().unwrap();
    tree.filter.as_mut().unwrap().capped = true;
    let terminal = screen(&app, 120, 30);
    let line = text_row(&terminal, 2);
    assert!(line.contains("stopped after 50,000 paths"), "{line}");
}

#[test]
fn a_script_short_of_room_drops_its_detail_whole() {
    let mut app = filtered("deploy");
    for width in 60..=120 {
        app.update(crate::app::Msg::Resize { width, height: 24 });
        let terminal = screen(&app, width, 24);
        let row = (0..24)
            .map(|y| text_row(&terminal, y))
            .find(|r| r.contains("production.sh"))
            .unwrap();
        assert!(!row.contains("scriptnot"), "at {width}: {row}");
        assert!(row.contains("not tracked"), "at {width}: {row}");
    }
}

/// The details pane's lines for the row at `at`, its preview read.
fn pane_for(at: &str) -> Vec<String> {
    let mut app = crate::tree::tests::opened();
    if let Some(folder) = fixture::path(at).parent() {
        app.tree.as_mut().unwrap().select_path(&folder);
        tree_key(&mut app, ratatui::crossterm::event::KeyCode::Enter);
        crate::tree::tests::answer(&mut app);
    }
    tree_key(&mut app, ratatui::crossterm::event::KeyCode::Char('.'));
    app.tree.as_mut().unwrap().select_path(&fixture::path(at));
    app.update(crate::app::Msg::Resize {
        width: 100,
        height: 30,
    });
    crate::tree::tests::answer(&mut app);
    let (_, lines) = super::tree::details(&app, 40);
    lines.iter().map(|l| l.to_string()).collect()
}

#[test]
fn the_pane_shows_the_top_of_a_file() {
    let lines = pane_for("~/.claude/settings.json");
    let at = lines
        .iter()
        .position(|l| l.contains("contents · enter shows it all"))
        .unwrap_or_else(|| panic!("{lines:#?}"));
    // Under the heading, the note that a secret was masked, then the file.
    assert_eq!(lines[at + 2], "{");
    assert_eq!(lines[at + 4], "  \"key\": \"****\"");
}

#[test]
fn the_pane_says_why_a_file_isnt_shown() {
    // Joined as the words read, across the pane's wrapping.
    let said = |at: &str| pane_for(at).join(" ");
    assert!(said("~/.zshrc.orig").contains("Not shown: it isn't text."));
    assert!(said("~/.gitconfig").contains(
        "Not shown: 3125 KiB. dotlens tracks files up to 2048 KiB: raise max_file_kib under [limits] in dotlens.toml for bigger ones."
    ));
    assert!(said("~/.claude/.credentials.json").contains("Not shown: dotlens leaves it out."));
}

#[test]
fn the_viewer_at_100_by_30() {
    let mut app = crate::tree::tests::opened();
    app.tree
        .as_mut()
        .unwrap()
        .select_path(&fixture::path("~/.claude"));
    tree_key(&mut app, ratatui::crossterm::event::KeyCode::Enter);
    crate::tree::tests::answer(&mut app);
    app.tree
        .as_mut()
        .unwrap()
        .select_path(&fixture::path("~/.claude/statusline.sh"));
    app.update(crate::app::Msg::Resize {
        width: 100,
        height: 30,
    });
    crate::tree::tests::answer(&mut app);
    tree_key(&mut app, ratatui::crossterm::event::KeyCode::Enter);
    insta::assert_snapshot!(screen(&app, 100, 30).backend());
}

#[test]
fn the_pane_and_the_viewer_say_when_secrets_were_masked() {
    let lines = pane_for("~/.claude/settings.json");
    assert!(
        lines
            .join(" ")
            .contains("Secret-looking values show as ****."),
        "{lines:#?}"
    );
    let path = fixture::path("~/.claude/settings.json");
    let view = crate::dialog::viewer(
        &crate::theme::Palette::of(dotlens_core::Theme::Dark),
        &path,
        &Ok(fixture::preview(&path)),
    );
    assert_eq!(view.title, "~/.claude/settings.json · 4 lines · 1 masked");
}

#[test]
fn a_new_file_its_lists_take_says_it_waits_in_capture() {
    let mut app = crate::tree::tests::opened();
    app.data.overview.capture.push(fixture::row(
        "~/.claude/settings.json",
        dotlens_core::State::Untracked,
        None,
    ));
    let at = fixture::path("~/.claude");
    app.tree.as_mut().unwrap().select_path(&at);
    tree_key(&mut app, ratatui::crossterm::event::KeyCode::Enter);
    crate::tree::tests::answer(&mut app);
    app.tree
        .as_mut()
        .unwrap()
        .select_path(&fixture::path("~/.claude/settings.json"));
    let (_, lines) = super::tree::details(&app, 40);
    let text: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    let text = text.join(" ");
    assert!(text.contains("it waits in Capture"), "{text}");
    assert!(!text.contains("Undecided"), "{text}");
}

#[test]
fn a_long_title_in_the_pane_keeps_its_end() {
    let mut app = crate::tree::tests::opened();
    for at in ["~/.claude", "~/.claude/skills"] {
        app.tree.as_mut().unwrap().select_path(&fixture::path(at));
        tree_key(&mut app, ratatui::crossterm::event::KeyCode::Enter);
        crate::tree::tests::answer(&mut app);
    }
    app.tree
        .as_mut()
        .unwrap()
        .select_path(&fixture::path("~/.claude/skills/deploy-to-production.sh"));
    let terminal = screen(&app, 80, 24);
    let title = text_row(&terminal, 2);
    assert!(
        title.contains("│ …") && title.contains("skills/deploy-to-production.sh │"),
        "{title}"
    );
}

#[test]
fn a_tree_longer_than_its_box_says_where_it_is() {
    let mut app = crate::tree::tests::opened();
    tree_key(&mut app, ratatui::crossterm::event::KeyCode::Char('.'));
    app.update(crate::app::Msg::Resize {
        width: 80,
        height: 12,
    });
    let terminal = screen(&app, 80, 12);
    // The box runs from row 1 to row 8: six rows of the nine shown.
    let bottom = text_row(&terminal, 8);
    assert!(bottom.contains(" 1–6 of 9 "), "{bottom}");
}

#[test]
fn the_search_line_never_covers_what_is_typed() {
    let mut app = filtered("settings");
    for (searching, capped) in [(false, false), (true, false), (false, true)] {
        let filter = app.tree.as_mut().unwrap().filter.as_mut().unwrap();
        filter.searching = searching;
        filter.capped = capped;
        for width in 40..=120 {
            app.update(crate::app::Msg::Resize { width, height: 24 });
            let line = text_row(&screen(&app, width, 24), 2);
            assert!(line.contains("/  settings▏ "), "at {width}: {line}");
            // A search that stopped early says so at every width, if only with a `+`.
            assert_eq!(line.contains("1+"), capped, "at {width}: {line}");
        }
    }
}

#[test]
fn a_query_longer_than_its_line_keeps_its_end() {
    let app = filtered("a-very-long-query-that-goes-on-and-on-past-the-edge-of-the-list");
    let line = text_row(&screen(&app, 80, 24), 2);
    assert!(line.contains("…"), "{line}");
    assert!(line.contains("edge-of-the-list▏"), "{line}");
}

#[test]
fn the_search_line_shows_the_cursor_where_typing_goes() {
    use ratatui::crossterm::event::KeyCode;
    let mut app = filtered("settings");
    for _ in 0..3 {
        tree_key(&mut app, KeyCode::Left);
    }
    let line = text_row(&screen(&app, 80, 24), 2);
    assert!(line.contains("/  setti▏ngs "), "{line}");

    // Longer than its line: the part around the cursor shows, cut on the sides that go on.
    let mut app = filtered("a-very-long-query-that-goes-on-and-on-past-the-edge-of-the-list");
    tree_key(&mut app, KeyCode::Home);
    let line = text_row(&screen(&app, 80, 24), 2);
    assert!(line.contains("▏a-very-long"), "{line}");
    assert!(line.contains("…"), "{line}");
    let length = app
        .tree
        .as_ref()
        .unwrap()
        .filter
        .as_ref()
        .unwrap()
        .query
        .len();
    for step in 0..=length {
        let line = text_row(&screen(&app, 80, 24), 2);
        assert!(line.contains('▏'), "{step} along: {line}");
        tree_key(&mut app, KeyCode::Right);
    }
}

#[test]
fn hints_short_of_room_keep_the_way_back_and_the_save() {
    use ratatui::crossterm::event::KeyCode;
    let mut app = tree_with_claude_open(100, 30);
    let hints_at = |app: &mut App, width: u16| {
        app.update(crate::app::Msg::Resize { width, height: 24 });
        text_row(&screen(app, width, 24), 22)
    };
    for width in 44..=140 {
        assert!(
            hints_at(&mut app, width).contains("esc back to home"),
            "{width}"
        );
    }
    tree_key(&mut app, KeyCode::Char(' '));
    for width in 50..=140 {
        let row = hints_at(&mut app, width);
        assert!(row.contains("esc back to home"), "at {width}: {row}");
        assert!(row.contains("s review and save"), "at {width}: {row}");
    }
}

/// The tree's row holding `needle`, and the color of the cell where `word` starts in it.
fn row_color(app: &App, needle: &str, word: &str) -> (String, ratatui::style::Color) {
    let terminal = screen(app, 100, 30);
    let y = (2..28)
        .find(|y| text_row(&terminal, *y).contains(needle))
        .unwrap();
    let text: String = text_row(&terminal, y).chars().take(54).collect();
    let at = text.find(word).unwrap_or_else(|| panic!("{word}: {text}"));
    let x = text[..at].chars().count() as u16;
    (text, terminal.backend().buffer()[(x, y)].fg)
}

/// The scenario's home with `change` made to the node at `at`.
fn home_with(at: &str, change: impl Fn(&mut dotlens_core::Node)) -> App {
    let mut app = crate::tree::tests::opened();
    // Off the row looked at: the selected one is in reverse video, without its colors.
    app.tree
        .as_mut()
        .unwrap()
        .select_path(&fixture::path("~/.npmrc"));
    let listing = app.tree.as_mut().unwrap().listings.get_mut(&None).unwrap();
    let node = listing
        .nodes
        .iter_mut()
        .find(|node| node.path == fixture::path(at))
        .unwrap();
    change(node);
    app
}

#[test]
fn a_folder_with_only_some_of_it_tracked_stands_out_from_the_untracked() {
    use dotlens_core::NodeStatus;
    let green = crate::theme::Palette::of(Theme::Dark).partly;
    // Holding tracked entries, and an entry that takes only what was picked, say the same.
    let app = crate::tree::tests::opened();
    let (_, color) = row_color(&app, ".config/", "◐ partly tracked");
    assert_eq!(color, green);
    let app = home_with("~/.config", |node| {
        node.status = NodeStatus::Tracked;
        node.partial = true;
    });
    let (_, color) = row_color(&app, ".config/", "◐ partly tracked");
    assert_eq!(color, green);
}

#[test]
fn a_recipe_has_its_own_color_and_gives_way_to_what_is_tracked_without_it() {
    use dotlens_core::NodeStatus;
    let palette = crate::theme::Palette::of(Theme::Dark);
    assert_ne!(palette.recipe, palette.muted);
    let row = |status: NodeStatus, partial: bool| {
        home_with("~/.claude", move |node| {
            node.status = status.clone();
            node.partial = partial;
        })
    };
    let (text, color) = row_color(
        &row(NodeStatus::NotTracked, false),
        ".claude/",
        "claude recipe",
    );
    assert_eq!(color, palette.recipe);
    assert!(text.contains("claude recipe · not tracked"), "{text}");
    let (text, _) = row_color(
        &row(NodeStatus::Tracked, false),
        ".claude/",
        "claude recipe",
    );
    assert!(text.contains("claude recipe · ✓ tracked"), "{text}");
    let (text, _) = row_color(&row(NodeStatus::Tracked, true), ".claude/", "claude recipe");
    assert!(text.contains("claude recipe · ◐ partly tracked"), "{text}");
    // Files tracked in it on their own: the recipe isn't in use, so the row doesn't say it.
    let (text, _) = row_color(&row(NodeStatus::HoldsTracked, false), ".claude/", "◐");
    assert!(!text.contains("recipe"), "{text}");
}

#[test]
fn an_active_search_keeps_its_badge_and_its_words_bright() {
    use ratatui::style::Modifier;
    let mut app = filtered("set");
    for typing in [true, false] {
        app.tree.as_mut().unwrap().filter.as_mut().unwrap().typing = typing;
        let terminal = screen(&app, 100, 30);
        let line = text_row(&terminal, 2);
        assert!(line.starts_with("│ /  set"), "{line}");
        let cell = |x: u16| terminal.backend().buffer()[(x, 2)].clone();
        for x in 1..4 {
            assert_eq!(cell(x).fg, app.palette.key, "the badge at {x}");
            assert!(cell(x).modifier.contains(Modifier::REVERSED), "at {x}");
        }
        for x in 5..8 {
            assert_ne!(
                cell(x).fg,
                app.palette.muted,
                "the words, not the count's gray"
            );
            assert!(cell(x).modifier.contains(Modifier::BOLD), "at {x}");
        }
        let count = line.find("1 match").unwrap();
        let x = line[..count].chars().count() as u16;
        assert_eq!(cell(x).fg, app.palette.muted);
    }
}
