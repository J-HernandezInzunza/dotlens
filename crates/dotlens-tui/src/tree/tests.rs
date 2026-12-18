use dotlens_core::Theme;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::tests::hints;
use crate::app::{App, Msg, Request};
use crate::fixture::{self, path};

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

pub(crate) fn answer(app: &mut App) {
    for request in app.take_requests() {
        let Request::List(dir) = request else {
            panic!("only listings are asked for here: {request:?}");
        };
        let listing = match dir.as_ref().map(|d| d.to_string()).as_deref() {
            None => fixture::home(),
            Some("~/.claude") => fixture::claude(),
            Some("~/.config") => fixture::config(),
            Some("~/.config/herdr") => fixture::herdr(),
            Some(other) => panic!("no listing for {other}"),
        };
        app.update(Msg::Listed {
            dir,
            listing: Ok(listing),
        });
    }
}

fn names(app: &App) -> Vec<String> {
    let tree = app.tree.as_ref().unwrap();
    tree.rows()
        .iter()
        .map(|row| format!("{}{}", "  ".repeat(row.depth), row.node.path))
        .collect()
}

#[test]
fn plus_opens_the_tree_on_home_folded_with_hidden_entries_left_out() {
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
fn enter_opens_a_folder_once_listed_and_closes_it_again() {
    let mut app = opened();
    app.update(key(KeyCode::Enter));
    assert_eq!(
        app.take_requests(),
        [Request::List(Some(path("~/.claude")))]
    );
    assert_eq!(names(&app).len(), 5, "nothing to show until it's listed");
    app.update(Msg::Listed {
        dir: Some(path("~/.claude")),
        listing: Ok(fixture::claude()),
    });
    assert_eq!(
        names(&app),
        [
            "~/.claude",
            "  ~/.claude/.credentials.json",
            "  ~/.claude/CLAUDE.md",
            "  ~/.claude/commands",
            "  ~/.claude/settings.json",
            "  ~/.claude/skills",
            "  ~/.claude/statusline.sh",
            "~/.config",
            "~/.gitconfig",
            "~/.npmrc",
            "~/.zshrc",
        ]
    );
    app.update(key(KeyCode::Enter));
    assert_eq!(names(&app).len(), 5);
    // Opening it again needs no new listing.
    app.update(key(KeyCode::Enter));
    assert!(app.take_requests().is_empty());
    assert_eq!(names(&app).len(), 11);
}

#[test]
fn l_opens_h_closes_or_goes_to_the_parent() {
    let mut app = opened();
    press(&mut app, "jl");
    answer(&mut app);
    // Below ~/.config: gh/, then herdr/.
    press(&mut app, "jjl");
    answer(&mut app);
    assert!(names(&app).contains(&"    ~/.config/herdr/keys.toml".to_string()));
    let tree = app.tree.as_ref().unwrap();
    assert_eq!(
        tree.rows()[tree.selected].node.path,
        path("~/.config/herdr")
    );
    press(&mut app, "jh");
    let tree = app.tree.as_ref().unwrap();
    assert_eq!(
        tree.rows()[tree.selected].node.path,
        path("~/.config/herdr"),
        "h on a file goes to its folder"
    );
    press(&mut app, "h");
    assert!(!names(&app).contains(&"    ~/.config/herdr/keys.toml".to_string()));
    press(&mut app, "l");
    assert!(names(&app).contains(&"    ~/.config/herdr/keys.toml".to_string()));
}

#[test]
fn dot_shows_and_hides_what_is_hidden() {
    let mut app = opened();
    press(&mut app, ".");
    assert_eq!(names(&app).len(), 8);
    assert_eq!(names(&app)[0], "~/.cargo");
    press(&mut app, ".");
    assert_eq!(names(&app).len(), 5);
}

#[test]
fn esc_goes_back_to_the_panels_and_q_quits() {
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
fn a_failed_listing_says_so_and_leaves_the_folder_closed() {
    let mut app = opened();
    app.update(key(KeyCode::Enter));
    app.take_requests();
    app.update(Msg::Listed {
        dir: Some(path("~/.claude")),
        listing: Err("can't read ~/.claude: permission denied".into()),
    });
    assert_eq!(names(&app).len(), 5);
    assert!(
        app.notice
            .as_ref()
            .unwrap()
            .text
            .contains("permission denied")
    );
}

#[test]
fn clicks_select_and_a_second_click_opens_a_folder() {
    let mut app = opened();
    // The tree's rows start at line 2.
    app.update(Msg::Click { column: 5, row: 3 });
    assert_eq!(app.tree.as_ref().unwrap().selected, 1);
    app.update(Msg::Click { column: 5, row: 3 });
    assert_eq!(
        app.take_requests(),
        [Request::List(Some(path("~/.config")))]
    );
    app.update(Msg::Wheel {
        column: 5,
        row: 3,
        down: true,
    });
    assert_eq!(app.tree.as_ref().unwrap().selected, 2);
}

#[test]
fn the_tree_hints() {
    let mut app = opened();
    let choose = [("space", "choose"), ("s", "review and save")];
    let rest = |app: &App| hints(app)[2..].to_vec();
    assert_eq!(hints(&app)[..2], choose);
    assert_eq!(
        rest(&app),
        [("enter", "open"), (".", "show hidden"), ("esc", "back")]
    );
    app.update(key(KeyCode::Enter));
    answer(&mut app);
    assert_eq!(rest(&app)[0], ("enter", "close"));
    // A file: enter does nothing there, so no hint for it.
    press(&mut app, "j");
    assert_eq!(rest(&app), [(".", "show hidden"), ("esc", "back")]);
    // With a choice made (CLAUDE.md, the next row), d discards.
    press(&mut app, "j ");
    assert_eq!(
        rest(&app),
        [("d", "discard"), (".", "show hidden"), ("esc", "back")]
    );
    press(&mut app, " ");
    press(&mut app, ".");
    assert_eq!(rest(&app)[0], (".", "hide hidden"));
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
