//! Push and pull from the screen, against a bare repo standing in for the remote.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use dotlens_core::Context;

use super::tests::{confirm, notice, plan, plan_text};
use crate::app::{NoticeKind, Panel};
use crate::dialog::Dialog;
use crate::world::{self, World, keys, screen, set_live};

/// mini and laptop in sync on ~/.zshrc and ~/.gitconfig.
fn synced() -> (World, Context, Context) {
    World::new(&[
        (".gitconfig", "[user]\n\tname = Mini\n"),
        (".zshrc", "export EDITOR=vim\n"),
    ])
}

/// mini captured a change to ~/.zshrc and hasn't pushed it.
fn one_to_push() -> (World, Context, Context) {
    let (world, mut mini, laptop) = synced();
    set_live(&mini, ".zshrc", "export EDITOR=hx\n");
    world::capture_all(&mut mini);
    (world, mini, laptop)
}

/// laptop changed ~/.zshrc and pushed it.
fn one_to_pull() -> (World, Context, Context) {
    let (world, mini, mut laptop) = synced();
    set_live(&laptop, ".zshrc", "export EDITOR=nvim\n");
    world::capture_all(&mut laptop);
    world::push(&laptop);
    (world, mini, laptop)
}

fn hub_subjects(world: &World) -> Vec<String> {
    world
        .git_at(&world.path("hub.git"), &["log", "--format=%s", "main"])
        .lines()
        .map(String::from)
        .collect()
}

#[test]
fn shift_p_shows_what_a_push_sends_then_pushes_it() {
    let (world, mut mini, _laptop) = one_to_push();
    let mini_repo = &mini.repo().to_path_buf();
    let (mut app, mut engine) = screen(&mut mini);

    keys(&mut app, &mut engine, "P");

    assert_eq!(plan(&app).title, "Push");
    assert_eq!(confirm(&app), Some(("push 1 commit", false)));
    // Commit ids differ run to run (the committer date is the wall clock's).
    let head = world.git_at(mini_repo, &["rev-parse", "--short=7", "HEAD"]);
    insta::assert_snapshot!(plan_text(&app).replace(head.trim(), "<commit>"));

    keys(&mut app, &mut engine, "⏎");
    assert_eq!(
        notice(&app),
        (NoticeKind::Done, "Pushed 1 commit to origin/main.".into())
    );
    assert_eq!(app.dialog, None);
    assert_eq!(app.data.upstream.map(|up| up.ahead), Some(0));
    assert_eq!(hub_subjects(&world)[0], "Capture `~/.zshrc` from mini");
}

#[test]
fn nothing_to_push_says_so_without_a_dialog() {
    let (_world, mut mini, _laptop) = synced();
    let (mut app, mut engine) = screen(&mut mini);

    keys(&mut app, &mut engine, "P");

    assert_eq!(app.dialog, None);
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Info,
            "Nothing to push: origin/main has every commit.".into()
        )
    );
}

#[test]
fn a_first_push_says_the_remote_should_be_private() {
    let (world, mut mini, _laptop) = one_to_push();
    world.git_at(mini.repo(), &["branch", "-q", "--unset-upstream"]);
    let (mut app, mut engine) = screen(&mut mini);

    keys(&mut app, &mut engine, "P");

    let text = plan_text(&app);
    assert!(
        text.contains("This is the first push to origin. Your config will be stored there:"),
        "{text}"
    );
    assert_eq!(confirm(&app), Some(("push 1 commit", false)));
}

#[test]
fn a_secret_in_an_outgoing_commit_blocks_the_push_and_says_how_to_allow_it() {
    let (world, mut mini, _laptop) = synced();
    // Committed by hand, past capture's own scan.
    let token = format!("ghp_{}", "a1B2".repeat(9));
    world::write(
        &mini.repo().join("base/.zshrc"),
        &format!("export GH_TOKEN={token}\n"),
    );
    world.git_at(mini.repo(), &["commit", "-qam", "Add a token"]);
    let before = hub_subjects(&world);
    let (mut app, mut engine) = screen(&mut mini);

    keys(&mut app, &mut engine, "P");

    assert_eq!(plan(&app).title, "Push");
    assert_eq!(confirm(&app), None);
    let text = plan_text(&app);
    assert!(
        text.contains("Secrets in lines these commits add:"),
        "{text}"
    );
    assert!(text.contains("~/.zshrc, line 1 (github-token):"), "{text}");
    assert!(text.contains("[[secrets.allow]]"), "{text}");
    assert!(!text.contains(&token), "the secret is masked: {text}");

    keys(&mut app, &mut engine, "⏎");
    assert_eq!(hub_subjects(&world), before, "nothing pushed");
}

