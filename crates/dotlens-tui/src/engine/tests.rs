//! Key sequences against real data repos: what each write does to the files, the repo and the
//! screen.

use dotlens_core::{Context, MergeTool};
use ratatui::crossterm::event::KeyCode;

use super::Handover;
use crate::app::{App, Msg, NoticeKind, Panel};
use crate::dialog::{self, Dialog};
use crate::world::{self, World, keys, live, screen, set_live, snapshot};

const MINI_ZSHRC: &str = "export EDITOR=vim\n";
const LAPTOP_ZSHRC: &str = "export EDITOR=nvim\n";

/// mini changed ~/.gitconfig; laptop changed ~/.aliases and ~/.zshrc and deleted ~/.npmrc, then
/// pushed, and mini pulled. mini's Capture: ~/.gitconfig. Its Apply, in path order:
/// ~/.aliases, ~/.npmrc (deleted on laptop), ~/.zshrc.
fn scenario() -> (World, Context, Context) {
    let (world, mut mini, mut laptop) = World::new(&[
        (".aliases", "alias g=git\n"),
        (".gitconfig", "[user]\n\tname = Mini\n"),
        (".npmrc", "fund=false\n"),
        (".zshrc", MINI_ZSHRC),
    ]);
    set_live(&laptop, ".aliases", "alias g='git status'\n");
    set_live(&laptop, ".zshrc", LAPTOP_ZSHRC);
    world::remove_live(&laptop, ".npmrc");
    world::capture_all(&mut laptop);
    world::push(&laptop);
    world::pull(&mut mini);
    set_live(&mini, ".gitconfig", "[user]\n\tname = Mini Me\n");
    (world, mini, laptop)
}

pub(super) fn plan(app: &App) -> &dialog::Plan {
    match &app.dialog {
        Some(Dialog::Plan(plan)) => plan,
        other => panic!("no plan open: {other:?}"),
    }
}

/// The plan's text at the width a 100-column screen gives it.
pub(super) fn plan_text(app: &App) -> String {
    let place = dialog::place(app, app.area).unwrap();
    dialog::lines(app, place.body.width)
        .iter()
        .map(|line| line.to_string().trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn confirm(app: &App) -> Option<(&str, bool)> {
    plan(app)
        .confirm
        .as_ref()
        .map(|c| (c.label.as_str(), c.danger))
}

fn paths(app: &App, panel: Panel) -> Vec<String> {
    app.rows(panel)
        .iter()
        .map(|row| row.file.path.to_string())
        .collect()
}

pub(super) fn notice(app: &App) -> (NoticeKind, String) {
    let notice = app.notice.as_ref().expect("a notice");
    (notice.kind, notice.text.clone())
}

#[test]
fn c_captures_the_selected_file_after_showing_the_plan() {
    let (world, mut mini, _laptop) = scenario();
    let (mut app, mut engine) = screen(&mut mini);
    assert_eq!(app.focus, Panel::Capture);
    keys(&mut app, &mut engine, "c");
    assert_eq!(plan(&app).title, "Capture");
    assert_eq!(confirm(&app), Some(("capture 1 file", false)));
    insta::assert_snapshot!(plan_text(&app));

    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    assert!(app.dialog.is_none());
    assert_eq!(
        snapshot(&mini, ".gitconfig").as_deref(),
        Some("[user]\n\tname = Mini Me\n")
    );
    assert_eq!(world.subjects(&mini)[0], "Capture `~/.gitconfig` from mini");
    assert_eq!(notice(&app), (NoticeKind::Done, "Captured 1 file.".into()));
    assert!(paths(&app, Panel::Capture).is_empty());
    assert_eq!(
        app.focus,
        Panel::Apply,
        "focus moves on from an empty panel"
    );
}

#[test]
fn esc_on_a_plan_writes_nothing() {
    let (world, mut mini, _laptop) = scenario();
    let before = world.subjects(&mini);
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "c⎋");
    drop(engine);
    assert!(app.dialog.is_none());
    assert_eq!(world.subjects(&mini), before);
    assert_eq!(paths(&app, Panel::Capture), ["~/.gitconfig"]);
}

#[test]
fn space_marks_a_row_and_shift_a_marks_all_or_none() {
    let (_world, mut mini, _laptop) = scenario();
    let (mut app, mut engine) = screen(&mut mini);
    let marked = |app: &App| -> Vec<String> {
        app.marked[Panel::Apply.index()]
            .iter()
            .map(|path| path.to_string())
            .collect()
    };
    keys(&mut app, &mut engine, "2␣");
    assert_eq!(marked(&app), ["~/.aliases"]);
    assert_eq!(app.selected[1], 0, "space doesn't move the cursor");
    keys(&mut app, &mut engine, "␣");
    assert!(marked(&app).is_empty(), "again unmarks");
    keys(&mut app, &mut engine, "A");
    assert_eq!(marked(&app), ["~/.aliases", "~/.npmrc", "~/.zshrc"]);
    keys(&mut app, &mut engine, "A");
    assert!(marked(&app).is_empty(), "A with everything marked clears");
    keys(&mut app, &mut engine, "␣j␣");
    assert_eq!(marked(&app), ["~/.aliases", "~/.npmrc"]);
    keys(&mut app, &mut engine, "⎋");
    assert!(marked(&app).is_empty(), "esc clears the marks");
}

#[test]
fn a_applies_the_marked_files_and_a_deletion_says_so_in_red() {
    let (_world, mut mini, _laptop) = scenario();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "2Aa");
    assert_eq!(plan(&app).title, "Apply");
    assert_eq!(confirm(&app), Some(("apply 2 · delete 1", true)));
    insta::assert_snapshot!(plan_text(&app));

    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    assert_eq!(live(&mini, ".zshrc").as_deref(), Some(LAPTOP_ZSHRC));
    assert_eq!(
        live(&mini, ".aliases").as_deref(),
        Some("alias g='git status'\n")
    );
    assert_eq!(live(&mini, ".npmrc"), None);
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Done,
            "Applied 2 files and deleted 1. Backup from today 05:46; u to undo.".into()
        )
    );
    assert!(paths(&app, Panel::Apply).is_empty());
    assert!(app.marked[Panel::Apply.index()].is_empty());
    assert_eq!(
        app.focus,
        Panel::Capture,
        "focus moves on from an empty panel"
    );
}

