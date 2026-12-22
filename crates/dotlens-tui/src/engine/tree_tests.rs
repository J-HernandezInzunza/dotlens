//! The tree's writes: what `space` offers per row, implied marks, saving, discarding, and the
//! quit guard, against real data repos.

use dotlens_core::{Context, HomePath, Manifest, NodeStatus};

use super::tests::{confirm, notice, plan, plan_text};
use crate::app::{App, NoticeKind};
use crate::dialog::Dialog;
use crate::engine::Engine;
use crate::tree::TreeChoice;
use crate::world::{World, keys, live, screen, set_live, snapshot};

/// mini tracks ~/.npmrc (a file), ~/.config/herdr (a folder, with themes/ inside) and ~/.claude
/// (the claude recipe; commands/ is suggested). ~/.config/ghostty/config isn't tracked.
fn home() -> (World, Context) {
    let (world, mini, _laptop) = World::tracking(
        &[
            (".npmrc", "fund=false\n"),
            (".config/herdr/config.toml", "theme = \"dusk\"\n"),
            (".config/herdr/themes/dawn.toml", "bg = \"light\"\n"),
            (".config/herdr/themes/dusk.toml", "bg = \"dark\"\n"),
            (".claude/settings.json", "{}\n"),
            (".claude/commands/review.md", "Review the diff.\n"),
        ],
        &[".npmrc", ".config/herdr", ".claude"],
    );
    set_live(&mini, ".config/ghostty/config", "font-size = 14\n");
    (world, mini)
}

fn path(text: &str) -> HomePath {
    HomePath::try_from(text.to_string()).unwrap()
}

/// Opens the tree and selects `target`, going into each folder above it from home.
fn go(app: &mut App, engine: &mut Engine, target: &str) {
    if app.tree.is_none() {
        keys(app, engine, "+");
    }
    while app.tree.as_ref().unwrap().zoom.is_some() {
        keys(app, engine, "h");
    }
    let target = path(target);
    let parts: Vec<&str> = target.relative().split('/').collect();
    for depth in 1..parts.len() {
        let folder = path(&format!("~/{}", parts[..depth].join("/")));
        app.tree.as_mut().unwrap().select_path(&folder);
        keys(app, engine, "l");
        assert_eq!(app.tree.as_ref().unwrap().zoom.as_ref(), Some(&folder));
    }
    app.tree.as_mut().unwrap().select_path(&target);
    let selected = app
        .tree
        .as_ref()
        .unwrap()
        .selected_row()
        .unwrap()
        .node
        .path
        .clone();
    assert_eq!(selected, target, "{target} isn't listed");
}

fn mark(app: &App, at: &str) -> Option<TreeChoice> {
    app.tree.as_ref().unwrap().marks.get(&path(at)).copied()
}

#[test]
fn space_offers_what_applies_to_each_row() {
    let (_world, mut mini) = home();
    let (mut app, mut engine) = screen(&mut mini);
    for (at, cycle) in [
        ("~/.npmrc", vec![TreeChoice::StopTracking]),
        ("~/.config/ghostty", vec![TreeChoice::Track]),
        (
            "~/.config/herdr/config.toml",
            vec![TreeChoice::StopTracking],
        ),
        (
            "~/.claude/commands",
            vec![TreeChoice::Track, TreeChoice::Ignore],
        ),
        ("~/.config/herdr", vec![TreeChoice::StopTracking]),
        (
            "~/.claude",
            vec![TreeChoice::Whole, TreeChoice::StopTracking],
        ),
    ] {
        go(&mut app, &mut engine, at);
        for choice in &cycle {
            keys(&mut app, &mut engine, "␣");
            assert_eq!(mark(&app, at), Some(*choice), "{at}");
        }
        keys(&mut app, &mut engine, "␣");
        assert_eq!(mark(&app, at), None, "{at}: the cycle ends at nothing");
    }
}

#[test]
fn a_left_out_folder_cant_be_chosen_and_says_why() {
    let (_world, mut mini) = home();
    let (mut app, mut engine) = screen(&mut mini);
    // dotlens's own config is always left out, and hidden until `.`.
    keys(&mut app, &mut engine, "+.");
    go(&mut app, &mut engine, "~/.config/dotlens");
    let status = &app
        .tree
        .as_ref()
        .unwrap()
        .selected_row()
        .unwrap()
        .node
        .status;
    assert!(matches!(status, NodeStatus::LeftOut { .. }), "{status:?}");
    keys(&mut app, &mut engine, "␣");
    assert!(app.tree.as_ref().unwrap().marks.is_empty());
    let (kind, text) = notice(&app);
    assert_eq!(kind, NoticeKind::Info);
    assert!(text.contains("never tracks ~/.config/dotlens"), "{text}");
}

