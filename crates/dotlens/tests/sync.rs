//! Setting machines up and sharing between them, end to end: each machine is its own fixture
//! home, and a bare repo in the same temp folder stands in for the remote.

mod common;

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use common::{Run, git, isolated_git, run_cli, write};
use dotlens_core::{Env, FixedClock, MachineConfig, MachineName};
use tempfile::TempDir;

struct World {
    dir: TempDir,
    git: PathBuf,
    hub: PathBuf,
}

struct Machine<'w> {
    world: &'w World,
    env: Env,
}

impl World {
    fn new() -> World {
        let dir = TempDir::new().unwrap();
        let git_path = isolated_git(dir.path());
        let hub = dir.path().join("hub.git");
        git(
            dir.path(),
            &["init", "-q", "--bare", "-b", "main", hub.to_str().unwrap()],
        );
        World {
            dir,
            git: git_path,
            hub,
        }
    }

    fn hub_url(&self) -> &str {
        self.hub.to_str().unwrap()
    }

    fn machine(&self, name: &str) -> Machine<'_> {
        let home = self.dir.path().join(name);
        fs::create_dir_all(&home).unwrap();
        let env = Env::from_vars(|var| (var == "HOME").then(|| OsString::from(&home))).unwrap();
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_000_000);
        let env = Env {
            git: self.git.clone(),
            clock: Arc::new(FixedClock(at)),
            ..env
        };
        Machine { world: self, env }
    }
}

impl Machine<'_> {
    fn live(&self, relative: &str, contents: &str) -> &Self {
        write(&self.env.home.join(relative), contents);
        self
    }

    fn read_live(&self, relative: &str) -> Option<String> {
        fs::read_to_string(self.env.home.join(relative)).ok()
    }

    fn repo(&self) -> PathBuf {
        self.env.home.join("dotfiles")
    }

    fn manifest(&self) -> String {
        fs::read_to_string(self.repo().join("dotlens.toml")).unwrap()
    }

    fn run(&self, args: &[&str]) -> Run {
        run_cli(&self.env, &self.env.home, args, None, self.world.dir.path())
    }

    fn answer(&self, args: &[&str], answers: &str) -> Run {
        run_cli(
            &self.env,
            &self.env.home,
            args,
            Some(answers),
            self.world.dir.path(),
        )
    }

    fn ok(&self, args: &[&str]) -> String {
        let run = self.run(args);
        assert_eq!(run.err, None, "{}", run.out);
        run.out
    }

    /// Init with a remote, capture what's tracked, and push.
    fn publish(&self) {
        self.ok(&["init", "--machine", "mini", "--yes"]);
        git(
            &self.repo(),
            &["remote", "add", "origin", self.world.hub_url()],
        );
        self.ok(&["capture", "--yes"]);
        self.ok(&["push", "--yes"]);
    }
}

/// What a command printed, with the data repo's commit ids as `<commit>`: they differ run to run,
/// since each commit holds its machine's random id.
fn without_ids(out: &str, machine: &Machine) -> String {
    let log = git(&machine.repo(), &["log", "--format=%h", "--abbrev=7"]);
    log.lines()
        .fold(out.to_string(), |out, id| out.replace(id, "<commit>"))
}

fn hub_head(world: &World) -> String {
    git(&world.hub, &["rev-parse", "main"]).trim().to_string()
}

// Init

#[test]
fn init_creates_the_repo_then_asks_about_each_config_it_finds() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".pi/agent/settings.json", "{}\n")
        .live(".zshrc", "export A=1\n")
        .live(".gitconfig", "[user]\n");

    // pi: yes; .zshrc: no; .gitconfig: yes.
    let run = mini.answer(&["init", "--machine", "mini"], "y\nn\ny\n");

    assert_eq!(run.err, None, "{}", run.out);
    insta::assert_snapshot!(run.out);
    let manifest = mini.manifest();
    assert!(manifest.contains("~/.pi/agent") && manifest.contains("~/.gitconfig"));
    assert!(!manifest.contains("~/.zshrc"));
}

/// `~/.zshrc` and `~/.gitconfig` as Stow leaves them: links into `~/old`, a git repo.
fn stow(machine: &Machine) {
    machine
        .live("old/.zshrc", "export A=1\n")
        .live("old/.gitconfig", "[user]\n");
    let home = &machine.env.home;
    git(&home.join("old"), &["init", "-q"]);
    for name in [".zshrc", ".gitconfig"] {
        std::os::unix::fs::symlink(format!("old/{name}"), home.join(name)).unwrap();
    }
}

