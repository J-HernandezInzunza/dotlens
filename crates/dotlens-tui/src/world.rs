//! Real data repos for key-sequence tests: two machines, mini and laptop, each with its own
//! home in one temp folder, sharing a bare repo that stands in for the remote. Git runs through
//! a wrapper that ignores the developer's config.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use dotlens_core::{
    Context, Env, FixedClock, HomePath, MachineName, Overview, Pick, ProfileName, clone_repo, init,
    set_up_machine,
};
use tempfile::TempDir;

use crate::app::{App, Msg};
use crate::{Engine, load};

pub(crate) struct World {
    dir: TempDir,
    git: PathBuf,
    hub: PathBuf,
}

impl World {
    /// mini tracks `files` (relative to home, with their contents), captures and pushes; laptop
    /// clones and applies, so both start in sync.
    pub(crate) fn new(files: &[(&str, &str)]) -> (World, Context, Context) {
        let paths: Vec<&str> = files.iter().map(|(path, _)| *path).collect();
        World::tracking(files, &paths)
    }

    /// [`World::new`], with mini tracking `tracked` (files or folders, relative to home) rather
    /// than each file.
    pub(crate) fn tracking(files: &[(&str, &str)], tracked: &[&str]) -> (World, Context, Context) {
        let dir = TempDir::new().unwrap();
        let git = dir.path().join("isolated-git");
        write_script(
            &git,
            "#!/bin/sh\n\
             export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\n\
             export GIT_AUTHOR_NAME=Test GIT_AUTHOR_EMAIL=test@example.com\n\
             export GIT_COMMITTER_NAME=Test GIT_COMMITTER_EMAIL=test@example.com\n\
             export GIT_AUTHOR_DATE=@1765000000\n\
             exec git \"$@\"\n",
        );
        let hub = dir.path().join("hub.git");
        let world = World { dir, git, hub };
        world.git_in(
            world.dir.path(),
            &["init", "-q", "--bare", "-b", "main", "hub.git"],
        );

        let mini_env = world.env("mini");
        for (path, contents) in files {
            write(&mini_env.home.join(path), contents);
        }
        let mut mini = init(
            mini_env.clone(),
            &mini_env.home.join("dotfiles"),
            name("mini"),
            profile(),
        )
        .unwrap();
        // As `dotlens track` does: with capture_on_track (the default), tracking captures.
        for path in tracked {
            let plan = mini.plan_track(&home_path(path), &profile()).unwrap();
            mini.apply_track(plan).unwrap();
        }
        world.git_in(
            mini.repo(),
            &["remote", "add", "origin", world.hub.to_str().unwrap()],
        );
        capture_all(&mut mini);
        push(&mini);

        let laptop_env = world.env("laptop");
        let repo = laptop_env.home.join("dotfiles");
        clone_repo(&laptop_env, world.hub.to_str().unwrap(), &repo).unwrap();
        let mut laptop =
            set_up_machine(laptop_env, &repo, name("laptop"), vec![profile()]).unwrap();
        restore_all(&mut laptop);
        (world, mini, laptop)
    }

    fn env(&self, machine: &str) -> Env {
        let home = self.dir.path().join(machine);
        fs::create_dir_all(&home).unwrap();
        let env = Env::from_vars(|var| (var == "HOME").then(|| OsString::from(&home))).unwrap();
        Env {
            git: self.git.clone(),
            clock: Arc::new(FixedClock(
                SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_000_000),
            )),
            ..env
        }
    }

    fn git_in(&self, dir: &Path, args: &[&str]) -> String {
        let output = Command::new(&self.git)
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// The data repo's git log subjects, newest first.
    pub(crate) fn subjects(&self, ctx: &Context) -> Vec<String> {
        self.git_in(ctx.repo(), &["log", "--format=%s"])
            .lines()
            .map(String::from)
            .collect()
    }

    /// A path in the world's temp folder, outside every home.
    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Runs git in a data repo.
    pub(crate) fn git_at(&self, repo: &Path, args: &[&str]) -> String {
        self.git_in(repo, args)
    }
}

fn name(machine: &str) -> MachineName {
    MachineName::try_from(machine.to_string()).unwrap()
}

fn profile() -> ProfileName {
    ProfileName::try_from("base".to_string()).unwrap()
}

pub(crate) fn home_path(relative: &str) -> HomePath {
    HomePath::try_from(format!("~/{relative}")).unwrap()
}

