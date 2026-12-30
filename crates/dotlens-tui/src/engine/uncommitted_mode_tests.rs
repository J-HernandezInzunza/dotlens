//! What the screen says about a file whose permission in `dotlens.toml` was changed by hand and
//! isn't committed, and that its keys leave the file alone.

use std::fs;

use dotlens_core::Context;

use crate::app::{App, NoticeKind, Panel};
use crate::world::{World, capture_all, keys, live, pull, push, screen, set_live, write};

const FACT: &str = "Its permission in dotlens.toml isn't committed.";

/// `~/.gitconfig` and `~/.zshrc` in sync on both machines.
fn home() -> (World, Context, Context) {
    World::tracking(
        &[(".gitconfig", "a\n"), (".zshrc", "a\n")],
        &[".gitconfig", ".zshrc"],
    )
}

/// Adds the file's permission to `dotlens.toml` by hand.
fn edit(ctx: &Context) {
    let path = ctx.repo().join("dotlens.toml");
    let text = fs::read_to_string(&path).unwrap();
    write(
        &path,
        &format!("{text}\n[modes]\n\"base/.gitconfig\" = \"0600\"\n"),
    );
}

/// The selected row's pane, as it reads.
fn pane(app: &mut App, panel: Panel) -> Vec<String> {
    app.focus = panel;
    let (_, lines) = crate::pane::lines(app, 200);
    lines.iter().map(|line| line.to_string()).collect()
}

/// The plan on screen, as it reads.
fn plan(app: &App) -> Vec<String> {
    let Some(crate::dialog::Dialog::Plan(plan)) = &app.dialog else {
        panic!("no plan: {:?}", app.notice);
    };
    let lines = crate::pane::flow(plan.lines.iter().cloned(), 200);
    let mut lines: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
    lines.extend(plan.confirm.as_ref().map(|_| "confirm".to_string()));
    lines
}

const REASON: &str =
    "  ~/.gitconfig: its permission in dotlens.toml isn't committed; commit it or discard it first";

#[test]
fn an_apply_says_why_and_writes_nothing() {
    let (_world, mut mini, mut laptop) = home();
    set_live(&laptop, ".gitconfig", "b\n");
    capture_all(&mut laptop);
    push(&laptop);
    pull(&mut mini);
    edit(&mini);

    let (mut app, mut engine) = screen(&mut mini);
    let said = pane(&mut app, Panel::Apply);
    assert!(said.contains(&FACT.to_string()), "{said:?}");
    keys(&mut app, &mut engine, "a");

    assert_eq!(plan(&app), ["Left out:", REASON]);
    drop(engine);
    assert_eq!(live(&mini, ".gitconfig").as_deref(), Some("a\n"));
}

#[test]
fn a_conflict_says_why_for_each_of_its_keys() {
    let (_world, mut mini, mut laptop) = home();
    set_live(&laptop, ".gitconfig", "b\n");
    capture_all(&mut laptop);
    push(&laptop);
    set_live(&mini, ".gitconfig", "c\n");
    pull(&mut mini);
    edit(&mini);

    let (mut app, mut engine) = screen(&mut mini);
    let said = pane(&mut app, Panel::Conflicts);
    assert!(said.contains(&FACT.to_string()), "{said:?}");
    for key in ["c", "a"] {
        keys(&mut app, &mut engine, key);
        assert_eq!(plan(&app), ["Left out:", REASON], "{key}");
        app.dialog = None;
    }
    keys(&mut app, &mut engine, "m");

    assert!(app.dialog.is_none());
    let notice = app.notice.as_ref().unwrap();
    assert_eq!(notice.kind, NoticeKind::Error);
    assert!(
        notice
            .text
            .contains("~/.gitconfig: its permission in dotlens.toml isn't committed"),
        "{}",
        notice.text
    );
}