#[test]
fn init_asks_before_a_copy_takes_a_links_place() {
    let world = World::new();
    let mini = world.machine("mini");
    stow(&mini);

    let run = mini.answer(&["init", "--machine", "mini"], "y\nn\n");

    assert_eq!(run.err, None, "{}", run.out);
    assert!(
        run.out.contains(
            "Track ~/.zshrc (a link into ~/old; replaces the link with a real copy)? [y/N]"
        ),
        "{}",
        run.out
    );
    let home = &mini.env.home;
    assert!(!home.join(".zshrc").is_symlink());
    assert!(home.join(".gitconfig").is_symlink());
    assert!(mini.manifest().contains("~/.zshrc"));
    assert!(!mini.manifest().contains("~/.gitconfig"));
}

#[test]
fn init_with_yes_leaves_links_into_another_repo_and_says_so() {
    let world = World::new();
    let mini = world.machine("mini");
    stow(&mini);

    let out = mini.ok(&["init", "--machine", "mini", "--yes"]);

    assert!(
        out.contains("Not tracking ~/.zshrc: a link into ~/old. `dotlens track ~/.zshrc` replaces the link with a real copy."),
        "{out}"
    );
    assert!(mini.env.home.join(".zshrc").is_symlink());
    assert!(!mini.manifest().contains("[[entry]]"));
}

#[test]
fn init_without_a_terminal_lists_what_it_found_and_tracks_nothing() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".pi/agent/settings.json", "{}\n")
        .live(".zshrc", "export A=1\n");

    let out = mini.ok(&["init", "--machine", "mini"]);

    insta::assert_snapshot!(out);
    assert!(!mini.manifest().contains("[[entry]]"));
}

#[test]
fn init_with_yes_tracks_everything_it_finds() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".pi/agent/settings.json", "{}\n")
        .live(".zshrc", "export A=1\n");

    mini.ok(&["init", "--machine", "mini", "--yes"]);

    let manifest = mini.manifest();
    assert!(manifest.contains("~/.pi/agent") && manifest.contains("~/.zshrc"));
}

#[test]
fn a_file_init_allowlists_in_a_folder_is_captured_without_asking() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".config/gh/config.yml", "git_protocol: ssh\n");

    mini.ok(&["init", "--machine", "mini", "--yes"]);
    assert!(mini.manifest().contains(r#"include = ["config.yml"]"#));
    let out = mini.ok(&["capture", "--yes"]);

    assert!(!out.contains("new file"), "{out}");
    assert!(
        mini.repo().join("base/.config/gh/config.yml").is_file(),
        "{out}"
    );
    let status = mini.ok(&["status"]);
    assert!(!status.contains("gh/config.yml"), "{status}");
}

#[test]
fn init_at_a_chosen_folder_and_profile() {
    let world = World::new();
    let mini = world.machine("mini");

    mini.ok(&[
        "init",
        "~/config/dots",
        "--machine",
        "mini",
        "--profile",
        "personal",
    ]);

    let manifest = fs::read_to_string(mini.env.home.join("config/dots/dotlens.toml")).unwrap();
    assert!(manifest.contains("[profiles.personal]"));
    assert!(mini.ok(&["status"]).contains("profiles personal"));
}

#[test]
fn init_on_a_machine_already_set_up_refuses() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.ok(&["init", "--machine", "mini"]);

    let run = mini.run(&["init", "~/other", "--machine", "mini"]);

    insta::assert_snapshot!(run.err.unwrap());
    assert!(!mini.env.home.join("other").exists());
}

// Rules

#[test]
fn rules_shows_the_built_in_lists_and_recipes_without_any_setup() {
    let world = World::new();
    let fresh = world.machine("fresh");

    let all = fresh.ok(&["rules"]);
    let pi = fresh.ok(&["rules", "pi"]);
    let unknown = fresh.run(&["rules", "emacs"]);

    insta::assert_snapshot!(all);
    insta::assert_snapshot!(pi);
    insta::assert_snapshot!(unknown.err.unwrap());
}

/// The lines under the heading starting with `heading`, up to the next blank line.
fn section(text: &str, heading: &str) -> Vec<String> {
    text.lines()
        .skip_while(|line| !line.trim_start().starts_with(heading))
        .skip(1)
        .take_while(|line| !line.is_empty())
        .map(|line| line.trim().to_string())
        .collect()
}

