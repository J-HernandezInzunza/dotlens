//! What Tracked says about paths that can't be compared, word for word, against real data repos.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

use dotlens_core::Context;

use crate::app::{App, Panel, PanelRow};
use crate::world::{World, keys, screen, write};

fn home() -> (World, Context) {
    let (world, mini, _laptop) = World::tracking(
        &[
            (".zshrc", "a\n"),
            (".config/app/ok", "x\n"),
            (".config/app/token", "x\n"),
            (".config/app/private/key", "x\n"),
            (".config/app/themes/dark", "x\n"),
            (".config/app/my themes/dark", "x\n"),
        ],
        &[".zshrc", ".config/app"],
    );
    (world, mini)
}

/// The row for `path`, then its pane, as they read.
fn says(app: &mut App, path: &str) -> Vec<String> {
    let lines = app.lines(Panel::Tracked);
    let at = lines
        .iter()
        .position(|line| matches!(line, PanelRow::CantCompare(cant) if cant.path == path))
        .unwrap_or_else(|| panic!("{path} isn't listed: {lines:?}"));
    let row = crate::ui::line_text(app, Panel::Tracked, &lines[at]);
    let row = format!("{} · {}", row.name(), row.note);
    app.focus = Panel::Tracked;
    app.selected[Panel::Tracked.index()] = at;
    let (title, lines) = crate::pane::lines(app, 200);
    assert_eq!(title.trim(), row, "the pane's title is the row");
    std::iter::once(row)
        .chain(lines.iter().map(|line| line.to_string()))
        .filter(|line| !line.is_empty())
        .collect()
}

struct Closed(std::path::PathBuf);

impl Closed {
    fn new(ctx: &Context, relative: &str) -> Closed {
        let path = ctx.env().home.join(relative);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        Closed(path)
    }
}

impl Drop for Closed {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

#[test]
fn a_file_or_a_folder_that_cant_be_read_here() {
    let (_world, mut mini) = home();
    let _closed = [".config/app/token", ".config/app/private"].map(|p| Closed::new(&mini, p));

    let (mut app, _engine) = screen(&mut mini);

    assert_eq!(
        says(&mut app, "~/.config/app/token"),
        [
            "~/.config/app/token · can't read",
            "Can't read this file: permission denied.",
            "dotlens skips it until it can.",
        ]
    );
    assert_eq!(
        says(&mut app, "~/.config/app/private"),
        [
            "~/.config/app/private/ · can't open",
            "Can't open this folder: permission denied.",
            "Its files aren't compared until it can be opened.",
        ]
    );
}

#[test]
fn a_copy_in_the_data_repo_that_cant_be_read() {
    let (_world, mut mini) = home();
    let copy = mini.repo().join("base/.config/app/token");
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o000)).unwrap();

    let (mut app, _engine) = screen(&mut mini);

    assert_eq!(
        says(&mut app, "~/.config/app/token"),
        [
            "~/.config/app/token · can't read",
            "Can't read the data repo's copy: permission denied.",
            "dotlens skips it until it can.",
        ]
    );
}

#[test]
fn a_change_in_the_data_repo_nobody_committed() {
    let (_world, mut mini) = home();
    write(&mini.repo().join("base/.zshrc"), "by hand\n");
    let repo = mini.config().repo.clone();

    let (mut app, _engine) = screen(&mut mini);

    assert_eq!(
        says(&mut app, "~/.zshrc"),
        [
            "~/.zshrc · uncommitted in the repo".to_string(),
            "The data repo has changes to this file that aren't committed.".into(),
            format!(
                "Commit or discard them with git, in {}.",
                String::from(repo)
            ),
        ]
    );
}

#[test]
fn a_folder_that_became_a_link_here() {
    let (_world, mut mini) = home();
    let home = mini.env().home.clone();
    for (k, folder) in [".config/app/themes", ".config/app/my themes"]
        .iter()
        .enumerate()
    {
        fs::rename(home.join(folder), home.join(format!("moved-{k}"))).unwrap();
        symlink(home.join(format!("moved-{k}")), home.join(folder)).unwrap();
    }

    let (mut app, _engine) = screen(&mut mini);

    assert_eq!(
        says(&mut app, "~/.config/app/themes"),
        [
            "~/.config/app/themes/ · link here",
            "This folder is a link here, and a folder in the data repo.",
            "Put a folder back, or run dotlens ignore ~/.config/app/themes to stop syncing it on every machine.",
        ]
    );
    let quoted = says(&mut app, "~/.config/app/my themes").remove(2);
    assert!(
        quoted.contains("dotlens ignore '~/.config/app/my themes' to"),
        "{quoted}"
    );
}

#[test]
fn they_come_first_and_go_once_they_can_be_compared() {
    let (_world, mut mini) = home();
    let closed = Closed::new(&mini, ".config/app/token");
    let (mut app, mut engine) = screen(&mut mini);
    assert!(matches!(
        app.lines(Panel::Tracked)[0],
        PanelRow::CantCompare(_)
    ));

    drop(closed);
    keys(&mut app, &mut engine, "R");

    let lines = app.lines(Panel::Tracked);
    assert!(
        !lines
            .iter()
            .any(|line| matches!(line, PanelRow::CantCompare(_))),
        "{lines:?}"
    );
}