/// Writes a script that can be run at once, from a process of its own: a file open for writing
/// can't be run on Linux ("Text file busy"), and a process another test starts at that moment
/// would hold this one's open files for a while.
fn write_script(path: &Path, text: &str) {
    use std::io::Write;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = writer.stdin.take().unwrap();
    stdin.write_all(text.as_bytes()).unwrap();
    drop(stdin);
    assert!(writer.wait().unwrap().success());
}

pub(crate) fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

pub(crate) fn live(ctx: &Context, relative: &str) -> Option<String> {
    fs::read_to_string(ctx.env().home.join(relative)).ok()
}

pub(crate) fn set_live(ctx: &Context, relative: &str, contents: &str) {
    write(&ctx.env().home.join(relative), contents);
}

pub(crate) fn remove_live(ctx: &Context, relative: &str) {
    fs::remove_file(ctx.env().home.join(relative)).unwrap();
}

/// The data repo's copy of a file in the base profile.
pub(crate) fn snapshot(ctx: &Context, relative: &str) -> Option<String> {
    fs::read_to_string(ctx.repo().join("base").join(relative)).ok()
}

/// What `dotlens capture --yes` takes: every row's capture default.
pub(crate) fn capture_all(ctx: &mut Context) {
    let status = ctx.status().unwrap();
    let picks: Vec<Pick> = Overview::new(ctx, &status)
        .rows()
        .into_iter()
        .filter_map(|row| {
            row.capture.map(|action| Pick {
                repo_path: row.file.repo_path.clone(),
                action,
            })
        })
        .collect();
    let plan = ctx.plan_capture(&picks).unwrap();
    ctx.apply_capture(plan).unwrap();
}

fn restore_all(ctx: &mut Context) {
    let status = ctx.status().unwrap();
    let picks: Vec<Pick> = Overview::new(ctx, &status)
        .rows()
        .into_iter()
        .filter_map(|row| {
            row.restore.map(|action| Pick {
                repo_path: row.file.repo_path.clone(),
                action,
            })
        })
        .collect();
    let plan = ctx.plan_restore(&picks).unwrap();
    ctx.apply_restore(plan).unwrap();
}

/// The machine with `capture_on_track` set as given in its config, loaded again.
pub(crate) fn capture_on_track(ctx: Context, on: bool) -> Context {
    let env = ctx.env().clone();
    let mut config = dotlens_core::MachineConfig::load(&env).unwrap();
    config.capture_on_track = on;
    config.save(&env).unwrap();
    Context::load(env).unwrap()
}

pub(crate) fn push(ctx: &Context) {
    let mut ctx = Context::load(ctx.env().clone()).unwrap();
    let plan = ctx.plan_push().unwrap();
    ctx.push(&plan).unwrap();
}

pub(crate) fn pull(ctx: &mut Context) {
    ctx.pull().unwrap();
}

/// The screen over `ctx`'s data at 100×30, and the engine that answers it.
pub(crate) fn screen(ctx: &mut Context) -> (App, Engine<'_>) {
    let mut app = App::new(load(ctx).unwrap(), dotlens_core::Theme::Dark);
    app.update(Msg::Resize {
        width: 100,
        height: 30,
    });
    let mut engine = Engine::new(ctx);
    engine.tz = jiff::tz::TimeZone::UTC;
    (app, engine)
}

/// Presses keys one by one, answering what each asks of the engine before the next, as `run`
/// does. `⏎` is enter, `⎋` esc, `␣` space.
pub(crate) fn keys(app: &mut App, engine: &mut Engine, keys: &str) {
    use ratatui::crossterm::event::{KeyCode, KeyEvent};
    for c in keys.chars() {
        let code = match c {
            '⏎' => KeyCode::Enter,
            '⎋' => KeyCode::Esc,
            '␣' => KeyCode::Char(' '),
            c => KeyCode::Char(c),
        };
        app.update(Msg::Key(KeyEvent::from(code)));
        engine.answer_all(app, |_| Ok(())).unwrap();
        // A search runs away from the screen; here it's waited for, key by key.
        loop {
            let found = engine.wait_search();
            if found.is_empty() {
                break;
            }
            for msg in found {
                app.update(msg);
            }
            engine.answer_all(app, |_| Ok(())).unwrap();
        }
    }
}
