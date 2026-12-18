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

#[test]
fn a_manifest_broken_by_hand_says_what_is_wrong_in_a_box() {
    let (_world, mut mini, _laptop) = World::new(&[(".zshrc", "export EDITOR=vim\n")]);
    let manifest = mini.repo().join("dotlens.toml");
    let home = mini.env().home.display().to_string();
    let (mut app, mut engine) = screen(&mut mini);

    crate::world::write(
        &manifest,
        "version = 1\n[[entry]]\nprofile = \"work\"\ntarget = \"~/.zshrc\"\n",
    );
    crate::world::keys(&mut app, &mut engine, "R");

    assert_eq!(plan(&app).title, "Error");
    let text = super::tests::plan_text(&app);
    assert!(text.starts_with("Reading the repo again failed."), "{text}");
    assert!(text.contains("~/dotfiles/dotlens.toml"), "{text}");
    assert!(!text.contains(&home), "home as ~: {text}");
}

#[test]
fn a_change_to_the_manifest_made_elsewhere_shows_on_refresh() {
    let (_world, mut mini, _laptop) = World::new(&[(".zshrc", "export EDITOR=vim\n")]);
    let home = mini.env().home.clone();
    crate::world::write(&home.join(".aliases"), "alias g=git\n");
    let manifest = mini.repo().join("dotlens.toml");
    let (mut app, mut engine) = screen(&mut mini);
    assert_eq!(app.len(Panel::Capture), 0);

    // As `dotlens track ~/.aliases` in another terminal would, short of the commit.
    let text = std::fs::read_to_string(&manifest).unwrap();
    let text = format!("{text}\n[[entry]]\nprofile = \"base\"\ntarget = \"~/.aliases\"\n");
    crate::world::write(&manifest, &text);
    changed(&mut app, &mut engine);

    assert_eq!(app.len(Panel::Capture), 1);
}