#[test]
fn rules_puts_each_path_on_its_own_line_and_a_blank_line_between_sections() {
    let world = World::new();
    let fresh = world.machine("fresh");

    let claude = fresh.ok(&["rules", "claude"]);
    assert_eq!(
        section(&claude, "Tracking ~/.claude takes"),
        ["CLAUDE.md", "settings.json", "keybindings.json"]
    );
    assert_eq!(
        section(&claude, "Also recommended"),
        ["commands/   dotlens track ~/.claude/commands"],
        "with the command that adds it"
    );
    assert_eq!(section(&claude, "Ignored"), ["skills/synced/"]);
    assert_eq!(
        section(&claude, "Never tracked")[..2],
        [".credentials.json", "projects/"]
    );

    let all = fresh.ok(&["rules"]);
    assert_eq!(
        section(&all, "State databases")[..2],
        ["*.sqlite", "*.sqlite3"]
    );

    // A section with nothing in it isn't shown.
    assert!(!fresh.ok(&["rules", "pi"]).contains("Ignored"));
}

#[test]
fn rules_headings_fit_an_80_column_terminal() {
    let world = World::new();
    let fresh = world.machine("fresh");
    for args in [&["rules"][..], &["rules", "claude"], &["rules", "pi"]] {
        for line in fresh.ok(args).lines() {
            assert!(line.chars().count() <= 80, "{args:?}: {line}");
        }
    }
}

// Push

#[test]
fn the_first_push_warns_about_privacy_and_needs_a_yes() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "export A=1\n");
    mini.ok(&["init", "--machine", "mini", "--yes"]);
    git(&mini.repo(), &["remote", "add", "origin", world.hub_url()]);
    mini.ok(&["capture", "--yes"]);

    let refused = mini.run(&["push"]);
    assert!(git(&world.hub, &["branch"]).trim().is_empty());
    let pushed = mini.answer(&["push"], "y\n");

    insta::assert_snapshot!(without_ids(&refused.out, &mini));
    assert!(refused.err.unwrap().contains("--yes"));
    assert_eq!(pushed.err, None, "{}", pushed.out);
    assert_eq!(
        hub_head(&world),
        git(&mini.repo(), &["rev-parse", "HEAD"]).trim()
    );
}

#[test]
fn later_pushes_go_without_asking() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "export A=1\n");
    mini.publish();
    mini.live(".zshrc", "export A=2\n");
    mini.ok(&["capture", "--yes"]);

    let out = mini.ok(&["push"]);

    insta::assert_snapshot!(without_ids(&out, &mini));
    assert_eq!(
        hub_head(&world),
        git(&mini.repo(), &["rev-parse", "HEAD"]).trim()
    );
    assert!(mini.ok(&["push"]).contains("Nothing to push"));
}

#[test]
fn a_secret_in_a_hand_made_commit_blocks_the_push() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "export A=1\n");
    mini.publish();
    let before = hub_head(&world);
    let token = format!("ghp_{}", "a1B2".repeat(9));
    write(
        &mini.repo().join("base/.zshrc"),
        &format!("export A=1\nexport GITHUB_TOKEN={token}\n"),
    );
    git(&mini.repo(), &["commit", "-q", "-am", "Hand edit"]);

    let run = mini.run(&["push"]);

    assert!(!run.out.contains(&token));
    insta::assert_snapshot!(without_ids(&run.out, &mini));
    insta::assert_snapshot!(run.err.unwrap());
    assert_eq!(hub_head(&world), before);
}

#[test]
fn push_without_a_remote_says_how_to_add_one() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.ok(&["init", "--machine", "mini"]);

    let run = mini.run(&["push", "--yes"]);

    insta::assert_snapshot!(run.err.unwrap());
}

// Clone and pull

#[test]
fn clone_sets_up_a_second_machine_and_shows_its_status() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "export A=1\n");
    mini.publish();
    let laptop = world.machine("laptop");

    let out = laptop.ok(&["clone", world.hub_url(), "--machine", "laptop"]);

    insta::assert_snapshot!(out);
    assert!(laptop.repo().join("dotlens.toml").exists());
}