#[test]
fn s_saves_the_trees_choices_in_one_commit_and_the_tree_reads_again() {
    let (world, mut mini) = home();
    let (mut app, mut engine) = screen(&mut mini);
    go(&mut app, &mut engine, "~/.npmrc");
    keys(&mut app, &mut engine, "␣");
    go(&mut app, &mut engine, "~/.config/ghostty/config");
    keys(&mut app, &mut engine, "t");
    keys(&mut app, &mut engine, "s");
    assert_eq!(plan(&app).title, "Save choices");
    assert_eq!(confirm(&app), Some(("save 2 choices", true)));
    insta::assert_snapshot!(plan_text(&app));

    keys(&mut app, &mut engine, "⏎");
    assert!(app.tree.is_some(), "back to the tree");
    let tree = app.tree.as_ref().unwrap();
    assert!(tree.marks.is_empty());
    assert_eq!(
        tree.selected_row().unwrap().node.path,
        path("~/.config/ghostty/config"),
        "the selection follows the row"
    );
    // Every folder read, not only the one shown: each was read again.
    let status = |at: &str| {
        let tree = app.tree.as_ref().unwrap();
        tree.listings
            .values()
            .flat_map(|listing| &listing.nodes)
            .find(|node| node.path == path(at))
            .map(|node| node.status.clone())
    };
    assert_eq!(status("~/.npmrc"), Some(NodeStatus::NotTracked));
    assert_eq!(
        status("~/.config/ghostty/config"),
        Some(NodeStatus::Tracked)
    );
    drop(engine);
    assert_eq!(
        world.subjects(&mini)[0],
        "Stop tracking ~/.npmrc in base; track ~/.config/ghostty/config in base; capture `~/.config/ghostty/config` from mini"
    );
    assert_eq!(snapshot(&mini, ".npmrc"), None);
    assert_eq!(
        live(&mini, ".npmrc").as_deref(),
        Some("fund=false\n"),
        "it stays here"
    );
    assert_eq!(
        snapshot(&mini, ".config/ghostty/config").as_deref(),
        Some("font-size = 14\n")
    );
}

#[test]
fn a_file_in_a_folder_chosen_to_stop_tracking_can_stay_as_an_exception() {
    let (_world, mut mini) = home();
    let (mut app, mut engine) = screen(&mut mini);
    go(&mut app, &mut engine, "~/.config/herdr/themes");
    keys(&mut app, &mut engine, "␣");
    go(&mut app, &mut engine, "~/.config/herdr/themes/dawn.toml");
    keys(&mut app, &mut engine, "␣");
    assert_eq!(
        mark(&app, "~/.config/herdr/themes/dawn.toml"),
        Some(TreeChoice::Track)
    );
    keys(&mut app, &mut engine, "s⏎");
    drop(engine);
    let manifest = Manifest::load(mini.repo()).unwrap();
    let herdr = manifest
        .entries
        .iter()
        .find(|e| e.target == path("~/.config/herdr"))
        .unwrap();
    assert_eq!(herdr.ignore, ["/themes/", "!/themes/dawn.toml"]);
    assert!(snapshot(&mini, ".config/herdr/themes/dawn.toml").is_some());
    assert_eq!(snapshot(&mini, ".config/herdr/themes/dusk.toml"), None);
}

#[test]
fn with_capture_on_track_off_a_file_tracked_in_the_tree_waits_in_capture() {
    let (world, mini) = home();
    let mut mini = crate::world::capture_on_track(mini, false);
    let (mut app, mut engine) = screen(&mut mini);
    go(&mut app, &mut engine, "~/.config/ghostty/config");
    keys(&mut app, &mut engine, "␣s");
    let text = plan_text(&app);
    assert!(text.contains("capture_on_track = false"), "{text}");
    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    assert_eq!(
        world.subjects(&mini)[0],
        "Track ~/.config/ghostty/config in base"
    );
    assert_eq!(snapshot(&mini, ".config/ghostty/config"), None);
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Done,
            "Tracked 1 file; they wait in Capture.".into()
        )
    );
}

#[test]
fn d_discards_the_choices_after_asking() {
    let (_world, mut mini) = home();
    let (mut app, mut engine) = screen(&mut mini);
    go(&mut app, &mut engine, "~/.npmrc");
    keys(&mut app, &mut engine, "␣d");
    assert_eq!(plan(&app).title, "Discard choices");
    keys(&mut app, &mut engine, "⎋");
    assert_eq!(app.tree.as_ref().unwrap().marks.len(), 1, "esc keeps them");
    keys(&mut app, &mut engine, "d⏎");
    assert!(app.tree.as_ref().unwrap().marks.is_empty());
    assert!(app.tree.is_some(), "still in the tree");
}

