use dotlens_core::{SearchEnd, Theme};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::tests::hints;
use crate::app::{App, Msg, Request};
use crate::fixture::{self, path};
use crate::tree::Unlisted;

fn key(code: KeyCode) -> Msg {
    Msg::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn press(app: &mut App, keys: &str) {
    for c in keys.chars() {
        app.update(key(KeyCode::Char(c)));
    }
}

/// The tree open on the scenario's home, every request answered from the fixture.
pub(crate) fn opened() -> App {
    let mut app = App::new(fixture::scenario(), Theme::Dark);
    app.update(Msg::Resize {
        width: 100,
        height: 30,
    });
    press(&mut app, "+");
    answer(&mut app);
    app
}

/// Answers every listing and search asked for, from the fixture.
pub(crate) fn answer(app: &mut App) {
    loop {
        let requests = app.take_requests();
        if requests.is_empty() {
            return;
        }
        for request in requests {
            match request {
                Request::List(dir) => {
                    let listing = fixture::listing(
                        dir.as_ref()
                            .map(|d| d.relative())
                            .map(|r| format!("~/{r}"))
                            .as_deref(),
                    )
                    .unwrap_or_else(|| panic!("no listing for {dir:?}"));
                    app.update(Msg::Listed {
                        dir,
                        listing: Ok(listing),
                    });
                }
                Request::Search {
                    generation,
                    from,
                    query,
                    show_hidden,
                } => {
                    for found in fixture::search(from.as_ref(), &query, show_hidden) {
                        app.update(Msg::Found { generation, found });
                    }
                    app.update(Msg::Searched {
                        generation,
                        end: Ok(SearchEnd {
                            walked: 20,
                            capped: false,
                        }),
                    });
                }
                Request::StopSearch => {}
                Request::Preview(at) => {
                    let preview = Ok(fixture::preview(&at));
                    app.update(Msg::Previewed { path: at, preview });
                }
                Request::Look(at) => {
                    let inside = Ok(fixture::inside(&at));
                    app.update(Msg::Looked { path: at, inside });
                }
                Request::Weigh { choices, nodes } => {
                    let outcomes = nodes
                        .into_iter()
                        .map(|node| (node.path.clone(), fixture::outcome(&choices, &node)))
                        .collect();
                    app.update(Msg::Weighed {
                        choices,
                        outcomes: Ok(outcomes),
                    });
                }
                other => panic!("only listings and searches are asked for here: {other:?}"),
            }
        }
    }
}

/// Typed text: every character a key, as typed into the filter.
fn typed(app: &mut App, text: &str) {
    press(app, text);
    answer(app);
}

fn names(app: &App) -> Vec<String> {
    let tree = app.tree.as_ref().unwrap();
    tree.rows()
        .iter()
        .map(|row| row.node.path.to_string())
        .collect()
}

fn selected(app: &App) -> String {
    let tree = app.tree.as_ref().unwrap();
    tree.selected_row().unwrap().node.path.to_string()
}

fn zoom(app: &App) -> Option<String> {
    app.tree
        .as_ref()
        .unwrap()
        .zoom
        .as_ref()
        .map(|z| z.to_string())
}

/// The filter's query and whether keys still type into it.
fn filter(app: &App) -> Option<(String, bool)> {
    let filter = app.tree.as_ref().unwrap().filter.as_ref()?;
    Some((filter.query.clone(), filter.typing))
}

/// Selects `at`, as a move does: a file's preview is asked for.
fn go_to(app: &mut App, at: &str) {
    app.tree.as_mut().unwrap().select_path(&path(at));
    assert_eq!(selected(app), at);
    app.update(Msg::Nothing);
}

#[test]
fn plus_opens_the_tree_on_home_with_hidden_entries_left_out() {
    let mut app = App::new(fixture::scenario(), Theme::Dark);
    app.notice = Some(crate::app::Notice {
        kind: crate::app::NoticeKind::Info,
        text: "old".into(),
        warning: None,
    });
    press(&mut app, "+");
    assert_eq!(app.take_requests(), [Request::List(None)]);
    assert!(app.notice.is_none(), "opening the tree clears notices");
    app.update(Msg::Listed {
        dir: None,
        listing: Ok(fixture::home()),
    });
    assert_eq!(
        names(&app),
        [
            "~/.claude",
            "~/.config",
            "~/.gitconfig",
            "~/.npmrc",
            "~/.zshrc"
        ]
    );
}

#[test]
fn enter_zooms_into_a_folder_and_esc_goes_back_onto_it() {
    let mut app = opened();
    app.update(key(KeyCode::Enter));
    assert_eq!(
        app.take_requests(),
        [Request::List(Some(path("~/.claude")))]
    );
    assert_eq!(zoom(&app).as_deref(), Some("~/.claude"));
    app.update(Msg::Listed {
        dir: Some(path("~/.claude")),
        listing: Ok(fixture::claude()),
    });
    assert_eq!(
        names(&app),
        [
            "~/.claude/CLAUDE.md",
            "~/.claude/commands",
            "~/.claude/settings.json",
            "~/.claude/skills",
            "~/.claude/statusline.sh",
        ],
        "only what's in it"
    );
    assert_eq!(selected(&app), "~/.claude/CLAUDE.md");
    app.update(key(KeyCode::Esc));
    assert_eq!(zoom(&app), None);
    assert_eq!(selected(&app), "~/.claude");
    // Going in again needs no new listing.
    app.update(key(KeyCode::Enter));
    assert!(
        !app.take_requests()
            .iter()
            .any(|r| matches!(r, Request::List(_)))
    );
    assert_eq!(names(&app).len(), 5);
}

/// The arrows, and the letters and backspace that stand for them.
const LEFT: [KeyCode; 3] = [KeyCode::Left, KeyCode::Char('h'), KeyCode::Backspace];
const RIGHT: [KeyCode; 2] = [KeyCode::Right, KeyCode::Char('l')];

#[test]
fn the_arrows_move_between_folders() {
    for (right, left) in RIGHT.into_iter().cycle().zip(LEFT) {
        let mut app = opened();
        go_to(&mut app, "~/.config");
        app.update(key(right));
        answer(&mut app);
        assert_eq!(zoom(&app).as_deref(), Some("~/.config"));
        go_to(&mut app, "~/.config/herdr");
        app.update(key(right));
        answer(&mut app);
        assert_eq!(zoom(&app).as_deref(), Some("~/.config/herdr"));
        app.update(key(left));
        assert_eq!(selected(&app), "~/.config/herdr");
        app.update(key(left));
        assert_eq!(selected(&app), "~/.config");
    }
}

#[test]
fn left_stops_at_home_and_keeps_the_tree_open() {
    for left in LEFT {
        let mut app = opened();
        go_to(&mut app, "~/.config");
        app.update(key(left));
        assert!(app.tree.is_some());
        assert_eq!(zoom(&app), None);
        assert_eq!(selected(&app), "~/.config");
    }
}

#[test]
fn right_stops_at_a_file_which_only_enter_opens() {
    for right in RIGHT {
        let mut app = opened();
        go_to(&mut app, "~/.npmrc");
        answer(&mut app);
        app.update(key(right));
        assert_eq!(viewer(&app), None);
        assert_eq!(selected(&app), "~/.npmrc");
    }
}

#[test]
fn only_esc_leaves_the_viewer() {
    let mut app = opened();
    go_to(&mut app, "~/.npmrc");
    answer(&mut app);
    app.update(key(KeyCode::Enter));
    for stay in LEFT.into_iter().chain(RIGHT).chain([KeyCode::Enter]) {
        app.update(key(stay));
        assert!(viewer(&app).is_some(), "{stay:?}");
    }
    app.update(key(KeyCode::Esc));
    assert_eq!(viewer(&app), None);
}

#[test]
fn left_never_ends_a_search_and_goes_back_to_it_from_a_result() {
    for left in LEFT {
        let mut app = opened();
        typed(&mut app, "/skills");
        app.update(key(KeyCode::Enter));
        app.update(key(left));
        assert_eq!(filter(&app), Some(("skills".into(), false)));
        // Into a result and out again: the results are still there, so one more does nothing.
        app.update(key(KeyCode::Right));
        answer(&mut app);
        assert_eq!(zoom(&app).as_deref(), Some("~/.claude/skills"));
        for _ in 0..3 {
            app.update(key(left));
            answer(&mut app);
        }
        assert_eq!(filter(&app), Some(("skills".into(), false)));
        assert_eq!(selected(&app), "~/.claude/skills");
    }
}

/// The search as typed, with `|` where the cursor is.
fn text_box(app: &App) -> String {
    let filter = app.tree.as_ref().unwrap().filter.as_ref().unwrap();
    let mut text: Vec<char> = filter.query.chars().collect();
    text.insert(filter.cursor, '|');
    text.into_iter().collect()
}

fn with(code: KeyCode, modifiers: KeyModifiers) -> Msg {
    Msg::Key(KeyEvent::new(code, modifiers))
}

#[test]
fn the_search_is_a_text_box_while_typing() {
    let mut app = opened();
    typed(&mut app, "/cläude set");
    assert_eq!(text_box(&app), "cläude set|");
    let steps = [
        (key(KeyCode::Left), "cläude se|t"),
        (key(KeyCode::Backspace), "cläude s|t"),
        (key(KeyCode::Char('e')), "cläude se|t"),
        (key(KeyCode::Right), "cläude set|"),
        (key(KeyCode::Right), "cläude set|"),
        (with(KeyCode::Left, KeyModifiers::ALT), "cläude |set"),
        (with(KeyCode::Left, KeyModifiers::ALT), "|cläude set"),
        (key(KeyCode::Left), "|cläude set"),
        (key(KeyCode::Backspace), "|cläude set"),
        (key(KeyCode::Delete), "|läude set"),
        (with(KeyCode::Right, KeyModifiers::ALT), "läude| set"),
        // How many terminals send option-arrows.
        (with(KeyCode::Char('f'), KeyModifiers::ALT), "läude set|"),
        (with(KeyCode::Char('b'), KeyModifiers::ALT), "läude |set"),
        (key(KeyCode::Home), "|läude set"),
        (key(KeyCode::End), "läude set|"),
        (key(KeyCode::Delete), "läude set|"),
        (
            with(KeyCode::Char('a'), KeyModifiers::CONTROL),
            "|läude set",
        ),
        (
            with(KeyCode::Char('e'), KeyModifiers::CONTROL),
            "läude set|",
        ),
    ];
    for (step, text) in steps {
        let pressed = format!("{step:?}");
        app.update(step);
        answer(&mut app);
        assert_eq!(text_box(&app), text, "{pressed}");
        assert!(filter(&app).unwrap().1, "still typing");
    }
    assert_eq!(
        zoom(&app),
        None,
        "the arrows moved the cursor, not the folder"
    );
}

#[test]
fn moving_the_text_cursor_doesnt_search_again() {
    let mut app = opened();
    typed(&mut app, "/set");
    app.update(key(KeyCode::Left));
    app.update(key(KeyCode::Home));
    app.update(key(KeyCode::Backspace));
    app.update(key(KeyCode::End));
    app.update(key(KeyCode::Delete));
    assert_eq!(app.take_requests(), []);
}

#[test]
fn editing_a_search_again_starts_at_its_end() {
    let mut app = opened();
    typed(&mut app, "/set");
    app.update(key(KeyCode::Home));
    app.update(key(KeyCode::Enter));
    press(&mut app, "/");
    assert_eq!(text_box(&app), "set|");
    // esc brings the kept search back, cursor and all.
    press(&mut app, "x");
    app.update(key(KeyCode::Left));
    app.update(key(KeyCode::Esc));
    app.update(key(KeyCode::Up));
    assert_eq!(text_box(&app), "set|");
}

#[test]
fn dot_shows_and_hides_what_is_hidden() {
    let mut app = opened();
    press(&mut app, ".");
    assert_eq!(names(&app).len(), 9);
    assert_eq!(names(&app)[0], "~/.cargo");
    press(&mut app, ".");
    assert_eq!(names(&app).len(), 5);
}

#[test]
fn left_out_rows_inside_a_folder_stay_hidden_until_dot() {
    let mut app = opened();
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    assert!(!names(&app).iter().any(|n| n.contains(".credentials.json")));
    press(&mut app, ".");
    let shown = names(&app);
    assert!(shown.contains(&"~/.claude/.credentials.json".to_string()));
    assert!(shown.contains(&"~/.claude/.DS_Store".to_string()));
}

#[test]
fn the_corner_counts_what_is_hidden_in_the_folder_shown() {
    let mut app = opened();
    assert_eq!(app.tree.as_ref().unwrap().hidden_count(), 4);
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    assert_eq!(app.tree.as_ref().unwrap().hidden_count(), 2);
    app.update(key(KeyCode::Esc));
    assert_eq!(app.tree.as_ref().unwrap().hidden_count(), 4);
}

#[test]
fn dot_keeps_the_selection_on_its_path() {
    let mut app = opened();
    press(&mut app, "G");
    assert_eq!(selected(&app), "~/.zshrc");
    press(&mut app, ".");
    assert_eq!(selected(&app), "~/.zshrc");
    press(&mut app, "j");
    assert_eq!(selected(&app), "~/.zshrc.orig");
    press(&mut app, ".");
    assert_eq!(
        selected(&app),
        "~/.zshrc",
        "a row that hides gives the selection to the row above it"
    );
}

#[test]
fn esc_at_home_goes_back_to_the_panels_and_q_quits() {
    let mut app = opened();
    app.update(key(KeyCode::Esc));
    assert!(app.tree.is_none());
    let mut app = opened();
    press(&mut app, "qq");
    assert!(app.quit);
}

#[test]
fn moves_stay_in_the_tree() {
    let mut app = opened();
    press(&mut app, "G");
    assert_eq!(app.tree.as_ref().unwrap().selected, 4);
    press(&mut app, "2g");
    assert_eq!(app.tree.as_ref().unwrap().selected, 0);
    assert_eq!(
        app.focus,
        crate::app::Panel::Capture,
        "2 doesn't reach the panels"
    );
}

#[test]
fn a_failed_listing_says_so_and_goes_back_out_of_the_folder() {
    let mut app = opened();
    app.update(key(KeyCode::Enter));
    app.take_requests();
    app.update(Msg::Listed {
        dir: Some(path("~/.claude")),
        listing: Err(Unlisted::Failed("~/.claude doesn't exist.".into())),
    });
    assert_eq!(zoom(&app), None);
    assert_eq!(selected(&app), "~/.claude");
    assert!(app.notice.as_ref().unwrap().text.contains("doesn't exist"));
}

#[test]
fn clicks_select_and_a_second_click_goes_into_a_folder() {
    let mut app = opened();
    // The tree's rows start at line 2.
    app.update(Msg::Click { column: 5, row: 3 });
    assert_eq!(app.tree.as_ref().unwrap().selected, 1);
    app.update(Msg::Click { column: 5, row: 3 });
    assert!(
        app.take_requests()
            .contains(&Request::List(Some(path("~/.config"))))
    );
    assert_eq!(zoom(&app).as_deref(), Some("~/.config"));
}

#[test]
fn slash_types_every_key_into_the_filter() {
    let mut app = opened();
    press(&mut app, "/");
    assert_eq!(filter(&app), Some((String::new(), true)));
    // Keys that mean something in the tree are text while typing.
    typed(&mut app, "q j .s");
    assert_eq!(filter(&app), Some(("q j .s".into(), true)));
    assert!(!app.quit);
    assert!(app.tree.as_ref().unwrap().marks.is_empty());
    app.update(key(KeyCode::Backspace));
    app.update(key(KeyCode::Backspace));
    assert_eq!(filter(&app), Some(("q j ".into(), true)));
}

#[test]
fn typing_searches_below_the_folder_shown_and_selects_nothing() {
    let mut app = opened();
    press(&mut app, "/set");
    let searches: Vec<Request> = app.take_requests();
    assert_eq!(
        searches.last(),
        Some(&Request::Search {
            generation: 3,
            from: None,
            query: "set".into(),
            show_hidden: false,
        }),
        "each key searches again"
    );
    typed(&mut app, "tings");
    assert_eq!(names(&app), ["~/.claude/settings.json"]);
    assert!(
        app.tree.as_ref().unwrap().selected_row().is_none(),
        "nothing looks selected while typing"
    );
}

#[test]
fn down_or_enter_moves_into_the_results_and_gives_the_keys_back() {
    for leave in [KeyCode::Down, KeyCode::Enter] {
        let mut app = opened();
        typed(&mut app, "/settings");
        app.update(key(leave));
        assert_eq!(filter(&app), Some(("settings".into(), false)));
        assert_eq!(selected(&app), "~/.claude/settings.json");
        // space chooses again: it doesn't type.
        press(&mut app, " ");
        assert_eq!(filter(&app), Some(("settings".into(), false)));
        assert!(
            app.tree
                .as_ref()
                .unwrap()
                .marks
                .contains_key(&path("~/.claude/settings.json"))
        );
    }
}

#[test]
fn up_on_the_first_result_and_slash_go_back_to_typing() {
    let mut app = opened();
    typed(&mut app, "/settings");
    app.update(key(KeyCode::Down));
    app.update(key(KeyCode::Up));
    assert_eq!(filter(&app), Some(("settings".into(), true)));
    app.update(key(KeyCode::Down));
    press(&mut app, "/");
    assert_eq!(filter(&app), Some(("settings".into(), true)), "/ edits it");
}

#[test]
fn a_click_on_a_result_ends_typing() {
    let mut app = opened();
    typed(&mut app, "/c");
    // The filter line is the list's first row; results start below it.
    app.update(Msg::Click { column: 5, row: 4 });
    assert_eq!(filter(&app), Some(("c".into(), false)));
    assert_eq!(app.tree.as_ref().unwrap().selected, 1);
}

#[test]
fn esc_while_typing_cancels_back_to_the_row_selected_before() {
    let mut app = opened();
    go_to(&mut app, "~/.npmrc");
    typed(&mut app, "/claude");
    app.update(key(KeyCode::Esc));
    assert_eq!(filter(&app), None);
    assert_eq!(selected(&app), "~/.npmrc");
}

#[test]
fn esc_steps_back_through_the_folder_the_results_and_where_the_search_started() {
    let mut app = opened();
    go_to(&mut app, "~/.npmrc");
    typed(&mut app, "/skills");
    app.update(key(KeyCode::Enter));
    assert_eq!(selected(&app), "~/.claude/skills");
    // Going into a folder from the results keeps the search, one step.
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    assert_eq!(zoom(&app).as_deref(), Some("~/.claude/skills"));
    assert_eq!(filter(&app), None);

    app.update(key(KeyCode::Esc));
    answer(&mut app);
    assert_eq!(
        filter(&app),
        Some(("skills".into(), false)),
        "back to the results"
    );
    assert_eq!(zoom(&app), None);
    assert_eq!(selected(&app), "~/.claude/skills");

    app.update(key(KeyCode::Esc));
    answer(&mut app);
    assert_eq!(filter(&app), None);
    assert_eq!(zoom(&app), None, "the folder searched from");
    assert_eq!(selected(&app), "~/.npmrc", "the row selected before `/`");

    app.update(key(KeyCode::Esc));
    assert!(app.tree.is_none());
}

#[test]
fn going_deeper_from_a_result_steps_back_up_to_it_first() {
    let mut app = opened();
    typed(&mut app, "/config");
    app.update(key(KeyCode::Enter));
    assert_eq!(selected(&app), "~/.config");
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    go_to(&mut app, "~/.config/herdr");
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    assert_eq!(zoom(&app).as_deref(), Some("~/.config/herdr"));
    app.update(key(KeyCode::Esc));
    assert_eq!(zoom(&app).as_deref(), Some("~/.config"));
    assert_eq!(selected(&app), "~/.config/herdr");
    app.update(key(KeyCode::Esc));
    answer(&mut app);
    assert_eq!(filter(&app), Some(("config".into(), false)));
    assert_eq!(selected(&app), "~/.config");
}

#[test]
fn a_new_slash_forgets_the_search_it_came_from() {
    let mut app = opened();
    typed(&mut app, "/config");
    app.update(key(KeyCode::Enter));
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    typed(&mut app, "/x");
    app.update(key(KeyCode::Esc));
    assert_eq!(filter(&app), None);
    assert_eq!(zoom(&app).as_deref(), Some("~/.config"));
    app.update(key(KeyCode::Esc));
    assert_eq!(filter(&app), None, "the old search is gone");
    assert_eq!(zoom(&app), None);
}

#[test]
fn clearing_the_filter_keeps_a_match_in_the_folder_shown_selected() {
    let mut app = opened();
    typed(&mut app, "/npmrc");
    app.update(key(KeyCode::Down));
    app.update(key(KeyCode::Esc));
    assert_eq!(filter(&app), None);
    assert_eq!(zoom(&app), None);
    assert_eq!(selected(&app), "~/.npmrc");
}

#[test]
fn a_search_from_inside_a_folder_searches_below_it() {
    let mut app = opened();
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    press(&mut app, "/s");
    let last = app.take_requests().pop();
    assert!(
        matches!(&last, Some(Request::Search { from: Some(from), .. }) if *from == path("~/.claude")),
        "{last:?}"
    );
}

#[test]
fn answers_to_an_older_search_are_dropped() {
    let mut app = opened();
    press(&mut app, "/se");
    app.take_requests();
    app.update(Msg::Found {
        generation: 1,
        found: fixture::search(None, "s", false).remove(0),
    });
    assert!(names(&app).is_empty());
}

#[test]
fn dot_while_filtering_searches_again_with_everything() {
    let mut app = opened();
    typed(&mut app, "/credentials");
    assert!(names(&app).is_empty());
    assert_eq!(
        app.tree.as_ref().unwrap().filter.as_ref().unwrap().left_out,
        1
    );
    app.update(key(KeyCode::Enter));
    press(&mut app, ".");
    answer(&mut app);
    assert_eq!(names(&app), ["~/.claude/.credentials.json"]);
}

#[test]
fn the_tree_hints() {
    let mut app = opened();
    assert_eq!(
        hints(&app),
        [
            ("enter", "open"),
            ("esc", "close"),
            ("space", "choose"),
            ("/", "search"),
            (".", "show hidden")
        ]
    );
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    // A file here, a folder at home: the same words.
    let inside = [
        ("enter", "open"),
        ("esc", "back to home"),
        ("space", "choose"),
        ("/", "search"),
        (".", "show hidden"),
    ];
    assert_eq!(hints(&app), inside);
    // Saving and discarding show once there's something to save.
    press(&mut app, " ");
    assert_eq!(
        hints(&app),
        [
            ("enter", "open"),
            ("esc", "back to home"),
            ("space", "choose"),
            ("s", "review and save"),
            ("d", "discard"),
            ("/", "search"),
            (".", "show hidden")
        ]
    );
    press(&mut app, " ");
    assert_eq!(hints(&app), inside);
    press(&mut app, ".");
    assert_eq!(hints(&app).last(), Some(&(".", "hide hidden")));
    press(&mut app, ".");
    go_to(&mut app, "~/.claude/skills");
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    assert!(hints(&app).contains(&("esc", "back to .claude/")));
    assert_eq!(
        app.global_hints(),
        [
            ("?", "keys, setup"),
            ("q", "quit"),
            ("P", "push"),
            ("p", "pull")
        ]
    );
}

#[test]
fn the_search_hints() {
    let mut app = opened();
    typed(&mut app, "/skills");
    assert_eq!(
        hints(&app),
        [
            ("type", "to search"),
            ("↓ or enter", "to the results"),
            ("esc", "cancel")
        ]
    );
    app.update(key(KeyCode::Enter));
    assert_eq!(
        hints(&app),
        [
            ("enter", "open"),
            ("esc", "clear search"),
            ("space", "choose"),
            ("/", "edit search"),
            (".", "show hidden")
        ]
    );
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    assert!(hints(&app).contains(&("esc", "back to \"skills\"")));
}

#[test]
fn a_deep_match_stays_selected_when_dot_searches_again() {
    let mut app = opened();
    typed(&mut app, "/s");
    app.update(key(KeyCode::Enter));
    go_to(&mut app, "~/.config/herdr/themes");
    press(&mut app, ".");
    answer(&mut app);
    assert!(app.tree.as_ref().unwrap().show_hidden);
    assert_eq!(selected(&app), "~/.config/herdr/themes");
}

#[test]
fn a_refresh_while_filtering_keeps_the_results_and_the_selection_until_new_ones_come() {
    let mut app = opened();
    typed(&mut app, "/s");
    app.update(key(KeyCode::Enter));
    go_to(&mut app, "~/.config/herdr/themes");
    let before = names(&app);
    app.update(Msg::Reloaded(
        Box::new(fixture::scenario()),
        crate::app::Reason::Refresh,
    ));
    assert_eq!(
        names(&app),
        before,
        "nothing blanks while the search runs again"
    );
    assert_eq!(selected(&app), "~/.config/herdr/themes");
    answer(&mut app);
    assert_eq!(names(&app), before);
    assert_eq!(selected(&app), "~/.config/herdr/themes");
}

#[test]
fn results_come_back_searched_again_with_what_changed_in_the_folder() {
    let mut app = opened();
    typed(&mut app, "/credentials");
    app.update(key(KeyCode::Enter));
    // Nothing shown: the match is left out. Go into a folder from another search instead.
    app.update(key(KeyCode::Esc));
    typed(&mut app, "/claude");
    app.update(key(KeyCode::Enter));
    go_to(&mut app, "~/.claude");
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    press(&mut app, ".");
    app.update(key(KeyCode::Esc));
    let asked = app.take_requests();
    assert!(
        asked.contains(&Request::Search {
            generation: app.tree.as_ref().unwrap().searches,
            from: None,
            query: "claude".into(),
            show_hidden: true,
        }),
        "{asked:?}"
    );
    for request in asked {
        if let Request::Search {
            generation,
            from,
            query,
            show_hidden,
        } = request
        {
            for found in fixture::search(from.as_ref(), &query, show_hidden) {
                app.update(Msg::Found { generation, found });
            }
        }
    }
    assert!(names(&app).contains(&"~/.claude/.credentials.json".to_string()));
    assert_eq!(selected(&app), "~/.claude");
}

#[test]
fn a_search_cut_short_by_going_into_a_folder_runs_whole_on_the_way_back() {
    let mut app = opened();
    press(&mut app, "/config");
    let generation = app.tree.as_ref().unwrap().searches;
    app.take_requests();
    // Only home's matches have come in.
    let first = fixture::search(None, "config", false).remove(0);
    app.update(Msg::Found {
        generation,
        found: first,
    });
    app.update(key(KeyCode::Enter));
    assert_eq!(selected(&app), "~/.config");
    app.update(key(KeyCode::Enter));
    assert!(app.take_requests().contains(&Request::StopSearch));
    answer(&mut app);
    app.update(key(KeyCode::Esc));
    answer(&mut app);
    assert!(names(&app).contains(&"~/.config/herdr/themes".to_string()));
    assert!(
        !app.tree
            .as_ref()
            .unwrap()
            .filter
            .as_ref()
            .unwrap()
            .searching
    );
    assert_eq!(selected(&app), "~/.config");
}

#[test]
fn esc_after_editing_a_kept_filter_goes_back_to_its_results() {
    let mut app = opened();
    typed(&mut app, "/config");
    app.update(key(KeyCode::Enter));
    go_to(&mut app, "~/.config/herdr");
    typed(&mut app, "/zz");
    assert_eq!(filter(&app), Some(("configzz".into(), true)));
    app.update(key(KeyCode::Esc));
    assert_eq!(filter(&app), Some(("config".into(), false)));
    answer(&mut app);
    assert_eq!(selected(&app), "~/.config/herdr");
}

#[test]
fn a_folder_that_cant_be_read_goes_back_up_until_one_can() {
    let mut app = opened();
    press(&mut app, "jl");
    answer(&mut app);
    go_to(&mut app, "~/.config/herdr");
    press(&mut app, "l");
    answer(&mut app);
    // Both are read again (after a save, say) and both fail.
    app.tree.as_mut().unwrap().listings.clear();
    app.update(Msg::Listed {
        dir: Some(path("~/.config/herdr")),
        listing: Err(Unlisted::Failed("gone".into())),
    });
    assert_eq!(zoom(&app).as_deref(), Some("~/.config"));
    assert!(
        app.take_requests()
            .contains(&Request::List(Some(path("~/.config")))),
        "the folder gone back to is read"
    );
    app.update(Msg::Listed {
        dir: Some(path("~/.config")),
        listing: Err(Unlisted::Failed("gone".into())),
    });
    assert_eq!(zoom(&app), None);
    answer(&mut app);
    assert_eq!(selected(&app), "~/.config");
}

#[test]
fn choices_that_mean_nothing_anymore_go_with_the_one_they_depended_on() {
    use crate::tree::TreeChoice::{Ignore, StopTracking, Track};
    let mut app = opened();
    let node = |at: &str| {
        let at = path(at);
        let listing = fixture::listing(at.parent().map(|p| p.to_string()).as_deref()).unwrap();
        listing.nodes.into_iter().find(|n| n.path == at).unwrap()
    };
    let tree = app.tree.as_mut().unwrap();
    let claude_md = node("~/.claude/CLAUDE.md");
    let review = node("~/.claude/skills/review.md");
    let marks = |tree: &crate::tree::Tree| {
        let paths = tree.marks.keys();
        paths.map(|p| p.to_string()).collect::<Vec<_>>()
    };

    // An ignore stands without the folder above it; an exception to nothing doesn't.
    let skills = node("~/.claude/skills");
    tree.choose(&skills, Some(Track));
    tree.choose(&review, Some(Ignore));
    tree.choose(&skills, None);
    assert_eq!(marks(tree), ["~/.claude/skills/review.md"]);
    tree.unchoose_all();

    // Outside every tracked folder an ignore needs the folder to be tracked.
    let mut plain = review.clone();
    plain.entry = None;
    tree.choose(&skills, Some(Track));
    tree.choose(&plain, Some(Ignore));
    tree.choose(&skills, None);
    assert!(tree.marks.is_empty());

    // A whole entry goes with everything chosen in it.
    tree.choose(&claude_md, Some(StopTracking));
    tree.choose(&review, Some(Track));
    tree.choose(&node("~/.claude"), Some(StopTracking));
    assert_eq!(marks(tree), ["~/.claude"]);
    assert_eq!(tree.chosen.len(), 1);
}

#[test]
fn an_answer_about_older_choices_is_dropped() {
    let mut app = opened();
    go_to(&mut app, "~/.npmrc");
    answer(&mut app);
    press(&mut app, " ");
    let asked = app.take_requests();
    let Some(Request::Weigh { choices, nodes }) = asked.into_iter().next() else {
        panic!("what the choice does is asked for");
    };
    press(&mut app, " ");
    app.update(Msg::Weighed {
        choices,
        outcomes: Ok(nodes
            .into_iter()
            .map(|node| (node.path, Some(dotlens_core::Outcome::Track)))
            .collect()),
    });
    assert!(app.tree.as_ref().unwrap().outcomes.is_empty());
}

#[test]
fn choices_that_cant_be_saved_say_so_at_once() {
    let mut app = opened();
    go_to(&mut app, "~/.npmrc");
    press(&mut app, " ");
    let asked = app.take_requests();
    let choices = asked.into_iter().find_map(|request| match request {
        Request::Weigh { choices, .. } => Some(choices),
        _ => None,
    });
    app.update(Msg::Weighed {
        choices: choices.unwrap(),
        outcomes: Err("A broader pattern still ignores it.".into()),
    });
    assert!(
        app.notice
            .as_ref()
            .unwrap()
            .text
            .contains("broader pattern")
    );
    app.update(Msg::Nothing);
    assert_eq!(app.take_requests(), [], "asked once");
}

#[test]
fn a_search_that_fails_says_why_and_stops_searching() {
    let mut app = opened();
    press(&mut app, "/x");
    let generation = app.tree.as_ref().unwrap().searches;
    app.update(Msg::Searched {
        generation,
        end: Err("can't read home".into()),
    });
    let filter = app.tree.as_ref().unwrap().filter.as_ref().unwrap();
    assert!(!filter.searching);
    let notice = app.notice.as_ref().unwrap();
    assert_eq!(notice.kind, crate::app::NoticeKind::Error);
    assert_eq!(notice.text, "can't read home");
}

#[test]
fn cancelling_a_running_search_stops_it() {
    let mut app = opened();
    press(&mut app, "/x");
    app.take_requests();
    app.update(key(KeyCode::Esc));
    assert_eq!(app.take_requests(), [Request::StopSearch]);
}

/// The viewer's title and first line shown, when it's open.
fn viewer(app: &App) -> Option<(String, usize)> {
    match &app.dialog {
        Some(crate::dialog::Dialog::View(view)) => Some((view.title.clone(), view.scroll)),
        _ => None,
    }
}

#[test]
fn a_file_selected_is_read_once_for_the_pane() {
    let mut app = opened();
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    let read = |app: &App| app.tree.as_ref().unwrap().previews.len();
    assert!(
        app.tree
            .as_ref()
            .unwrap()
            .previews
            .contains_key(&path("~/.claude/CLAUDE.md"))
    );
    press(&mut app, "jk");
    let asked = app.take_requests();
    assert_eq!(
        asked,
        [Request::Look(path("~/.claude/commands"))],
        "a folder is looked into, not read; CLAUDE.md is read already"
    );
    assert_eq!(read(&app), 1);
    // What's read can change: a reload reads it again, once its folder is listed again.
    app.update(Msg::Reloaded(
        Box::new(fixture::scenario()),
        crate::app::Reason::Refresh,
    ));
    assert_eq!(read(&app), 0);
    answer(&mut app);
    assert_eq!(read(&app), 1);
}

#[test]
fn enter_on_a_file_opens_the_viewer_and_esc_comes_back_to_the_same_row() {
    let mut app = opened();
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    go_to(&mut app, "~/.claude/statusline.sh");
    answer(&mut app);
    app.update(key(KeyCode::Enter));
    assert_eq!(
        viewer(&app),
        Some(("~/.claude/statusline.sh · 40 lines".into(), 0))
    );
    press(&mut app, "jj");
    assert_eq!(viewer(&app).unwrap().1, 2);
    press(&mut app, " ti");
    assert!(
        app.tree.as_ref().unwrap().marks.is_empty(),
        "nothing in the viewer chooses"
    );
    app.update(key(KeyCode::Esc));
    assert_eq!(viewer(&app), None);
    assert_eq!(zoom(&app).as_deref(), Some("~/.claude"));
    assert_eq!(selected(&app), "~/.claude/statusline.sh");
}

#[test]
fn enter_on_a_file_in_the_results_opens_the_viewer_and_esc_goes_back_to_them() {
    let mut app = opened();
    typed(&mut app, "/statusline");
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    app.update(key(KeyCode::Enter));
    assert!(viewer(&app).is_some());
    app.update(key(KeyCode::Esc));
    assert_eq!(filter(&app), Some(("statusline".into(), false)));
    assert_eq!(selected(&app), "~/.claude/statusline.sh");
}

#[test]
fn enter_on_a_file_not_read_yet_opens_the_viewer_once_it_is() {
    let mut app = opened();
    go_to(&mut app, "~/.npmrc");
    app.update(key(KeyCode::Enter));
    assert_eq!(viewer(&app), None);
    answer(&mut app);
    assert_eq!(viewer(&app).unwrap().0, "~/.npmrc · 1 line");
}

#[test]
fn the_viewer_hints() {
    let mut app = opened();
    go_to(&mut app, "~/.npmrc");
    answer(&mut app);
    assert!(hints(&app).contains(&("enter", "open")));
    app.update(key(KeyCode::Enter));
    assert_eq!(
        hints(&app),
        [
            ("esc", "back"),
            ("j/k", "scroll"),
            ("ctrl-d/u", "page"),
            ("g/G", "top/bottom")
        ]
    );
}

#[test]
fn esc_on_a_nested_result_only_moved_to_stays_in_the_folder_searched_from() {
    let mut app = opened();
    press(&mut app, "jl");
    answer(&mut app);
    go_to(&mut app, "~/.config/starship.toml");
    typed(&mut app, "/keys");
    app.update(key(KeyCode::Down));
    assert_eq!(selected(&app), "~/.config/herdr/keys.toml");
    app.update(key(KeyCode::Esc));
    assert_eq!(filter(&app), None);
    assert_eq!(zoom(&app).as_deref(), Some("~/.config"));
    assert_eq!(selected(&app), "~/.config/starship.toml");
}

#[test]
fn the_nearest_paths_whose_name_matches_come_first() {
    let mut app = opened();
    typed(&mut app, "/skills");
    assert_eq!(
        names(&app)[0],
        "~/.claude/skills",
        "its own name matches; what's in it matches by path only"
    );
    let mut app = opened();
    typed(&mut app, "/s");
    let shown = names(&app);
    let at = |path: &str| shown.iter().position(|n| n == path).unwrap();
    // A name starting with the word, then one holding it, then a path holding it; nearer first.
    assert!(at("~/.claude/settings.json") < at("~/.zshrc"), "{shown:?}");
    assert!(at("~/.zshrc") < at("~/.config/herdr/themes"), "{shown:?}");
    assert!(
        at("~/.config/herdr/themes") < at("~/.claude/skills/review.md"),
        "{shown:?}"
    );
}

#[test]
fn leaving_the_tree_with_unsaved_choices_asks_first() {
    let mut app = opened();
    go_to(&mut app, "~/.npmrc");
    press(&mut app, " ");
    app.update(key(KeyCode::Esc));
    assert!(app.tree.is_some(), "still there, under the question");
    assert!(app.dialog.is_some());
    // esc again keeps them: pressing it over and over never drops a choice.
    app.update(key(KeyCode::Esc));
    assert!(app.dialog.is_none());
    assert_eq!(app.tree.as_ref().unwrap().marks.len(), 1);
    app.update(key(KeyCode::Esc));
    app.update(key(KeyCode::Enter));
    assert!(app.tree.is_none());
    assert_eq!(app.unsaved(), 0);
}