#[test]
fn clone_with_several_profiles_asks_which_this_machine_uses() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.publish();
    write(
        &mini.repo().join("dotlens.toml"),
        "version = 1\n\n[profiles.base]\n\n[profiles.work]\n",
    );
    git(&mini.repo(), &["commit", "-q", "-am", "Add work"]);
    mini.ok(&["push"]);
    let laptop = world.machine("laptop");
    let phone = world.machine("phone");

    let refused = laptop.run(&["clone", world.hub_url(), "--machine", "laptop"]);
    let chosen = phone.answer(
        &["clone", world.hub_url(), "--machine", "phone"],
        "base, work\n",
    );

    insta::assert_snapshot!(refused.err.unwrap());
    assert!(
        !laptop.repo().exists(),
        "a refused clone leaves nothing behind"
    );
    assert_eq!(chosen.err, None, "{}", chosen.out);
    assert!(chosen.out.contains("profiles base, work"), "{}", chosen.out);
}

#[test]
fn two_machines_round_trip_through_the_cli() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "export A=1\n");
    mini.publish();
    let laptop = world.machine("laptop");
    laptop.ok(&["clone", world.hub_url(), "--machine", "laptop"]);
    laptop.ok(&["apply", "--yes"]);
    assert_eq!(laptop.read_live(".zshrc").unwrap(), "export A=1\n");

    laptop.live(".zshrc", "export A=from-laptop\n");
    laptop.ok(&["capture", "--yes"]);
    laptop.ok(&["push"]);
    let pulled = mini.ok(&["pull"]);
    mini.ok(&["apply", "--yes"]);

    insta::assert_snapshot!(without_ids(&pulled, &mini));
    assert_eq!(mini.read_live(".zshrc").unwrap(), "export A=from-laptop\n");
    assert!(mini.ok(&["pull"]).contains("Already up to date"));
}

#[test]
fn an_edit_both_machines_made_then_undone_on_one_is_applied_on_the_other() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "export PAGER=less\n");
    mini.publish();
    let laptop = world.machine("laptop");
    laptop.ok(&["clone", world.hub_url(), "--machine", "laptop"]);
    laptop.ok(&["apply", "--yes"]);
    laptop.live(".zshrc", "export PAGER=most\n");
    let share = |contents: &str| {
        mini.live(".zshrc", contents);
        mini.ok(&["capture", "--yes"]);
        mini.ok(&["push"]);
        laptop.ok(&["pull"])
    };
    let same = share("export PAGER=most\n");
    assert!(same.contains("Everything is in sync"), "{same}");

    let undone = share("export PAGER=less\n");

    assert!(undone.contains("~/.zshrc  changed on mini"), "{undone}");
    laptop.ok(&["apply", "--yes"]);
    assert_eq!(laptop.read_live(".zshrc").unwrap(), "export PAGER=less\n");
}

const UNRECORDED: &str = "Couldn't record which files already match:";

/// Runs `f` while nothing can be saved in the machine's state folder.
fn with_state_read_only<T>(machine: &Machine, f: impl FnOnce() -> T) -> T {
    let folder = &machine.env.state_dir;
    let chmod = |mode| fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
    fs::create_dir_all(folder).unwrap();
    chmod(0o555);
    let result = f();
    chmod(0o755);
    result
}

#[test]
fn a_pull_that_cant_save_its_records_still_pulls_and_says_so() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "export A=1\n");
    mini.publish();
    let laptop = world.machine("laptop");
    laptop.ok(&["clone", world.hub_url(), "--machine", "laptop"]);
    laptop.ok(&["apply", "--yes"]);
    for edit in ["export A=2\n", "export A=3\n"] {
        laptop.live(".zshrc", edit);
        mini.live(".zshrc", edit);
        mini.ok(&["capture", "--yes"]);
        mini.ok(&["push"]);

        let out = with_state_read_only(&laptop, || laptop.ok(&["pull"]));

        assert!(out.contains("Capture `~/.zshrc` from mini"), "{out}");
        assert!(out.contains(UNRECORDED), "{out}");
    }
    let again = with_state_read_only(&laptop, || laptop.ok(&["pull"]));
    assert!(again.contains("Already up to date."), "{again}");
    assert!(again.contains(UNRECORDED), "{again}");

    let saved = laptop.ok(&["pull"]);

    assert!(!saved.contains(UNRECORDED), "{saved}");
}