#[test]
fn deleting_one_file_names_it_on_the_confirm_key() {
    let (_world, mut mini, _laptop) = scenario();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "2ja");
    assert_eq!(confirm(&app), Some(("delete ~/.npmrc", true)));
    keys(&mut app, &mut engine, "⏎");
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Done,
            "Deleted 1 file. Backup from today 05:46; u to undo.".into()
        )
    );
}

#[test]
fn after_an_apply_the_cursor_never_lands_on_a_deletion() {
    let (_world, mut mini, _laptop) = scenario();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "2a");
    assert_eq!(confirm(&app), Some(("apply 1 file", false)));
    keys(&mut app, &mut engine, "⏎");
    assert_eq!(paths(&app, Panel::Apply), ["~/.npmrc", "~/.zshrc"]);
    assert_eq!(app.focus, Panel::Apply);
    assert_eq!(
        app.selected[1], 1,
        "the row after the restored one is a deletion: the cursor goes to ~/.zshrc"
    );
}

#[test]
fn c_in_apply_keeps_this_machines_version() {
    let (world, mut mini, _laptop) = scenario();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "2jjc");
    assert_eq!(plan(&app).title, "Keep mini's");
    assert_eq!(confirm(&app), Some(("keep mini's for 1 file", false)));
    insta::assert_snapshot!(plan_text(&app));

    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    assert_eq!(live(&mini, ".zshrc").as_deref(), Some(MINI_ZSHRC));
    assert_eq!(snapshot(&mini, ".zshrc").as_deref(), Some(MINI_ZSHRC));
    assert_eq!(
        world.subjects(&mini)[0],
        "Keep mini's version of `~/.zshrc`"
    );
    assert_eq!(
        notice(&app),
        (NoticeKind::Done, "Kept mini's version of ~/.zshrc.".into())
    );
    assert_eq!(paths(&app, Panel::Apply), ["~/.aliases", "~/.npmrc"]);
}