#[test]
fn a_push_behind_the_remote_offers_to_go_after_it_then_pushes() {
    let (world, mut mini, mut laptop) = one_to_push();
    set_live(&laptop, ".gitconfig", "[user]\n\tname = Laptop\n");
    world::capture_all(&mut laptop);
    world::push(&laptop);
    let (mut app, mut engine) = screen(&mut mini);

    keys(&mut app, &mut engine, "P");

    assert_eq!(app.data.upstream.map(|up| up.behind), Some(1), "fetched");
    assert_eq!(
        confirm(&app),
        Some(("put mini's 1 commit after laptop's", false))
    );
    let text = plan_text(&app);
    assert!(
        text.contains("origin/main has 1 commit this machine doesn't: laptop's, coming in first."),
        "{text}"
    );
    assert!(
        text.contains("Capture `~/.gitconfig` from laptop"),
        "{text}"
    );

    // The rebase, then the push plan again, now with nothing behind.
    keys(&mut app, &mut engine, "⏎");
    assert_eq!(plan(&app).title, "Push");
    assert_eq!(confirm(&app), Some(("push 1 commit", false)));
    keys(&mut app, &mut engine, "⏎");
    assert_eq!(
        hub_subjects(&world)[..2],
        [
            "Capture `~/.zshrc` from mini",
            "Capture `~/.gitconfig` from laptop"
        ]
    );
}

#[test]
fn p_pulls_and_says_what_now_waits() {
    let (_world, mut mini, _laptop) = one_to_pull();
    let (mut app, mut engine) = screen(&mut mini);
    assert_eq!(app.len(Panel::Apply), 0);

    keys(&mut app, &mut engine, "p");

    assert_eq!(app.dialog, None);
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Done,
            "Pulled 1 commit from laptop. 1 file to apply.".into()
        )
    );
    assert_eq!(app.len(Panel::Apply), 1);
    assert_eq!(app.focus, Panel::Apply);
}

#[test]
fn p_when_up_to_date_says_so() {
    let (_world, mut mini, _laptop) = synced();
    let (mut app, mut engine) = screen(&mut mini);

    keys(&mut app, &mut engine, "p");

    assert_eq!(
        notice(&app),
        (NoticeKind::Info, "Already up to date.".into())
    );
}

#[test]
fn a_pull_that_cant_save_its_records_warns_beside_what_came_in() {
    let (_world, mut mini, _laptop) = one_to_pull();
    set_live(&mini, ".zshrc", "export EDITOR=nvim\n");
    let folder = mini.env().state_dir.clone();
    let chmod = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
    let (mut app, mut engine) = screen(&mut mini);

    chmod(0o555);
    keys(&mut app, &mut engine, "p");
    chmod(0o755);

    let shown = app.notice.clone().unwrap();
    assert_eq!(shown.text, "Pulled 1 commit from laptop.");
    let warning = shown.warning.unwrap();
    assert!(
        warning.starts_with("Couldn't record which files already match. Can't write `~/"),
        "{warning}"
    );
}

#[test]
fn p_on_a_branch_never_pushed_says_to_push_first() {
    let (world, mut mini, _laptop) = synced();
    world.git_at(mini.repo(), &["branch", "-q", "--unset-upstream"]);
    let (mut app, mut engine) = screen(&mut mini);

    keys(&mut app, &mut engine, "p");

    assert_eq!(
        notice(&app),
        (
            NoticeKind::Info,
            "Nothing to pull yet: this data repo hasn't been pushed. P pushes it.".into()
        )
    );
}

#[test]
fn a_diverged_pull_offers_to_put_this_machines_commits_after_the_remotes() {
    let (world, mut mini, laptop) = one_to_pull();
    // Commit ids differ run to run (the committer date is the wall clock's).
    let theirs = world.git_at(laptop.repo(), &["rev-parse", "--short=7", "HEAD"]);
    set_live(&mini, ".gitconfig", "[user]\n\tname = Mini Me\n");
    world::capture_all(&mut mini);
    let (mut app, mut engine) = screen(&mut mini);

    keys(&mut app, &mut engine, "p");

    assert_eq!(plan(&app).title, "Pull");
    assert_eq!(
        confirm(&app),
        Some(("put mini's 1 commit after laptop's", false))
    );
    insta::assert_snapshot!(plan_text(&app).replace(theirs.trim(), "<commit>"));
    // The pull fetched: the header counts what's on the remote now.
    let upstream = app.data.upstream.map(|up| (up.ahead, up.behind));
    assert_eq!(upstream, Some((1, 1)));

    keys(&mut app, &mut engine, "⏎");
    assert_eq!(app.dialog, None);
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Done,
            "Pulled 1 commit from laptop, with mini's 1 after it. 1 file to apply.".into()
        )
    );
    let upstream = app.data.upstream.map(|up| (up.ahead, up.behind));
    assert_eq!(upstream, Some((1, 0)));
}