#[test]
fn a_machine_is_set_up_when_its_records_cant_be_saved() {
    let world = World::new();
    let mini = world.machine("mini");
    let out = with_state_read_only(&mini, || mini.ok(&["init", "--machine", "mini"]));
    assert!(!out.contains(UNRECORDED), "nothing to record: {out}");
    mini.live(".zshrc", "export A=1\n");
    mini.ok(&["track", ".zshrc", "--yes"]);
    let remote = ["remote", "add", "origin", world.hub_url()];
    git(&mini.repo(), &remote);
    mini.ok(&["push", "--yes"]);
    let laptop = world.machine("laptop");
    laptop.live(".zshrc", "export A=1\n");

    let clone = ["clone", world.hub_url(), "--machine", "laptop"];
    let out = with_state_read_only(&laptop, || laptop.ok(&clone));

    assert!(out.contains("Cloned"), "{out}");
    assert!(out.contains(UNRECORDED), "{out}");
}

#[test]
fn keep_live_declines_a_change_from_another_machine() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "export A=1\n");
    mini.publish();
    let laptop = world.machine("laptop");
    laptop.ok(&["clone", world.hub_url(), "--machine", "laptop"]);
    laptop.ok(&["apply", "--yes"]);
    laptop.live(".zshrc", "export A=from-laptop\n");
    laptop.ok(&["capture", "--yes"]);
    laptop.ok(&["push"]);
    mini.ok(&["pull"]);

    let kept = mini.ok(&["capture", "--keep-live", "~/.zshrc", "--yes"]);
    mini.ok(&["push"]);
    laptop.ok(&["pull"]);
    let status = laptop.ok(&["status"]);
    laptop.ok(&["apply", "--yes"]);

    insta::assert_snapshot!(kept);
    insta::assert_snapshot!(status);
    assert_eq!(mini.read_live(".zshrc").unwrap(), "export A=1\n");
    assert_eq!(laptop.read_live(".zshrc").unwrap(), "export A=1\n");
}

#[test]
fn keep_live_declines_a_file_new_on_another_machine() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "export A=1\n")
        .live(".config/app/a.toml", "a = 1\n");
    mini.publish();
    mini.ok(&["track", "~/.config/app", "--yes"]);
    mini.ok(&["push"]);
    let laptop = world.machine("laptop");
    laptop.ok(&["clone", world.hub_url(), "--machine", "laptop"]);
    laptop.ok(&["apply", "--yes"]);
    laptop.live(".config/app/b.toml", "b = 1\n");
    laptop.ok(&["capture", "--yes", "~/.config/app/b.toml"]);
    laptop.ok(&["push"]);
    mini.ok(&["pull"]);

    let kept = mini.ok(&["capture", "--keep-live", "~/.config/app/b.toml", "--yes"]);
    mini.ok(&["push"]);
    laptop.ok(&["pull"]);
    let status = laptop.ok(&["status"]);

    insta::assert_snapshot!(kept);
    insta::assert_snapshot!(status);
    assert_eq!(mini.read_live(".config/app/b.toml"), None);
    assert_eq!(laptop.read_live(".config/app/b.toml").unwrap(), "b = 1\n");
}

#[test]
fn untracking_on_one_machine_stops_syncing_on_the_other_without_deleting() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "export A=1\n")
        .live(".gitconfig", "[user]\n");
    mini.publish();
    let laptop = world.machine("laptop");
    laptop.ok(&["clone", world.hub_url(), "--machine", "laptop"]);
    laptop.ok(&["apply", "--yes"]);

    mini.ok(&["untrack", "~/.zshrc", "--yes"]);
    mini.ok(&["push"]);
    laptop.ok(&["pull"]);
    let status = laptop.ok(&["status", "--all"]);

    assert!(!status.contains(".zshrc"), "{status}");
    assert!(status.contains(".gitconfig"), "{status}");
    assert_eq!(laptop.read_live(".zshrc").as_deref(), Some("export A=1\n"));
    assert_eq!(mini.read_live(".zshrc").as_deref(), Some("export A=1\n"));
    assert!(!laptop.ok(&["apply", "--yes"]).contains(".zshrc"));
}

#[test]
fn push_when_the_remote_moved_on_says_to_pull_first() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "export A=1\n");
    mini.publish();
    let laptop = world.machine("laptop");
    laptop.ok(&["clone", world.hub_url(), "--machine", "laptop"]);
    laptop.ok(&["apply", "--yes"]);
    laptop.live(".zshrc", "laptop\n");
    laptop.ok(&["capture", "--yes"]);
    laptop.ok(&["push"]);
    mini.live(".zshrc", "mini\n");
    mini.ok(&["capture", "--yes"]);

    let run = mini.run(&["push"]);

    insta::assert_snapshot!(run.out);
    insta::assert_snapshot!(run.err.unwrap());
}