#[test]
fn keeping_mine_over_a_file_new_elsewhere_removes_it_from_the_repo_in_red() {
    let (_world, mut mini, mut laptop) = scenario();
    set_live(&laptop, ".vimrc", "set number\n");
    laptop
        .track(
            &world::home_path(".vimrc"),
            &"base".to_string().try_into().unwrap(),
        )
        .unwrap();
    world::capture_all(&mut laptop);
    world::push(&laptop);
    world::pull(&mut mini);
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "2");
    assert_eq!(
        paths(&app, Panel::Apply),
        ["~/.aliases", "~/.npmrc", "~/.vimrc", "~/.zshrc"]
    );
    keys(&mut app, &mut engine, "jjc");
    assert_eq!(
        confirm(&app),
        Some(("keep mini's · removes 1 from the data repo", true))
    );
    let text = plan_text(&app);
    assert!(
        text.contains("~/.vimrc  new on laptop; removes it from the data repo"),
        "{text}"
    );
    assert!(
        text.contains(
            "Nothing here changes. laptop deletes it on its next apply, as deleted on mini."
        ),
        "{text}"
    );
    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    assert_eq!(snapshot(&mini, ".vimrc"), None);
    assert_eq!(live(&mini, ".vimrc"), None, "nothing here changes");
}

#[test]
fn a_capture_that_leaves_everything_out_has_nothing_to_confirm() {
    let (_world, mut mini, _laptop) = scenario();
    let token = format!(
        "ghp_{}",
        "a1B2c3D4e5".repeat(4).chars().take(36).collect::<String>()
    );
    set_live(
        &mini,
        ".gitconfig",
        &format!("[user]\n\tname = Mini\n[github]\n\ttoken = {token}\n"),
    );
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "c");
    assert_eq!(confirm(&app), None);
    assert!(plan_text(&app).contains("Left out:"), "{}", plan_text(&app));
    // Where to allow it, as the help names the data repo.
    assert!(
        plan_text(&app).contains("If it isn't one, allow it in ~/dotfiles/dotlens.toml:"),
        "{}",
        plan_text(&app)
    );
    // The allow snippet is for copying: at 100 columns no line of it is cut.
    let place = dialog::place(&app, app.area).unwrap();
    let widest = dialog::lines(&app, place.body.width)
        .iter()
        .map(|line| line.width())
        .max()
        .unwrap();
    assert!(
        widest <= place.body.width as usize,
        "{widest} > {}",
        place.body.width
    );
    keys(&mut app, &mut engine, "⏎");
    assert!(app.dialog.is_some(), "enter has nothing to do");
}

#[test]
fn a_capture_that_leaves_a_file_out_says_so_once_its_done() {
    let (_world, mut mini, _laptop) = World::new(&[(".gitconfig", "[user]\n"), (".zshrc", "a\n")]);
    set_live(&mini, ".zshrc", "b\n");
    let token = format!("ghp_{}", "a1B2".repeat(9));
    set_live(&mini, ".gitconfig", &format!("token = {token}\n"));
    let (mut app, mut engine) = screen(&mut mini);

    keys(&mut app, &mut engine, "Ac⏎");

    assert_eq!(notice(&app), (NoticeKind::Done, "Captured 1 file.".into()));
    let warning = app.notice.as_ref().unwrap().warning.as_deref();
    assert_eq!(warning, Some("1 left out (secret)"));
    assert_eq!(paths(&app, Panel::Capture), ["~/.gitconfig"]);
}

#[test]
fn a_failed_apply_says_why_and_shows_the_repo_as_it_is() {
    let (world, mut mini, _laptop) = scenario();
    let repo = mini.repo().to_path_buf();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "c");
    // Something else commits while the plan is open: the plan no longer holds.
    world.git_at(&repo, &["commit", "-q", "--allow-empty", "-m", "elsewhere"]);
    keys(&mut app, &mut engine, "⏎");
    let (kind, text) = notice(&app);
    assert_eq!(kind, NoticeKind::Error);
    assert!(text.contains("since the plan was made"), "{text}");
    assert!(app.dialog.is_none());
    assert_eq!(
        paths(&app, Panel::Capture),
        ["~/.gitconfig"],
        "nothing captured"
    );
}

#[test]
fn a_in_capture_and_c_with_nothing_selected_do_nothing() {
    let (_world, mut mini, _laptop) = scenario();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "a");
    assert!(app.dialog.is_none());
    keys(&mut app, &mut engine, "3c");
    assert!(app.dialog.is_none(), "Conflicts is empty");
}

/// Both machines changed ~/.zshrc since they last agreed on "one\ntwo\nthree\n"; laptop pushed
/// and mini pulled.
fn conflict(mini_text: &str, laptop_text: &str) -> (World, Context, Context) {
    let (world, mut mini, mut laptop) = World::new(&[(".zshrc", "one\ntwo\nthree\n")]);
    set_live(&laptop, ".zshrc", laptop_text);
    world::capture_all(&mut laptop);
    world::push(&laptop);
    world::pull(&mut mini);
    set_live(&mini, ".zshrc", mini_text);
    (world, mini, laptop)
}