#[test]
fn q_with_unsaved_choices_asks_first() {
    let (_world, mut mini) = home();
    let (mut app, mut engine) = screen(&mut mini);
    go(&mut app, &mut engine, "~/.npmrc");
    keys(&mut app, &mut engine, "␣q");
    assert!(!app.quit);
    assert!(matches!(app.dialog, Some(Dialog::Quit(_))));
    assert!(plan_text(&app).contains("1 unsaved choice would be lost."));
    keys(&mut app, &mut engine, "⏎");
    assert!(!app.quit, "enter goes back");
    assert_eq!(app.tree.as_ref().unwrap().marks.len(), 1);
    keys(&mut app, &mut engine, "q⎋");
    assert!(app.quit, "esc again quits");
}

#[test]
fn slash_searches_a_real_home_on_its_own_thread_and_esc_comes_back_to_the_results() {
    let (_world, mut mini) = home();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "+/ghostty");
    let rows = |app: &App| -> Vec<String> {
        let tree = app.tree.as_ref().unwrap();
        tree.rows()
            .iter()
            .map(|row| row.node.path.to_string())
            .collect()
    };
    assert_eq!(
        rows(&app),
        ["~/.config/ghostty", "~/.config/ghostty/config"],
        "found below a folder never opened"
    );
    let filter = app.tree.as_ref().unwrap().filter.as_ref().unwrap();
    assert!(!filter.searching, "the search finished");
    keys(&mut app, &mut engine, "⏎⏎");
    assert_eq!(
        app.tree.as_ref().unwrap().zoom,
        Some(path("~/.config/ghostty"))
    );
    assert_eq!(rows(&app), ["~/.config/ghostty/config"]);
    keys(&mut app, &mut engine, "⎋");
    assert_eq!(rows(&app).len(), 2, "back to the results");
}

#[test]
fn saving_while_filtering_searches_again_and_keeps_the_match_selected() {
    let (_world, mut mini) = home();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "+/ghostty⏎");
    let selected = |app: &App| {
        let tree = app.tree.as_ref().unwrap();
        let row = tree.selected_row().unwrap();
        (row.node.path.to_string(), row.node.status.clone())
    };
    keys(&mut app, &mut engine, "jt");
    assert_eq!(selected(&app).0, "~/.config/ghostty/config");
    keys(&mut app, &mut engine, "s⏎");
    assert_eq!(
        selected(&app),
        ("~/.config/ghostty/config".to_string(), NodeStatus::Tracked),
        "the match says what's true after the save"
    );
    let filter = app.tree.as_ref().unwrap().filter.as_ref().unwrap();
    assert_eq!(filter.query, "ghostty");
    assert!(!filter.searching);
}

#[test]
fn a_new_search_drops_the_one_before_and_a_stopped_one_says_nothing() {
    use crate::app::{Msg, Request};
    let (_world, mut mini) = home();
    let (_app, mut engine) = screen(&mut mini);
    let search = |generation, query: &str| Request::Search {
        generation,
        from: None,
        query: query.into(),
        show_hidden: false,
    };
    engine.answer(search(1, "herdr"));
    engine.answer(search(2, "ghostty"));
    let answers = engine.wait_search();
    assert!(!answers.is_empty());
    assert!(answers.iter().all(|msg| matches!(
        msg,
        Msg::Found { generation: 2, .. } | Msg::Searched { generation: 2, .. }
    )));

    engine.answer(search(3, "herdr"));
    engine.answer(Request::StopSearch);
    assert!(engine.poll_search().is_empty());
    assert!(engine.wait_search().is_empty());
}

#[test]
fn enter_on_a_real_file_shows_it_in_the_viewer() {
    let (_world, mut mini) = home();
    let (mut app, mut engine) = screen(&mut mini);
    go(&mut app, &mut engine, "~/.config/ghostty/config");
    keys(&mut app, &mut engine, "⏎");
    let Some(crate::dialog::Dialog::View(view)) = &app.dialog else {
        panic!("the viewer: {:?}", app.dialog);
    };
    assert_eq!(view.title, "~/.config/ghostty/config · 1 line");
    let text: Vec<String> = crate::dialog::lines(&app, 80)
        .iter()
        .map(|line| line.to_string())
        .collect();
    assert_eq!(text, ["1  font-size = 14"]);
    keys(&mut app, &mut engine, "⎋");
    assert!(app.dialog.is_none());
    assert_eq!(
        app.tree.as_ref().unwrap().selected_row().unwrap().node.path,
        path("~/.config/ghostty/config")
    );
}

#[test]
fn the_save_review_names_backup_copies_a_folder_brings() {
    let (_world, mut mini) = home();
    set_live(&mini, ".config/ghostty/config.orig", "font-size = 12\n");
    let (mut app, mut engine) = screen(&mut mini);
    go(&mut app, &mut engine, "~/.config/ghostty");
    keys(&mut app, &mut engine, "ts");
    // As the words read, across the box's wrapping.
    let text = plan_text(&app).replace('\n', " ");
    assert!(
        text.contains(
            "~/.config/ghostty holds a backup copy: config.orig. It's tracked with the rest unless you ignore it."
        ),
        "{text}"
    );
}