#[test]
fn pull_refuses_a_diverged_history() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "export A=1\n");
    mini.publish();
    let laptop = world.machine("laptop");
    laptop.ok(&["clone", world.hub_url(), "--machine", "laptop"]);
    laptop.ok(&["apply", "--yes"]);
    laptop.live(".zshrc", "laptop\n");
    laptop.ok(&["capture", "--yes"]);
    laptop.ok(&["push"]);
    mini.live(".zshrc", "mini\n");
    mini.ok(&["capture", "--yes"]);

    let run = mini.run(&["pull"]);

    insta::assert_snapshot!(run.err.unwrap());
    assert_eq!(mini.read_live(".zshrc").unwrap(), "mini\n");
}

#[test]
fn pull_rebase_puts_this_machines_commits_after_the_remotes() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "export A=1\n")
        .live(".gitconfig", "[user]\n");
    mini.publish();
    let laptop = world.machine("laptop");
    laptop.ok(&["clone", world.hub_url(), "--machine", "laptop"]);
    laptop.ok(&["apply", "--yes"]);
    laptop.live(".zshrc", "laptop\n");
    laptop.ok(&["capture", "--yes"]);
    laptop.ok(&["push"]);
    mini.live(".gitconfig", "[user]\n\tname = Mini\n");
    mini.ok(&["capture", "--yes"]);

    let out = mini.ok(&["pull", "--rebase"]);

    insta::assert_snapshot!(without_ids(&out, &mini));
    let pushed = mini.ok(&["push", "--yes"]);
    assert!(pushed.contains("Pushed 1 commit"), "{pushed}");
}

#[test]
fn pull_rebase_that_conflicts_changes_nothing() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "export A=1\n");
    mini.publish();
    let laptop = world.machine("laptop");
    laptop.ok(&["clone", world.hub_url(), "--machine", "laptop"]);
    laptop.ok(&["apply", "--yes"]);
    laptop.live(".zshrc", "laptop\n");
    laptop.ok(&["capture", "--yes"]);
    laptop.ok(&["push"]);
    mini.live(".zshrc", "mini\n");
    mini.ok(&["capture", "--yes"]);
    let head = git(&mini.repo(), &["rev-parse", "HEAD"]);

    let run = mini.run(&["pull", "--rebase"]);

    insta::assert_snapshot!(run.err.unwrap());
    assert_eq!(git(&mini.repo(), &["rev-parse", "HEAD"]), head);
}

// A new name

impl Machine<'_> {
    /// Gives this machine another name, as an edit of its config does.
    fn rename(&self, name: &str) {
        let mut config = MachineConfig::load(&self.env).unwrap();
        config.machine = MachineName::try_from(name.to_string()).unwrap();
        config.save(&self.env).unwrap();
    }

    fn capture_and_push(&self, relative: &str, contents: &str) {
        self.live(relative, contents);
        self.ok(&["capture", "--yes"]);
        self.ok(&["push"]);
    }
}

#[test]
fn a_machine_renamed_between_captures_has_one_name_on_the_others() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "1\n").live(".gitconfig", "1\n");
    mini.publish();
    let laptop = world.machine("laptop");
    laptop.ok(&["clone", world.hub_url(), "--machine", "laptop"]);
    laptop.ok(&["apply", "--yes"]);

    mini.capture_and_push(".zshrc", "2\n");
    mini.rename("studio");
    mini.capture_and_push(".gitconfig", "2\n");
    let pulled = laptop.ok(&["pull"]);

    assert!(
        pulled.contains("~/.zshrc      changed on studio"),
        "{pulled}"
    );
    assert!(
        pulled.contains("~/.gitconfig  changed on studio"),
        "{pulled}"
    );
}

#[test]
fn undo_names_another_machine_that_has_this_ones_name() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "1\n");
    mini.publish();
    let other = world.machine("other");
    other.ok(&["clone", world.hub_url(), "--machine", "mini"]);
    other.ok(&["apply", "--yes"]);
    mini.capture_and_push(".zshrc", "2\n");
    other.ok(&["pull"]);

    let undone = other.ok(&["undo", "--yes"]);

    assert!(undone.contains("(from mini, pushed)"), "{undone}");
}