const CLEAN_MINI: &str = "one-mini\ntwo\nthree\n";
const CLEAN_LAPTOP: &str = "one\ntwo\nthree-laptop\n";

#[test]
fn conflict_hints_name_both_machines() {
    let (_world, mut mini, _laptop) = conflict(CLEAN_MINI, CLEAN_LAPTOP);
    let (app, _engine) = screen(&mut mini);
    assert_eq!(app.focus, Panel::Conflicts);
    assert_eq!(
        crate::app::tests::hints(&app),
        [
            ("c", "keep mini's"),
            ("a", "apply laptop's"),
            ("m", "merge both"),
            ("enter", "view diff")
        ]
    );
}

#[test]
fn c_on_a_conflict_keeps_this_machines_version() {
    let (_world, mut mini, _laptop) = conflict(CLEAN_MINI, CLEAN_LAPTOP);
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "c");
    assert_eq!(plan(&app).title, "Keep mini's");
    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    assert_eq!(snapshot(&mini, ".zshrc").as_deref(), Some(CLEAN_MINI));
    assert_eq!(live(&mini, ".zshrc").as_deref(), Some(CLEAN_MINI));
    assert!(paths(&app, Panel::Conflicts).is_empty());
}

#[test]
fn a_on_a_conflict_takes_the_other_machines_version() {
    let (_world, mut mini, _laptop) = conflict(CLEAN_MINI, CLEAN_LAPTOP);
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "a");
    assert_eq!(plan(&app).title, "Apply");
    assert_eq!(confirm(&app), Some(("apply 1 file", false)));
    assert!(
        plan_text(&app).contains("~/.zshrc  takes laptop's version"),
        "{}",
        plan_text(&app)
    );
    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    assert_eq!(live(&mini, ".zshrc").as_deref(), Some(CLEAN_LAPTOP));
    assert!(paths(&app, Panel::Conflicts).is_empty());
}

#[test]
fn m_on_a_merge_git_can_do_shows_the_merge_plan_straight_away() {
    let (world, mut mini, _laptop) = conflict(CLEAN_MINI, CLEAN_LAPTOP);
    let (mut app, mut engine) = screen(&mut mini);
    engine.tool = MergeTool::Command("exit 1".into());
    keys(&mut app, &mut engine, "m");
    assert_eq!(plan(&app).title, "Merge ~/.zshrc");
    assert_eq!(confirm(&app), Some(("write here and capture", false)));
    insta::assert_snapshot!(plan_text(&app));

    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    let merged = "one-mini\ntwo\nthree-laptop\n";
    assert_eq!(live(&mini, ".zshrc").as_deref(), Some(merged));
    assert_eq!(snapshot(&mini, ".zshrc").as_deref(), Some(merged));
    assert!(world.subjects(&mini)[0].starts_with("Merge `~/.zshrc` on mini"));
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Done,
            "Merged ~/.zshrc and captured it. Backup from today 05:46; u to undo.".into()
        )
    );
    assert!(paths(&app, Panel::Conflicts).is_empty());
}