#[test]
fn a_rebase_that_conflicts_changes_nothing_and_says_the_way_through() {
    let (world, mut mini, _laptop) = one_to_pull();
    set_live(&mini, ".zshrc", "export EDITOR=micro\n");
    world::capture_all(&mut mini);
    let head = world.git_at(mini.repo(), &["rev-parse", "HEAD"]);
    let repo = mini.repo().to_path_buf();
    let (mut app, mut engine) = screen(&mut mini);

    keys(&mut app, &mut engine, "p⏎");

    assert_eq!(plan(&app).title, "Error");
    let text = plan_text(&app).replace('\n', " ");
    assert!(text.contains("Both machines changed base/.zshrc"), "{text}");
    assert!(text.contains("nothing changed"), "{text}");
    assert_eq!(world.git_at(&repo, &["rev-parse", "HEAD"]), head);
}

#[test]
fn push_and_pull_work_from_the_tree_and_return_to_it() {
    let (_world, mut mini, _laptop) = one_to_push();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "+");

    keys(&mut app, &mut engine, "P");
    assert!(matches!(app.dialog, Some(Dialog::Plan(_))));
    keys(&mut app, &mut engine, "⏎");
    assert_eq!(notice(&app).0, NoticeKind::Done);
    assert!(app.tree.is_some(), "back in the tree");
    assert_eq!(app.dialog, None);

    keys(&mut app, &mut engine, "p");
    assert_eq!(
        notice(&app),
        (NoticeKind::Info, "Already up to date.".into())
    );
    assert!(app.tree.is_some());
}

#[test]
fn a_fetch_keeps_unsaved_choices_in_the_tree() {
    let (_world, mut mini, _laptop) = one_to_push();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "+P⏎");
    assert_eq!(notice(&app).0, NoticeKind::Done, "pushed");

    // The first row (a tracked file) chosen to stop tracking, then a pull that reads again.
    keys(&mut app, &mut engine, "␣");
    assert_eq!(app.tree.as_ref().unwrap().marks.len(), 1);
    keys(&mut app, &mut engine, "p");

    assert_eq!(app.tree.as_ref().unwrap().marks.len(), 1);
}

#[test]
fn a_push_with_no_remote_says_how_to_add_one() {
    let (world, mut mini, _laptop) = one_to_push();
    world.git_at(mini.repo(), &["remote", "remove", "origin"]);
    let (mut app, mut engine) = screen(&mut mini);

    keys(&mut app, &mut engine, "P");

    // Longer than the notice line: a box.
    assert_eq!(plan(&app).title, "Error");
    let text = plan_text(&app).replace('\n', " ");
    assert!(
        text.contains("The data repo has no remote to push to; add one with `git -C ~/dotfiles remote add origin <url>`."),
        "{text}"
    );
}

#[test]
fn a_pull_that_brings_a_conflict_says_so_briefly() {
    let (_world, mut mini, _laptop) = one_to_pull();
    // Changed here, not captured: laptop's change to the same file makes it a conflict.
    set_live(&mini, ".zshrc", "export EDITOR=micro\n");
    let (mut app, mut engine) = screen(&mut mini);

    keys(&mut app, &mut engine, "p");

    assert_eq!(
        notice(&app),
        (
            NoticeKind::Done,
            "Pulled 1 commit from laptop. 1 in Conflicts.".into()
        )
    );
}

#[test]
fn opening_the_view_checks_the_remote_in_the_background() {
    let (_world, mut mini, _laptop) = one_to_pull();
    let (mut app, mut engine) = screen(&mut mini);
    assert_eq!(
        app.data.upstream.map(|up| up.behind),
        Some(0),
        "as of the last fetch"
    );

    app.fetch();
    engine.answer_all(&mut app, |_| Ok(())).unwrap();
    assert!(app.fetching);
    let msg = engine.wait_fetch().expect("a fetch was started");
    app.update(msg);

    assert!(!app.fetching);
    assert_eq!(app.data.upstream.map(|up| up.behind), Some(1));
}

#[test]
fn with_nothing_pushed_yet_there_is_nothing_to_check() {
    let (world, mut mini, _laptop) = synced();
    world.git_at(mini.repo(), &["branch", "-q", "--unset-upstream"]);
    let (mut app, mut engine) = screen(&mut mini);

    app.fetch();
    engine.answer_all(&mut app, |_| Ok(())).unwrap();

    assert!(!app.fetching);
    assert!(engine.wait_fetch().is_none());
    assert_eq!(app.notice, None);
}

#[test]
fn a_push_while_the_remote_is_checked_waits_for_the_check() {
    let (_world, mut mini, _laptop) = one_to_push();
    let (mut app, mut engine) = screen(&mut mini);
    app.fetch();
    engine.answer_all(&mut app, |_| Ok(())).unwrap();
    assert!(app.fetching);

    keys(&mut app, &mut engine, "P");

    assert!(!app.fetching, "the check finished first");
    assert_eq!(plan(&app).title, "Push");
    assert!(engine.wait_fetch().is_none());
}
