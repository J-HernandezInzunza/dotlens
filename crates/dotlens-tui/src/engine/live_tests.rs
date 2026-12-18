//! Live refresh against a real data repo: a change on disk shows without a key, and never
//! under an open dialog.

use super::tests::plan;
use crate::app::{Msg, Panel};
use crate::world::{World, screen, set_live};

/// The run loop's part, once the watcher's changes are due: say so, then answer.
fn changed(app: &mut crate::app::App, engine: &mut super::Engine) {
    app.update(Msg::Changed);
    engine.answer_all(app, |_| Ok(())).unwrap();
}

#[test]
fn a_file_changed_on_disk_shows_without_a_key() {
    let (_world, mut mini, _laptop) = World::new(&[(".zshrc", "export EDITOR=vim\n")]);
    let home = mini.env().home.clone();
    let (mut app, mut engine) = screen(&mut mini);
    assert_eq!(app.len(Panel::Capture), 0);

    crate::world::write(&home.join(".zshrc"), "export EDITOR=hx\n");
    changed(&mut app, &mut engine);

    assert_eq!(app.len(Panel::Capture), 1);
    assert!(engine.take_read(), "the watch plan is made again");
}

#[test]
fn an_open_plan_stays_as_shown_and_the_panels_catch_up_when_it_closes() {
    let (_world, mut mini, _laptop) = World::new(&[
        (".gitconfig", "[user]\n"),
        (".zshrc", "export EDITOR=vim\n"),
    ]);
    set_live(&mini, ".zshrc", "export EDITOR=hx\n");
    let home = mini.env().home.clone();
    let (mut app, mut engine) = screen(&mut mini);
    crate::world::keys(&mut app, &mut engine, "c");
    let shown = plan(&app).clone();

    crate::world::write(&home.join(".gitconfig"), "[user]\n\tname = Mini\n");
    changed(&mut app, &mut engine);
    assert_eq!(plan(&app), &shown);
    assert_eq!(app.len(Panel::Capture), 1);

    crate::world::keys(&mut app, &mut engine, "⎋");
    assert_eq!(app.len(Panel::Capture), 2);
}