#[test]
fn m_asks_before_opening_the_merge_tool_then_shows_its_result() {
    let (_world, mut mini, _laptop) = conflict("mine\n", "theirs\n");
    let (mut app, mut engine) = screen(&mut mini);
    engine.tool = MergeTool::Command(r#"printf 'resolved\n' > "$MERGED""#.into());
    keys(&mut app, &mut engine, "m");
    assert_eq!(plan(&app).title, "Merge ~/.zshrc");
    assert_eq!(confirm(&app), Some(("open the merge tool", false)));
    let ask = plan_text(&app);
    assert!(
        ask.contains("git couldn't merge ~/.zshrc on its own"),
        "{ask}"
    );
    assert!(
        ask.contains("Nothing is written until you confirm the result."),
        "{ask}"
    );

    keys(&mut app, &mut engine, "⏎");
    assert_eq!(confirm(&app), Some(("write here and capture", false)));
    assert!(plan_text(&app).contains("+resolved"), "{}", plan_text(&app));
    assert_eq!(notice(&app).0, NoticeKind::Info);

    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    assert_eq!(live(&mini, ".zshrc").as_deref(), Some("resolved\n"));
}

// A tool drawing over the screen, or a screen left off after it, leaves the terminal unusable.
#[test]
fn the_terminal_is_handed_to_the_merge_tool_and_taken_back_even_when_it_gives_up() {
    let (world, mut mini, _laptop) = conflict("mine\n", "theirs\n");
    let ran = world.path("tool-ran");
    let (mut app, mut engine) = screen(&mut mini);
    engine.tool = MergeTool::Command(format!("touch '{}'; false", ran.display()));
    keys(&mut app, &mut engine, "m");

    app.update(Msg::Key(KeyCode::Enter.into()));
    let mut handovers = Vec::new();
    engine
        .answer_all(&mut app, |handover| {
            handovers.push(match handover {
                Handover::Suspend { banner } => {
                    assert!(banner.contains("LOCAL = mini"), "{banner}");
                    ("suspend", ran.exists())
                }
                Handover::Resume => ("resume", ran.exists()),
            });
            Ok(())
        })
        .unwrap();

    assert_eq!(handovers, [("suspend", false), ("resume", true)]);
}

#[test]
fn a_merge_tool_that_gives_up_writes_nothing() {
    let (_world, mut mini, _laptop) = conflict("mine\n", "theirs\n");
    let (mut app, mut engine) = screen(&mut mini);
    engine.tool = MergeTool::Command("exit 1".into());
    keys(&mut app, &mut engine, "m⏎");
    assert!(app.dialog.is_none());
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Info,
            "The merge of ~/.zshrc wasn't finished; nothing written.".into()
        )
    );
    drop(engine);
    assert_eq!(live(&mini, ".zshrc").as_deref(), Some("mine\n"));
}

#[test]
fn esc_on_the_ask_opens_no_tool() {
    let (world, mut mini, _laptop) = conflict("mine\n", "theirs\n");
    let trace = world.path("tool-ran");
    let (mut app, mut engine) = screen(&mut mini);
    engine.tool = MergeTool::Command(format!("touch {}", trace.display()));
    keys(&mut app, &mut engine, "m⎋");
    assert!(app.dialog.is_none());
    assert!(!trace.exists());
}

/// The undo list's text, as the dialog shows it.
fn undo_list(app: &App) -> String {
    assert!(
        matches!(app.dialog, Some(Dialog::Undo { .. })),
        "{:?}",
        app.dialog
    );
    plan_text(app)
}

#[test]
fn u_with_no_backups_says_so() {
    let (_world, mut mini, _laptop) = scenario();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "u");
    assert!(app.dialog.is_none());
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Info,
            "No backups yet: an apply or merge makes one.".into()
        )
    );
}

#[test]
fn u_lists_backups_newest_first_then_puts_one_back() {
    let (_world, mut mini, _laptop) = scenario();
    let (mut app, mut engine) = screen(&mut mini);
    // Apply ~/.aliases, then ~/.zshrc (the cursor skips the deletion between them).
    keys(&mut app, &mut engine, "2a⏎a⏎");
    assert_eq!(paths(&app, Panel::Apply), ["~/.npmrc"]);

    keys(&mut app, &mut engine, "u");
    insta::assert_snapshot!(undo_list(&app));

    keys(&mut app, &mut engine, "j⏎");
    assert_eq!(plan(&app).title, "Undo an apply");
    assert_eq!(confirm(&app), Some(("put back 1 file", false)));
    insta::assert_snapshot!(plan_text(&app));

    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    assert_eq!(live(&mini, ".aliases").as_deref(), Some("alias g=git\n"));
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Done,
            "Put back 1 file from the apply at today 05:46.".into()
        )
    );
    assert_eq!(
        paths(&app, Panel::Apply),
        ["~/.aliases", "~/.npmrc"],
        "the row returns to its place"
    );
}

#[test]
fn esc_closes_the_undo_list_and_writes_nothing() {
    let (_world, mut mini, _laptop) = scenario();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "2a⏎u⎋");
    assert!(app.dialog.is_none());
    drop(engine);
    assert_eq!(
        live(&mini, ".aliases").as_deref(),
        Some("alias g='git status'\n")
    );
}

#[test]
fn undo_names_another_machine_that_has_this_ones_name() {
    let (_world, mut mini, laptop) = scenario();
    {
        let (mut app, mut engine) = screen(&mut mini);
        keys(&mut app, &mut engine, "2a⏎");
    }
    let mut config = dotlens_core::MachineConfig::load(laptop.env()).unwrap();
    config.machine = mini.config().machine.clone();
    config.save(laptop.env()).unwrap();
    let mut laptop = Context::load(laptop.env().clone()).unwrap();
    set_live(&laptop, ".aliases", "alias g='git log'\n");
    world::capture_all(&mut laptop);
    world::push(&laptop);
    world::pull(&mut mini);

    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "u⏎");

    let text = plan_text(&app);
    assert!(text.contains("(from mini, pushed)"), "{text}");
}

