use dotlens_core::Theme;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::*;
use crate::fixture;

fn key(code: KeyCode) -> Msg {
    Msg::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

#[test]
fn starts_on_the_first_panel_with_rows() {
    let app = App::new(fixture::scenario(), Theme::Dark);
    assert_eq!(app.focus, Panel::Capture);

    let mut data = fixture::scenario();
    data.overview.capture.clear();
    let app = App::new(data, Theme::Dark);
    assert_eq!(app.focus, Panel::Apply);

    let app = App::new(fixture::quiet(), Theme::Dark);
    assert_eq!(app.focus, Panel::Tracked, "nothing to do: what there is");
}

#[test]
fn q_asks_and_q_or_esc_again_quits() {
    for second in [KeyCode::Char('q'), KeyCode::Esc] {
        let mut app = App::new(fixture::scenario(), Theme::Dark);
        app.update(key(KeyCode::Char('q')));
        assert!(!app.quit);
        assert!(matches!(app.dialog, Some(Dialog::Quit(_))));
        app.update(key(second));
        assert!(app.quit, "{second:?}");
    }
}

#[test]
fn esc_on_the_main_screen_asks_to_quit_and_esc_again_quits() {
    let mut app = app();
    app.update(key(KeyCode::Esc));
    assert!(matches!(app.dialog, Some(Dialog::Quit(_))));
    app.update(key(KeyCode::Esc));
    assert!(app.quit);
}

#[test]
fn enter_on_the_quit_question_goes_back() {
    let mut app = app();
    app.update(key(KeyCode::Esc));
    app.update(key(KeyCode::Enter));
    assert!(app.dialog.is_none());
    assert!(!app.quit);
}

#[test]
fn esc_leaves_the_diff_then_clears_marks_before_it_asks_to_quit() {
    let mut app = app();
    press(&mut app, "0");
    app.update(key(KeyCode::Esc));
    assert!(!app.diff);
    assert!(app.dialog.is_none(), "esc left the diff first");
    press(&mut app, " ");
    app.update(key(KeyCode::Esc));
    assert!(app.marked[0].is_empty());
    assert!(app.dialog.is_none(), "esc cleared the marks first");
    app.update(key(KeyCode::Esc));
    assert!(matches!(app.dialog, Some(Dialog::Quit(_))));
}

#[test]
fn the_quit_question_says_what_isnt_saved_or_pushed() {
    let mut app = app();
    let mut tree = crate::tree::Tree::default();
    let choice = Some(crate::tree::TreeChoice::StopTracking);
    tree.choose(&fixture::home().nodes[1], choice);
    app.tree = Some(tree);
    press(&mut app, "q");
    let place = crate::dialog::place(&app, app.area).unwrap();
    let text: Vec<String> = crate::dialog::lines(&app, place.body.width)
        .iter()
        .map(|l| l.to_string())
        .collect();
    let text = text.join("\n");
    assert!(text.contains("1 unsaved choice would be lost."), "{text}");
    assert!(text.contains("1 commit isn't pushed yet"), "{text}");
}

#[test]
fn new_files_that_came_with_a_folder_are_one_line_until_opened() {
    let mut app = app();
    let lines = |app: &App| -> Vec<String> {
        app.lines(Panel::Capture)
            .iter()
            .map(|line| match line {
                PanelRow::File { row, inside } => {
                    let indent = if inside.is_some() { "  " } else { "" };
                    format!("{indent}{}", row.file.path)
                }
                PanelRow::Folder { path, rows, open } => {
                    format!("{path}/ {} {open}", rows.len())
                }
                other => panic!("not in Capture: {other:?}"),
            })
            .collect()
    };
    assert_eq!(
        lines(&app),
        [
            "~/.config/gh/config.yml",
            "~/.config/herdr/keys.toml",
            "~/.config/herdr/themes/ 2 false",
            "~/.gitconfig",
        ]
    );
    press(&mut app, "jj");
    app.update(key(KeyCode::Enter));
    assert!(!app.diff, "enter shows its files");
    assert_eq!(
        lines(&app)[2..5],
        [
            "~/.config/herdr/themes/ 2 true",
            "  ~/.config/herdr/themes/dawn.toml",
            "  ~/.config/herdr/themes/dusk.toml",
        ]
    );
    assert_eq!(app.selected[0], 2, "the cursor stays");
    app.update(key(KeyCode::Enter));
    assert_eq!(lines(&app).len(), 4);

    // One by itself needs no folder.
    app.data.overview.capture.remove(3);
    assert_eq!(lines(&app)[2], "~/.config/herdr/themes/dawn.toml");
}

fn marked(app: &App) -> Vec<String> {
    app.marked[0].iter().map(|path| path.to_string()).collect()
}

#[test]
fn space_on_a_folder_chooses_every_file_in_it() {
    let mut app = app();
    press(&mut app, "jj ");
    let both = [
        "~/.config/herdr/themes/dawn.toml",
        "~/.config/herdr/themes/dusk.toml",
    ];
    assert_eq!(marked(&app), both);
    press(&mut app, " ");
    assert!(marked(&app).is_empty());
    // With one of them chosen, the folder takes the rest too.
    app.update(key(KeyCode::Enter));
    press(&mut app, "j k ");
    assert_eq!(marked(&app), both);
}

/// The scenario with its changed files taken by a capture of everything, as the engine says.
fn with_defaults() -> App {
    let mut app = app();
    for row in &mut app.data.overview.capture {
        if row.file.state != State::Untracked {
            row.capture = Some(Action::Capture);
        }
    }
    app
}

#[test]
fn choosing_all_leaves_new_files_that_came_with_a_folder() {
    let mut app = with_defaults();
    press(&mut app, "A");
    assert_eq!(marked(&app), ["~/.config/gh/config.yml", "~/.gitconfig"]);
    assert_eq!(
        app.notice.as_ref().unwrap().text,
        "Chose 2 files. 3 new files came with a folder: choose those one by one."
    );
    // The ones chosen by hand stay; again clears them all.
    press(&mut app, "A");
    assert!(marked(&app).is_empty());
    press(&mut app, "j A");
    assert_eq!(marked(&app).len(), 3);

    let mut app = with_defaults();
    app.data
        .overview
        .capture
        .retain(|row| row.file.state == State::Untracked);
    app.data.overview.capture.truncate(1);
    press(&mut app, "A");
    assert!(marked(&app).is_empty());
    assert_eq!(
        app.notice.as_ref().unwrap().text,
        "1 new file came with a folder: choose that one by itself."
    );
}

/// The paths `i` asks to ignore.
fn ignored(app: &mut App) -> Vec<String> {
    app.take_requests()
        .into_iter()
        .filter_map(|request| match request {
            Request::Plan(write) if write.kind == WriteKind::Ignore => Some(write.ignores),
            _ => None,
        })
        .flatten()
        .map(|path| path.to_string())
        .collect()
}

#[test]
fn i_ignores_new_files_and_a_folder_whole() {
    let mut app = app();
    press(&mut app, "ji");
    assert_eq!(ignored(&mut app), ["~/.config/herdr/keys.toml"]);
    press(&mut app, "ji");
    assert_eq!(ignored(&mut app), ["~/.config/herdr/themes"]);
    // One of the folder's: only that one.
    app.update(key(KeyCode::Enter));
    press(&mut app, "ji");
    assert_eq!(ignored(&mut app), ["~/.config/herdr/themes/dawn.toml"]);
    // Chosen ones, with a changed file among them, which is left alone.
    press(&mut app, "k ggj g ");
    press(&mut app, "i");
    assert_eq!(
        ignored(&mut app),
        ["~/.config/herdr/themes", "~/.config/herdr/keys.toml"]
    );
}

#[test]
fn i_on_a_tracked_file_says_how_to_stop_tracking_it() {
    let mut app = app();
    press(&mut app, "i");
    assert!(ignored(&mut app).is_empty());
    assert_eq!(
        app.notice.as_ref().unwrap().text,
        "i ignores new files. ~/.config/gh/config.yml is tracked: + stops tracking it."
    );
    press(&mut app, " i");
    assert_eq!(
        app.notice.as_ref().unwrap().text,
        "i ignores new files, and none is chosen."
    );
}

/// The focused panel's hints, comparable with string literals (leaked: tests only).
pub(crate) fn hints(app: &App) -> Vec<(&'static str, &'static str)> {
    app.hints()
        .into_iter()
        .map(|(key, what)| (key, &*what.leak()))
        .collect()
}

fn ctrl(c: char) -> Msg {
    Msg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

fn press(app: &mut App, keys: &str) {
    for c in keys.chars() {
        app.update(key(KeyCode::Char(c)));
    }
}

fn app() -> App {
    let mut app = App::new(fixture::scenario(), Theme::Dark);
    app.update(Msg::Resize {
        width: 100,
        height: 30,
    });
    app
}

#[test]
fn number_keys_focus_panels() {
    let mut app = app();
    for (k, panel) in ['2', '3', '4', '1'].into_iter().zip([
        Panel::Apply,
        Panel::Conflicts,
        Panel::Tracked,
        Panel::Capture,
    ]) {
        press(&mut app, &k.to_string());
        assert_eq!((app.focus, app.diff), (panel, false), "{k}");
    }
}

#[test]
fn tab_cycles_through_the_panels_and_the_diff() {
    let mut app = app();
    let mut seen = Vec::new();
    for _ in 0..5 {
        app.update(key(KeyCode::Tab));
        seen.push((app.focus, app.diff));
    }
    assert_eq!(
        seen,
        [
            (Panel::Apply, false),
            (Panel::Conflicts, false),
            (Panel::Tracked, false),
            (Panel::Tracked, true),
            (Panel::Capture, false),
        ]
    );
    // Back from Capture: the pane, still showing Capture's file, then Tracked.
    app.update(key(KeyCode::BackTab));
    assert_eq!((app.focus, app.diff), (Panel::Capture, true));
    app.update(key(KeyCode::BackTab));
    assert_eq!((app.focus, app.diff), (Panel::Tracked, false));
}

#[test]
fn j_and_k_move_within_the_panel() {
    let mut app = app();
    press(&mut app, "2");
    press(&mut app, "j");
    assert_eq!(app.selected[1], 1);
    app.update(key(KeyCode::Down));
    app.update(key(KeyCode::Down));
    assert_eq!(app.selected[1], 2, "stops at the last row");
    press(&mut app, "k");
    app.update(key(KeyCode::Up));
    app.update(key(KeyCode::Up));
    assert_eq!(app.selected[1], 0, "stops at the first row");
    press(&mut app, "G");
    assert_eq!(app.selected[1], 2);
    press(&mut app, "g");
    assert_eq!(app.selected[1], 0);
}

#[test]
fn enter_and_0_focus_the_diff_and_esc_goes_back() {
    let mut app = app();
    app.update(key(KeyCode::Enter));
    assert_eq!((app.focus, app.diff), (Panel::Capture, true));
    app.update(key(KeyCode::Esc));
    assert_eq!((app.focus, app.diff), (Panel::Capture, false));
    press(&mut app, "0");
    assert!(app.diff);
    press(&mut app, "3");
    assert_eq!((app.focus, app.diff), (Panel::Conflicts, false));
}

#[test]
fn the_diff_scrolls_within_its_lines() {
    let mut app = app();
    // A pane 4 lines high for a diff of 6 lines: Apply's first file.
    app.update(Msg::Resize {
        width: 100,
        height: 10,
    });
    press(&mut app, "2J");
    assert_eq!(app.diff_scroll, 1);
    for _ in 0..5 {
        press(&mut app, "J");
    }
    assert_eq!(app.diff_scroll, 2, "stops with the last line at the bottom");
    press(&mut app, "KKK");
    assert_eq!(app.diff_scroll, 0);
    app.update(ctrl('d'));
    assert_eq!(app.diff_scroll, 2);
    app.update(ctrl('u'));
    assert_eq!(app.diff_scroll, 0);
    // In the diff, j and k scroll it.
    press(&mut app, "0j");
    assert_eq!(app.diff_scroll, 1);
    // Choosing another row starts its diff at the top.
    app.update(key(KeyCode::Esc));
    press(&mut app, "j");
    assert_eq!(app.diff_scroll, 0);
    // So does going to another panel.
    press(&mut app, "kJ1");
    assert_eq!(app.diff_scroll, 0);
}

#[test]
fn a_long_panel_scrolls_to_keep_the_selection_in_view_and_stays_put_going_back() {
    let mut app = app();
    // At 14 rows high, Capture shows some of its 6 lines, its folder open.
    app.update(Msg::Resize {
        width: 100,
        height: 14,
    });
    press(&mut app, "jj");
    app.update(key(KeyCode::Enter));
    let visible = app.visible_rows(Panel::Capture);
    assert!((2..6).contains(&visible), "{visible}");
    press(&mut app, "G");
    assert_eq!(app.offset[0], 6 - visible);
    press(&mut app, "k");
    assert_eq!(
        app.offset[0],
        6 - visible,
        "moving up inside the view keeps it"
    );
    press(&mut app, "g");
    assert_eq!(app.offset[0], 0);
}

fn click(column: u16, row: u16) -> Msg {
    Msg::Click { column, row }
}

#[test]
fn a_click_on_a_row_focuses_its_panel_and_selects_it() {
    let mut app = app();
    // At 100x30, Apply's rows are lines 8 to 10.
    app.update(click(5, 9));
    assert_eq!((app.focus, app.diff), (Panel::Apply, false));
    assert_eq!(app.selected[1], 1);
    // A click on a panel's border focuses it without moving its selection.
    app.update(click(5, 1));
    assert_eq!(app.focus, Panel::Capture);
    assert_eq!(app.selected[0], 0);
}

#[test]
fn a_click_on_the_pane_focuses_the_diff() {
    let mut app = app();
    app.update(click(60, 10));
    assert_eq!((app.focus, app.diff), (Panel::Capture, true));
}

#[test]
fn a_second_click_on_a_folder_shows_its_files() {
    let mut app = app();
    // Capture's rows start at line 2: its folder is the third.
    app.update(click(5, 4));
    assert_eq!((app.focus, app.selected[0]), (Panel::Capture, 2));
    assert_eq!(app.len(Panel::Capture), 4);
    app.update(click(5, 4));
    assert_eq!(app.len(Panel::Capture), 6);
}

#[test]
fn the_wheel_scrolls_what_is_under_the_pointer() {
    let mut app = app();
    app.update(Msg::Wheel {
        column: 5,
        row: 9,
        down: true,
    });
    assert_eq!(app.selected[1], 1, "Restore's selection moves");
    assert_eq!(app.focus, Panel::Capture, "focus stays");
    app.update(Msg::Resize {
        width: 100,
        height: 10,
    });
    press(&mut app, "2g");
    app.update(Msg::Wheel {
        column: 60,
        row: 5,
        down: true,
    });
    assert_eq!(app.diff_scroll, 2, "three lines, kept within the diff");
}

#[test]
fn hints_name_only_keys_that_work_here() {
    let mut app = app();
    assert_eq!(
        hints(&app),
        [
            ("space", "choose"),
            ("A", "choose all"),
            ("c", "capture"),
            ("enter", "view diff")
        ]
    );
    press(&mut app, " ");
    assert_eq!(hints(&app).last(), Some(&("esc", "clear")), "with marks");
    press(&mut app, "2");
    assert_eq!(
        hints(&app),
        [
            ("space", "choose"),
            ("A", "choose all"),
            ("a", "apply"),
            ("c", "keep mini's"),
            ("enter", "view diff")
        ]
    );
    // On new files, i ignores.
    press(&mut app, "1");
    app.update(key(KeyCode::Esc));
    press(&mut app, "jj");
    let folder = |enter| {
        [
            ("space", "choose"),
            ("A", "choose all"),
            ("c", "capture"),
            ("i", "ignore"),
            ("enter", enter),
        ]
    };
    assert_eq!(hints(&app), folder("show files"));
    app.update(key(KeyCode::Enter));
    assert_eq!(hints(&app), folder("hide files"));
    press(&mut app, "0");
    assert_eq!(
        hints(&app),
        [
            ("j/k", "scroll"),
            ("ctrl-d/u", "page"),
            ("esc", "back to the list")
        ]
    );
    let mut quiet = App::new(fixture::quiet(), Theme::Dark);
    assert_eq!(hints(&quiet), [("enter", "view")], "Tracked has the keys");
    quiet.update(key(KeyCode::Char('1')));
    assert!(hints(&quiet).is_empty());
    assert_eq!(
        app.global_hints(),
        [
            ("1-4", "panels"),
            ("tab", "next"),
            ("?", "keys, setup"),
            ("q", "quit"),
            ("P", "push"),
            ("u", "undo"),
            ("+", "track more"),
            ("p", "pull")
        ]
    );
    // Push is named only with something to push.
    app.data.upstream = Some(Upstream {
        ahead: 0,
        behind: 1,
    });
    assert!(!app.global_hints().contains(&("P", "push")));
}

#[test]
fn question_mark_opens_the_keys_and_esc_or_question_mark_closes_them() {
    let mut app = app();
    press(&mut app, "?");
    assert!(matches!(app.dialog, Some(Dialog::Keys { .. })));
    app.update(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
    press(&mut app, "??");
    assert!(app.dialog.is_none());
}

#[test]
fn keys_under_a_dialog_stay_in_it() {
    let mut app = app();
    press(&mut app, "?2j");
    assert_eq!(app.focus, Panel::Capture, "2 didn't reach the panels");
    assert_eq!(app.selected[0], 0);
    press(&mut app, "q");
    assert!(
        matches!(app.dialog, Some(Dialog::Quit(_))),
        "q asks to quit from anywhere"
    );
}

#[test]
fn the_keys_scroll_within_their_lines() {
    let mut app = app();
    app.update(Msg::Resize {
        width: 100,
        height: 14,
    });
    press(&mut app, "?");
    press(&mut app, "j");
    assert_eq!(app.dialog, Some(Dialog::Keys { scroll: 1 }));
    for _ in 0..200 {
        press(&mut app, "j");
    }
    let Some(Dialog::Keys { scroll }) = app.dialog else {
        panic!()
    };
    assert!(scroll > 1 && scroll < 100, "{scroll}");
    press(&mut app, "g");
    assert_eq!(app.dialog, Some(Dialog::Keys { scroll: 0 }));
}

#[test]
fn a_click_outside_a_dialog_closes_it_and_inside_does_nothing() {
    let mut app = app();
    press(&mut app, "?");
    app.update(click(50, 15));
    assert!(app.dialog.is_some());
    app.update(click(0, 0));
    assert!(app.dialog.is_none());
    assert_eq!(app.focus, Panel::Capture, "the click only closed it");
}

#[test]
fn the_keys_hints() {
    let mut app = app();
    press(&mut app, "?");
    assert_eq!(hints(&app), [("j/k", "scroll"), ("esc", "close")]);
    assert!(app.global_hints().is_empty());
}

#[test]
fn below_80_columns_a_click_under_the_lists_focuses_the_diff() {
    let mut app = app();
    app.update(Msg::Resize {
        width: 64,
        height: 24,
    });
    // 20 rows between header and notice: the lists take 11, the diff the 9 below.
    app.update(click(30, 15));
    assert!(app.diff);
    app.update(click(30, 3));
    assert_eq!((app.focus, app.diff), (Panel::Capture, false));
}

fn confirm(label: &str, danger: bool) -> Option<crate::dialog::Confirm> {
    Some(crate::dialog::Confirm {
        label: label.into(),
        danger,
        then: crate::dialog::Then::Ask(Request::Apply),
    })
}

fn with_plan(confirm: Option<crate::dialog::Confirm>) -> App {
    let mut app = app();
    app.dialog = Some(Dialog::Plan(fixture::plan(confirm)));
    app.update(Msg::Resize {
        width: 100,
        height: 30,
    });
    app
}

fn plan_scroll(app: &App) -> usize {
    match &app.dialog {
        Some(Dialog::Plan(plan)) => plan.scroll,
        other => panic!("no plan open: {other:?}"),
    }
}

#[test]
fn a_plan_scrolls_within_its_wrapped_lines() {
    let mut app = with_plan(confirm("apply 1 file", false));
    press(&mut app, "jj");
    assert_eq!(plan_scroll(&app), 2);
    press(&mut app, "k");
    assert_eq!(plan_scroll(&app), 1);
    app.update(ctrl('d'));
    assert_eq!(plan_scroll(&app), 11);
    app.update(ctrl('u'));
    assert_eq!(plan_scroll(&app), 1);
    press(&mut app, "G");
    let place = crate::dialog::place(&app, app.area).unwrap();
    let lines = crate::dialog::lines(&app, place.body.width).len();
    assert_eq!(plan_scroll(&app), lines - place.body.height as usize);
    press(&mut app, "j");
    assert_eq!(
        plan_scroll(&app),
        lines - place.body.height as usize,
        "stops at the last line"
    );
    press(&mut app, "g");
    assert_eq!(plan_scroll(&app), 0);
}

#[test]
fn enter_confirms_a_plan_and_esc_cancels_it() {
    let mut app = with_plan(confirm("apply 1 file", false));
    app.update(key(KeyCode::Enter));
    assert!(app.dialog.is_none());
    assert_eq!(app.take_requests(), [Request::Apply]);

    let mut app = with_plan(confirm("apply 1 file", false));
    app.update(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
    assert!(app.take_requests().is_empty());
}

#[test]
fn a_plan_with_nothing_to_confirm_only_closes() {
    let mut app = with_plan(None);
    app.update(key(KeyCode::Enter));
    assert!(app.dialog.is_some());
    assert!(app.take_requests().is_empty());
    app.update(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
}

#[test]
fn keys_under_a_plan_stay_in_it() {
    let mut app = with_plan(confirm("apply 1 file", false));
    press(&mut app, "2?+");
    assert!(matches!(app.dialog, Some(Dialog::Plan(_))));
    assert_eq!(app.focus, Panel::Capture);
    assert!(app.tree.is_none());
}

#[test]
fn a_click_outside_a_plan_cancels_it() {
    let mut app = with_plan(confirm("apply 1 file", false));
    app.update(click(50, 15));
    assert!(app.dialog.is_some(), "a click inside does nothing");
    app.update(click(0, 0));
    assert!(app.dialog.is_none());
    assert!(app.take_requests().is_empty(), "cancelled, not confirmed");
}

#[test]
fn the_wheel_scrolls_a_plan() {
    let mut app = with_plan(confirm("apply 1 file", false));
    app.update(Msg::Wheel {
        column: 50,
        row: 15,
        down: true,
    });
    assert_eq!(plan_scroll(&app), 2);
    app.update(Msg::Wheel {
        column: 50,
        row: 15,
        down: false,
    });
    assert_eq!(plan_scroll(&app), 0);
}

#[test]
fn a_plans_hints_name_what_enter_does() {
    let app = with_plan(confirm("delete ~/.npmrc", true));
    assert_eq!(
        hints(&app),
        [
            ("enter", "delete ~/.npmrc"),
            ("esc", "cancel"),
            ("j/k", "scroll")
        ]
    );
    assert!(app.global_hints().is_empty());
    let app = with_plan(None);
    assert_eq!(hints(&app), [("esc", "close"), ("j/k", "scroll")]);
}

#[test]
fn a_where_it_no_longer_chooses_all_says_where_choose_all_went() {
    let mut app = app();
    press(&mut app, "a");
    assert!(app.marked[0].is_empty());
    assert_eq!(
        app.notice.as_ref().map(|n| n.text.as_str()),
        Some("A (shift-a) chooses all; a applies, in the Apply panel.")
    );
}

// Live refresh

#[test]
fn a_change_on_disk_asks_to_read_everything_again() {
    let mut app = app();
    app.update(Msg::Changed);
    assert_eq!(app.take_requests(), [Request::Reload]);
}

#[test]
fn a_change_waits_while_a_dialog_is_open_and_reads_again_once_it_closes() {
    let mut app = app();
    press(&mut app, "?");
    app.update(Msg::Changed);
    assert!(app.take_requests().is_empty(), "never under a dialog");

    app.update(key(KeyCode::Esc));
    assert_eq!(app.take_requests(), [Request::Reload]);
    // Once.
    app.update(key(KeyCode::Char('j')));
    assert!(app.take_requests().is_empty());
}

#[test]
fn a_refresh_keeps_the_selected_row_by_path() {
    let mut app = app();
    press(&mut app, "G");
    assert_eq!(app.selected[Panel::Capture.index()], 3, "~/.gitconfig");

    // A file changed here sorts before it.
    let mut data = fixture::scenario();
    let mut first = data.overview.capture[0].clone();
    first.file.path = fixture::path("~/.aliases");
    data.overview.capture.insert(0, first);
    app.update(Msg::Reloaded(Box::new(data), Reason::Refresh));

    assert_eq!(app.selected[Panel::Capture.index()], 4);
}

#[test]
fn a_refresh_leaves_the_cursor_on_a_deletion_the_person_chose() {
    let mut app = app();
    // ~/.npmrc, deleted on laptop: a write moves off it, a refresh doesn't.
    press(&mut app, "2jj");
    app.update(Msg::Reloaded(
        Box::new(fixture::scenario()),
        Reason::Refresh,
    ));
    assert_eq!(
        app.rows(Panel::Apply)[app.selected[Panel::Apply.index()]]
            .file
            .path,
        fixture::path("~/.npmrc")
    );
}

#[test]
fn a_refresh_keeps_a_folder_of_new_files_selected_and_open() {
    let mut app = app();
    press(&mut app, "jj");
    app.update(key(KeyCode::Enter));
    let mut data = fixture::scenario();
    data.overview.capture.remove(0);
    app.update(Msg::Reloaded(Box::new(data), Reason::Refresh));
    assert_eq!(app.selected[Panel::Capture.index()], 1);
    assert_eq!(app.len(Panel::Capture), 5, "still open");
}

#[test]
fn shift_r_reads_everything_again_and_checks_the_remote() {
    let mut app = app();
    press(&mut app, "R");
    assert_eq!(app.take_requests(), [Request::Reload, Request::Fetch]);
}

/// The scenario with ~/.aliases changed here too, and, with `two`, ~/.bashrc.
fn with_changes(two: bool) -> Data {
    let mut data = fixture::scenario();
    for (i, path) in ["~/.aliases", "~/.bashrc"].into_iter().enumerate() {
        if i == 0 || two {
            let mut row = data.overview.capture[0].clone();
            row.file.path = fixture::path(path);
            data.overview.capture.insert(i, row);
        }
    }
    data
}

fn notice_text(app: &App) -> Option<(NoticeKind, String)> {
    app.notice.as_ref().map(|n| (n.kind, n.text.clone()))
}

#[test]
fn a_live_refresh_says_what_changed_in_the_panels() {
    let mut app = app();
    app.update(Msg::Reloaded(
        Box::new(with_changes(false)),
        Reason::Refresh,
    ));
    assert_eq!(
        notice_text(&app),
        Some((
            NoticeKind::Info,
            "~/.aliases changed (live refresh).".into()
        ))
    );
    app.update(Msg::Reloaded(Box::new(with_changes(true)), Reason::Refresh));
    assert_eq!(
        notice_text(&app),
        Some((NoticeKind::Info, "~/.bashrc changed (live refresh).".into()))
    );
    app.update(Msg::Reloaded(
        Box::new(fixture::scenario()),
        Reason::Refresh,
    ));
    assert_eq!(
        notice_text(&app),
        Some((NoticeKind::Info, "2 files changed (live refresh).".into()))
    );
}

#[test]
fn a_live_refresh_with_nothing_new_in_the_panels_keeps_the_last_notice() {
    let mut app = app();
    let done = Notice {
        kind: NoticeKind::Done,
        text: "Captured 1 file.".into(),
        warning: Some("1 left out (secret)".into()),
    };
    app.update(Msg::Notice(done.clone()));
    app.update(Msg::Reloaded(
        Box::new(fixture::scenario()),
        Reason::Refresh,
    ));
    assert_eq!(app.notice, Some(done));
}

#[test]
fn shift_r_always_answers() {
    let mut app = app();
    press(&mut app, "R");
    app.update(Msg::Reloaded(
        Box::new(fixture::scenario()),
        Reason::Refresh,
    ));
    assert_eq!(
        notice_text(&app),
        Some((NoticeKind::Info, "Refreshed: nothing changed.".into()))
    );
    press(&mut app, "R");
    app.update(Msg::Reloaded(
        Box::new(with_changes(false)),
        Reason::Refresh,
    ));
    assert_eq!(
        notice_text(&app),
        Some((NoticeKind::Info, "Refreshed: ~/.aliases changed.".into()))
    );
}

#[test]
fn a_fetch_reads_again_without_a_notice_of_its_own() {
    let mut app = app();
    app.update(Msg::Reloaded(Box::new(with_changes(false)), Reason::Fetch));
    assert_eq!(app.notice, None);
}

#[test]
fn a_live_refresh_names_a_file_whose_contents_changed_in_the_same_state() {
    let mut app = app();
    let mut data = fixture::scenario();
    let path = fixture::path("~/.gitconfig");
    data.diffs.insert(path, Err("another diff".into()));
    app.update(Msg::Reloaded(Box::new(data), Reason::Refresh));
    assert_eq!(
        notice_text(&app),
        Some((
            NoticeKind::Info,
            "~/.gitconfig changed (live refresh).".into()
        ))
    );
}

// Errors

fn error(text: &str) -> Msg {
    Msg::Notice(Notice {
        kind: NoticeKind::Error,
        text: text.into(),
        warning: None,
    })
}

#[test]
fn an_error_that_fits_the_notice_line_stays_there() {
    let mut app = app();
    app.update(error("Another dotlens is working on this repo."));
    assert_eq!(app.dialog, None);
    assert_eq!(
        notice_text(&app),
        Some((
            NoticeKind::Error,
            "Another dotlens is working on this repo.".into()
        ))
    );
}

#[test]
fn an_error_too_long_for_the_notice_line_opens_in_a_box() {
    let mut app = app();
    let long = "`git push -q origin abc:refs/heads/main` failed: fatal: could not read from remote repository. Please make sure you have the correct access rights.";
    app.update(error(long));

    let Some(Dialog::Plan(plan)) = &app.dialog else {
        panic!("no box: {:?}", app.dialog);
    };
    assert_eq!(plan.title, "Error");
    assert_eq!(plan.confirm, None);
    assert_eq!(app.notice, None);
    app.update(key(KeyCode::Esc));
    assert_eq!(app.dialog, None);
}

#[test]
fn an_error_with_a_list_opens_in_a_box_line_by_line() {
    let mut app = app();
    app.update(error(
        "`~/dotfiles/dotlens.toml` has problems:\n  - profile `work` isn't in dotlens.toml",
    ));
    assert!(matches!(&app.dialog, Some(Dialog::Plan(plan)) if plan.title == "Error"));
    let text: Vec<String> = dialog::lines(&app, 80)
        .iter()
        .map(|line| line.to_string().trim_end().to_string())
        .collect();
    assert_eq!(
        text,
        [
            "`~/dotfiles/dotlens.toml` has problems:",
            "  - profile `work` isn't in dotlens.toml"
        ]
    );
}

#[test]
fn with_something_to_pull_p_is_named_beside_push() {
    let mut app = app();
    app.data.upstream = Some(Upstream {
        ahead: 1,
        behind: 1,
    });
    let hints = app.global_hints();
    let at = |key: &str| hints.iter().position(|(k, _)| *k == key).unwrap();
    assert_eq!(at("p"), at("P") + 1);
    assert!(at("p") < at("u"), "{hints:?}");
}

#[test]
fn the_quit_question_says_q_quits_too() {
    let mut app = app();
    press(&mut app, "q");
    let text: String = dialog::lines(&app, 70)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("esc or q again quits; enter goes back."),
        "{text}"
    );
}

// Fetching

#[test]
fn while_the_remote_is_checked_the_header_says_so() {
    let mut app = app();
    app.update(Msg::Fetching);
    let header = crate::ui::tests::screen(&app, 100, 30)
        .backend()
        .buffer()
        .content[..100]
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(
        header.contains("↑1 commit to push · checking… ·"),
        "{header}"
    );

    app.update(Msg::Fetched(Ok(Box::new(fixture::scenario()))));
    assert!(!app.fetching);
    assert_eq!(app.notice, None, "quiet");
}

#[test]
fn a_fetch_that_fails_says_so_quietly() {
    let mut app = app();
    app.update(Msg::Fetching);
    app.update(Msg::Fetched(Err("can't reach origin".into())));
    assert!(!app.fetching);
    assert_eq!(
        notice_text(&app),
        Some((
            NoticeKind::Info,
            "Couldn't reach the remote: the counts are from the last check.".into()
        ))
    );
}

#[test]
fn the_quit_footer_names_q_too() {
    let mut app = app();
    press(&mut app, "q");
    assert_eq!(app.hints()[0], ("esc/q", "quit".to_string()));
}

#[test]
fn the_keys_box_says_what_p_does_when_both_sides_moved_on() {
    let mut app = app();
    press(&mut app, "?");
    let text: String = dialog::lines(&app, 70)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        text.contains("offers to put this machine's commits after"),
        "{text}"
    );
}

// Tracked

#[test]
fn tracked_lists_everything_by_folder_then_what_isnt_tracked_here() {
    let mut app = app();
    let lines = |app: &App| -> Vec<String> {
        app.lines(Panel::Tracked)
            .iter()
            .map(|line| match line {
                PanelRow::File { row, inside } => {
                    let indent = if inside.is_some() { "  " } else { "" };
                    format!("{indent}{}", row.file.path)
                }
                PanelRow::Folder { path, rows, .. } => format!("{path}/ {}", rows.len()),
                PanelRow::Recipe { path, name } => format!("{path}/ {name}"),
                PanelRow::CantCompare(cant) => cant.path.clone(),
                PanelRow::Elsewhere(other) => {
                    format!("{} in {}", other.files.len(), other.profile)
                }
            })
            .collect()
    };
    assert_eq!(
        lines(&app),
        [
            "~/.bashrc",
            "~/.claude/ 2",
            "~/.config/gh/config.yml",
            // One file of its folder: no folder needed.
            "~/.config/herdr/config.toml",
            "~/.config/starship.toml",
            "~/.gitconfig",
            "~/.npmrc",
            "~/.zshrc",
            "~/.pi/agent/ pi",
            "2 in work",
        ],
        "new files that came with a folder aren't tracked yet"
    );
    press(&mut app, "4j");
    app.update(key(KeyCode::Enter));
    assert_eq!(
        lines(&app)[1..4],
        [
            "~/.claude/ 2",
            "  ~/.claude/CLAUDE.md",
            "  ~/.claude/settings.json"
        ]
    );
}

#[test]
fn a_tracked_file_is_read_once_when_selected_and_again_after_a_refresh() {
    let mut app = app();
    let asked = |app: &mut App| -> Vec<String> {
        app.take_requests()
            .into_iter()
            .filter_map(|request| match request {
                Request::Read { path, .. } => Some(path.to_string()),
                _ => None,
            })
            .collect()
    };
    assert!(
        asked(&mut app).is_empty(),
        "not while another panel has the keys"
    );
    press(&mut app, "4");
    assert_eq!(asked(&mut app), ["~/.bashrc"]);
    press(&mut app, "jk");
    assert!(
        asked(&mut app).is_empty(),
        "a folder isn't read, nor a file twice"
    );
    let data = Box::new(fixture::scenario());
    app.update(Msg::Reloaded(data, Reason::Refresh));
    assert_eq!(asked(&mut app), ["~/.bashrc"]);
}

#[test]
fn enter_on_a_folder_with_a_recipe_opens_the_tree_on_it() {
    let mut app = app();
    press(&mut app, "4Gk");
    assert_eq!(hints(&app), [("enter", "see what it takes")]);
    app.take_requests();
    app.update(key(KeyCode::Enter));
    let tree = app.tree.as_ref().unwrap();
    assert_eq!(tree.zoom, Some(fixture::path("~/.pi")));
    assert_eq!(tree.reselect, Some(fixture::path("~/.pi/agent")));
    assert!(
        app.take_requests()
            .contains(&Request::List(Some(fixture::path("~/.pi"))))
    );
}

/// Each panel's height on a screen this tall.
fn heights(app: &App, height: u16) -> [u16; Panel::COUNT] {
    let area = ratatui::layout::Rect::new(0, 0, 100, height);
    let areas = crate::layout::areas(app, area).unwrap();
    areas.panels.map(|rect| rect.height)
}

#[test]
fn room_to_spare_goes_to_the_panels_with_something_to_do() {
    // Nothing waiting: two rows each at least, and Tracked no taller than what it lists (three
    // files, the separator, a recipe and a profile).
    let quiet = App::new(fixture::quiet(), Theme::Dark);
    assert_eq!(quiet.focus, Panel::Tracked);
    assert_eq!(heights(&quiet, 24), [4, 4, 4, 8]);
    assert_eq!(heights(&quiet, 50), [13, 13, 12, 8]);
    // Capture 4 lines, Apply 3, Conflicts 1, Tracked 8 files and what's under them.
    let app = app();
    assert_eq!(heights(&app, 30), [6, 5, 4, 11]);
    assert_eq!(heights(&app, 40), [9, 8, 6, 13]);
    // Where the keys are changes nothing while everything fits.
    let mut tracked = App::new(fixture::scenario(), Theme::Dark);
    tracked.focus = Panel::Tracked;
    assert_eq!(heights(&tracked, 40), heights(&app, 40));
}

/// The scenario with `n` files tracked, each by itself.
fn with_tracked(n: usize) -> App {
    let mut app = app();
    let row = app.data.tracked[0].clone();
    app.data.tracked = (0..n)
        .map(|k| {
            let mut row = row.clone();
            row.file.path = fixture::path(&format!("~/.file{k:03}"));
            row
        })
        .collect();
    app
}

#[test]
fn a_long_tracked_list_takes_half_the_screen_and_more_only_with_the_keys_in_it() {
    let mut app = with_tracked(200);
    assert_eq!(heights(&app, 54), [10, 8, 7, 25]);
    app.focus = Panel::Tracked;
    // The others keep every line they have.
    assert_eq!(heights(&app, 54), [6, 5, 4, 35]);
}

#[test]
fn short_of_room_the_panel_with_the_keys_shows_the_most() {
    let mut app = app();
    assert_eq!(heights(&app, 24), [6, 5, 4, 5]);
    press(&mut app, "4");
    let tight = heights(&app, 24);
    assert!(tight[3] >= 9, "{tight:?}");
    // However little room there is, the panels fit in it.
    for height in 5..60 {
        for panel in Panel::ALL {
            app.focus = panel;
            let sum: u16 = heights(&app, height).iter().sum();
            assert!(sum <= height - 4, "{panel:?} at {height}: {sum}");
            if height >= 24 {
                assert_eq!(sum, height - 4, "{panel:?} at {height}: all used");
            }
        }
    }
}

#[test]
fn what_isnt_tracked_stays_at_the_bottom_of_tracked_while_the_files_scroll() {
    use crate::layout::{Rule, Slot};
    let mut app = with_tracked(200);
    press(&mut app, "4");
    let slots = |app: &App| {
        let height = heights(app, 30)[Panel::Tracked.index()] - 2;
        crate::layout::slots(app, Panel::Tracked, height)
    };
    let shown = slots(&app);
    let room = shown.len() - 3;
    assert_eq!(shown[0], Slot::Line(0));
    assert_eq!(
        shown[room..],
        [
            Slot::Rule(Rule::NotTracked),
            Slot::Line(200),
            Slot::Line(201)
        ],
        "under a separator"
    );
    // To the last file: the files scroll, the rest stays.
    press(&mut app, "G");
    assert_eq!(app.selected[3], 201, "the last line is under the separator");
    press(&mut app, "kk");
    assert_eq!(app.selected[3], 199);
    let shown = slots(&app);
    assert_eq!(shown[room - 1], Slot::Line(199));
    assert_eq!(
        shown[room..],
        [
            Slot::Rule(Rule::NotTracked),
            Slot::Line(200),
            Slot::Line(201)
        ]
    );
    // Down into it: the files stay where they were.
    press(&mut app, "j");
    assert_eq!(slots(&app)[..room], shown[..room]);
}

#[test]
fn a_click_under_the_separator_selects_what_is_there_and_on_it_nothing() {
    let mut app = app();
    app.update(Msg::Resize {
        width: 100,
        height: 40,
    });
    let areas = crate::layout::areas(&app, app.area).unwrap();
    let bottom = areas.panels[3].bottom() - 1;
    app.update(click(5, bottom - 2));
    assert_eq!(
        (app.focus, app.selected[3]),
        (Panel::Tracked, 8),
        "the recipe"
    );
    app.update(click(5, bottom - 3));
    assert_eq!(app.selected[3], 8, "the separator isn't a line");
}

#[test]
fn nothing_can_be_chosen_in_tracked() {
    let mut app = app();
    press(&mut app, "4 Acai");
    assert!(app.marked.iter().all(BTreeSet::is_empty));
    assert!(app.dialog.is_none());
    assert!(
        !app.take_requests()
            .iter()
            .any(|request| matches!(request, Request::Plan(_)))
    );
}

#[test]
fn work_that_comes_with_a_pull_takes_the_keys_from_tracked_and_a_live_refresh_doesnt() {
    for (reason, focus) in [
        (Reason::Write, Panel::Capture),
        (Reason::Refresh, Panel::Tracked),
        (Reason::Fetch, Panel::Tracked),
    ] {
        let mut app = App::new(fixture::quiet(), Theme::Dark);
        assert_eq!(app.focus, Panel::Tracked);
        app.update(Msg::Reloaded(Box::new(fixture::scenario()), reason));
        assert_eq!(app.focus, focus, "{reason:?}");
    }
}

fn cant_compare(n: usize) -> Vec<dotlens_core::view::CantCompare> {
    (0..n)
        .map(|k| dotlens_core::view::CantCompare {
            path: format!("~/.closed{k:02}"),
            folder: false,
            why: dotlens_core::view::WhyNot::NameNotUtf8,
        })
        .collect()
}

#[test]
fn what_cant_be_compared_stays_at_the_top_of_tracked_while_the_files_scroll() {
    use crate::layout::{Rule, Slot};
    let mut app = with_tracked(200);
    app.data.overview.cant_compare = cant_compare(2);
    press(&mut app, "4");
    let slots = |app: &App| {
        let height = heights(app, 30)[Panel::Tracked.index()] - 2;
        crate::layout::slots(app, Panel::Tracked, height)
    };
    let top = [
        Slot::Rule(Rule::CantCompare),
        Slot::Line(0),
        Slot::Line(1),
        Slot::Rule(Rule::Files),
    ];
    let shown = slots(&app);
    assert_eq!(shown[..4], top);
    assert_eq!(shown[4], Slot::Line(2), "the first file");
    let bottom = shown.len() - 3;
    assert_eq!(shown[bottom], Slot::Rule(Rule::NotTracked));

    // To the last file: the files scroll, the rest stays.
    press(&mut app, "Gkk");
    assert_eq!(app.selected[3], 201);
    let shown = slots(&app);
    assert_eq!(shown[..4], top);
    assert_eq!(shown[bottom - 1], Slot::Line(201));

    // Up into it: the files stay where they were, and down again shows the first.
    press(&mut app, "g");
    assert_eq!(app.selected[3], 0);
    assert_eq!(slots(&app), shown);
    press(&mut app, "jj");
    assert_eq!(slots(&app)[..5], [&top[..], &[Slot::Line(2)]].concat());
}

#[test]
fn with_no_room_for_both_they_scroll_as_one_list() {
    use crate::layout::Slot;
    let mut app = with_tracked(5);
    app.data.overview.cant_compare = cant_compare(40);
    app.update(Msg::Resize {
        width: 100,
        height: 24,
    });
    press(&mut app, "4");
    let shown = |app: &App| {
        let panel = crate::layout::areas(app, app.area).unwrap().panels[3];
        crate::layout::slots(app, Panel::Tracked, panel.height - 2)
    };
    let room = shown(&app).len();
    assert_eq!(shown(&app), (0..room).map(Slot::Line).collect::<Vec<_>>());
    press(&mut app, "G");
    let lines = app.len(Panel::Tracked);
    let last: Vec<Slot> = (lines - room..lines).map(Slot::Line).collect();
    assert_eq!(shown(&app), last);
}

#[test]
fn a_click_on_what_cant_be_compared_selects_it() {
    let mut app = app();
    app.data.overview.cant_compare = cant_compare(2);
    app.update(Msg::Resize {
        width: 100,
        height: 40,
    });
    let top = crate::layout::areas(&app, app.area).unwrap().panels[3].y + 1;
    app.update(click(5, top + 2));
    assert_eq!((app.focus, app.selected[3]), (Panel::Tracked, 1));
    app.update(click(5, top + 4));
    assert_eq!(app.selected[3], 2, "the first file, under the line");
}