#[test]
fn undoing_a_merge_says_this_machine_will_differ_from_the_repo() {
    let (_world, mut mini, _laptop) = conflict(CLEAN_MINI, CLEAN_LAPTOP);
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "m⏎u");
    assert!(undo_list(&app).contains("merge"), "{}", undo_list(&app));
    keys(&mut app, &mut engine, "⏎");
    assert_eq!(plan(&app).title, "Undo a merge");
    // The warning wraps; compare its words.
    let text = plan_text(&app)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        text.contains("The data repo has a newer version since the merge (captured here, not pushed yet); after this, this machine differs from it."),
        "{text}"
    );
    keys(&mut app, &mut engine, "⏎");
    drop(engine);
    assert_eq!(live(&mini, ".zshrc").as_deref(), Some(CLEAN_MINI));
}

#[test]
fn the_save_notice_counts_files_captured_not_choices() {
    // One folder chosen to track, holding two files, and one file ignored.
    assert_eq!(
        super::saved((1, 1), None, 2),
        "Tracked and captured 2 files, ignoring 1 on every machine."
    );
    assert_eq!(
        super::saved((2, 0), None, 0),
        "Tracked 2 files; they wait in Capture."
    );
    assert_eq!(
        super::saved((1, 0), Some("~/.zshrc".into()), 1),
        "Tracked and captured 1 file, stopped tracking ~/.zshrc."
    );
}

#[test]
fn stopping_names_the_path_or_counts_the_files_of_several() {
    let stop = |path: &str, files: usize| dotlens_core::IgnoreItem {
        path: crate::fixture::path(path),
        removed: (0..files).map(|k| format!("base/x{k}")).collect(),
    };
    let said = |stops: &[dotlens_core::IgnoreItem]| super::stopped(stops);

    assert_eq!(said(&[]), None);
    let one = said(&[stop("~/.config/app", 4)]);
    assert_eq!(
        super::saved((0, 0), one, 0),
        "Stopped tracking ~/.config/app."
    );
    let several = said(&[stop("~/.config/app", 4), stop("~/.zshrc", 1)]);
    assert_eq!(
        super::saved((0, 0), several, 0),
        "Stopped tracking 5 files."
    );
    // Folders with nothing captured yet.
    let empty = said(&[stop("~/.a", 0), stop("~/.b", 0)]);
    assert_eq!(super::saved((0, 0), empty, 0), "Stopped tracking 2 paths.");
}

// `dotlens profile use` in another terminal, with a plan open here.
#[test]
fn a_plan_from_before_a_switch_of_profiles_is_refused_and_the_screen_shows_the_new_one() {
    let (world, mut mini, _laptop) = scenario();
    let mut other = Context::load(mini.env().clone()).unwrap();
    let work = "work".to_string().try_into().unwrap();
    other.add_profile(&work, false).unwrap();
    let before = world.subjects(&mini);
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "c");
    let plan = other.plan_use_profile(&work).unwrap();
    other.apply_use_profile(plan).unwrap();

    keys(&mut app, &mut engine, "⏎");

    drop(engine);
    assert_eq!(
        notice(&app),
        (
            NoticeKind::Error,
            "This machine's profiles changed since dotlens read them (now work); try again.".into()
        )
    );
    assert_eq!(app.data.overview.header.profiles, [work]);
    assert_eq!(world.subjects(&mini), before);
}

#[test]
fn esc_on_an_undo_preview_goes_back_to_the_list() {
    let (_world, mut mini, _laptop) = scenario();
    let (mut app, mut engine) = screen(&mut mini);
    keys(&mut app, &mut engine, "2a⏎a⏎uj⏎");
    assert_eq!(plan(&app).title, "Undo an apply");
    keys(&mut app, &mut engine, "⎋");
    match &app.dialog {
        Some(Dialog::Undo { selected, .. }) => assert_eq!(*selected, 1, "where it was"),
        other => panic!("back to the list: {other:?}"),
    }
    keys(&mut app, &mut engine, "⏎");
    assert_eq!(
        plan(&app).title,
        "Undo an apply",
        "and on into the preview again"
    );
    keys(&mut app, &mut engine, "⎋⎋");
    assert!(app.dialog.is_none(), "esc on the list closes it");
}
