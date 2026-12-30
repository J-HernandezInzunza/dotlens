//! Setting machines up and sharing between them, end to end: each machine is its own fixture
//! home, and a bare repo in the same temp folder stands in for the remote.

mod common;

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use common::{Run, git, git_with, isolated_git, run_cli, write};
use dotlens_core::{Env, FixedClock};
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

    insta::assert_snapshot!(refused.out);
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

    insta::assert_snapshot!(out);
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
    // Through the date-pinned git, so the commit id in the output is the same every run.
    git_with(
        &world.git,
        &mini.repo(),
        &["commit", "-q", "-am", "Hand edit"],
    );

    let run = mini.run(&["push"]);

    assert!(!run.out.contains(&token));
    insta::assert_snapshot!(run.out);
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

    insta::assert_snapshot!(pulled);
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

    insta::assert_snapshot!(out);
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

// Permissions edited by hand in dotlens.toml

const PRIVATE: &str = "\"base/.gitconfig\" = \"0600\"";

impl Machine<'_> {
    fn chmod(&self, relative: &str, mode: u32) -> &Self {
        let path = self.env.home.join(relative);
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        self
    }

    fn mode(&self, relative: &str) -> u32 {
        let metadata = fs::metadata(self.env.home.join(relative)).unwrap();
        metadata.permissions().mode() & 0o777
    }

    /// `dotlens.toml` edited by hand, not committed.
    fn edit_manifest(&self, from: &str, to: &str) -> &Self {
        let text = self.manifest();
        assert!(text.contains(from), "{text}");
        write(&self.repo().join("dotlens.toml"), &text.replace(from, to));
        self
    }

    fn git(&self, args: &[&str]) -> String {
        git_with(&self.world.git, &self.repo(), args)
    }

    /// What status says about `~/.gitconfig`.
    fn says(&self) -> String {
        let out = self.ok(&["status", "--all"]);
        let row = out.lines().find(|line| line.starts_with("  ~/.gitconfig "));
        let row = row.unwrap_or_else(|| panic!("{out}"));
        row.trim_start_matches("  ~/.gitconfig").trim().to_string()
    }

    /// Changes the file's permission by hand and in the manifest, with an edit; a capture leaves
    /// it out. Then commits the manifest, and does `next`.
    fn loosen_by_hand(&self, next: Next) {
        self.chmod(".gitconfig", 0o644)
            .live(".gitconfig", &lines("one", "five", "nine, laptop's"))
            .edit_manifest(PRIVATE, "");
        self.run(&["capture", "--yes"]);
        self.run(&["capture", "--yes", "--keep-live", ".gitconfig"]);
        self.git(&["commit", "-qam", "By hand"]);
        match next {
            Next::CaptureAgain => self.ok(&["capture", "--yes"]),
            Next::Pull => self.ok(&["pull"]),
            Next::Nothing => String::new(),
        };
        assert_eq!(self.mode(".gitconfig"), 0o644);
    }

    /// Gets what the other machine pushed, makes the file private again, and shares that.
    fn make_private_again(&self, contents: Option<&str>) {
        self.ok(&["pull"]);
        self.ok(&["apply", "--yes"]);
        self.chmod(".gitconfig", 0o600);
        if let Some(contents) = contents {
            self.live(".gitconfig", contents);
        }
        self.ok(&["capture", "--yes"]);
        self.ok(&["push", "--yes"]);
    }
}

/// What comes right after a hand edit to the manifest is committed.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Next {
    CaptureAgain,
    Pull,
    Nothing,
}

/// A file whose first, fifth and ninth lines are far enough apart for git to merge.
fn lines(first: &str, fifth: &str, ninth: &str) -> String {
    format!("{first}\n2\n3\n4\n{fifth}\n6\n7\n8\n{ninth}\n")
}

/// mini and laptop in sync, with a private `~/.gitconfig` and an ordinary `~/.zshrc`.
fn private_on_both(world: &World) -> (Machine<'_>, Machine<'_>) {
    let mini = world.machine("mini");
    mini.live(".gitconfig", &lines("one", "five", "nine"))
        .live(".zshrc", "export A=1\n")
        .chmod(".gitconfig", 0o600);
    mini.publish();
    let laptop = world.machine("laptop");
    laptop.ok(&["clone", world.hub_url(), "--machine", "laptop"]);
    laptop.ok(&["apply", "--yes"]);
    assert_eq!(laptop.mode(".gitconfig"), 0o600);
    assert!(mini.manifest().contains(PRIVATE));
    (mini, laptop)
}

// The message says to commit the manifest. Nothing makes anyone capture the file again before the
// other machine changes its permission back.
#[test]
fn a_permission_committed_by_hand_doesnt_undo_one_tightened_elsewhere_since() {
    for how in ["pull", "pull --rebase", "pull, then merge"] {
        let world = World::new();
        let (mini, laptop) = private_on_both(&world);
        laptop.loosen_by_hand(Next::Nothing);
        laptop.ok(&["push", "--yes"]);
        mini.make_private_again((how == "pull, then merge").then_some(MINIS));
        if how == "pull --rebase" {
            laptop.git(&["commit", "-q", "--allow-empty", "-m", "Not pushed"]);
            laptop.ok(&["pull", "--rebase"]);
        } else {
            laptop.ok(&["pull"]);
        }

        assert_eq!(laptop.says(), "changed here and on mini", "{how}");
        laptop.ok(&["capture", "--yes"]);
        if how == "pull, then merge" {
            laptop.ok(&["apply", "--merge", ".gitconfig", "--yes"]);
            assert_eq!(laptop.mode(".gitconfig"), 0o600, "{how}");
        }

        assert!(laptop.manifest().contains(PRIVATE), "{how}");
        laptop.ok(&["push", "--yes"]);
        mini.ok(&["pull"]);
        mini.ok(&["apply", "--yes"]);
        assert_eq!(mini.mode(".gitconfig"), 0o600, "{how}");
    }
}

/// `lines` with mini's edit to the first.
const MINIS: &str = "one, mini's\n2\n3\n4\nfive\n6\n7\n8\nnine\n";

#[test]
fn a_permission_tightened_elsewhere_survives_one_loosened_by_hand_before_it() {
    for next in [Next::CaptureAgain, Next::Pull, Next::Nothing] {
        let world = World::new();
        let (mini, laptop) = private_on_both(&world);
        laptop.loosen_by_hand(next);
        laptop.ok(&["push", "--yes"]);
        mini.make_private_again(None);

        laptop.live(".gitconfig", "laptop's newer\n");
        laptop.ok(&["pull"]);

        let expected = match next {
            Next::CaptureAgain => "changed here and in the data repo",
            _ => "changed here and on mini",
        };
        assert_eq!(laptop.says(), expected, "{next:?}");
        laptop.ok(&["capture", "--yes"]);
        assert!(laptop.manifest().contains(PRIVATE));
    }
}

#[test]
fn a_permission_tightened_here_survives_one_loosened_by_hand_before_it() {
    for next in [Next::CaptureAgain, Next::Pull, Next::Nothing] {
        let world = World::new();
        let (_mini, laptop) = private_on_both(&world);
        laptop.loosen_by_hand(next);

        laptop.chmod(".gitconfig", 0o600);

        // Its contents wait too, unless they were captured.
        let expected = match next {
            Next::CaptureAgain => "mode changed here",
            Next::Pull => "changed here",
            Next::Nothing => "changed here and on mini",
        };
        assert_eq!(laptop.says(), expected, "{next:?}");
        laptop.ok(&["apply", "--yes"]);
        assert_eq!(laptop.mode(".gitconfig"), 0o600);
    }
}

#[test]
fn a_change_after_a_permission_changed_by_hand_is_no_conflict() {
    for next in [Next::CaptureAgain, Next::Pull] {
        let world = World::new();
        let (_mini, laptop) = private_on_both(&world);
        laptop.loosen_by_hand(next);

        laptop.chmod(".gitconfig", 0o640);
        let expected = match next {
            Next::CaptureAgain => "mode changed here",
            _ => "changed here",
        };
        assert_eq!(laptop.says(), expected, "{next:?}");
        laptop.live(".gitconfig", "newer\n");
        assert_eq!(laptop.says(), "changed here");
        fs::remove_file(laptop.env.home.join(".gitconfig")).unwrap();
        assert_eq!(laptop.says(), "deleted here");
    }
}

#[test]
fn a_merge_keeps_a_permission_tightened_elsewhere_after_one_loosened_by_hand() {
    for next in [Next::CaptureAgain, Next::Pull, Next::Nothing] {
        let world = World::new();
        let (mini, laptop) = private_on_both(&world);
        laptop.loosen_by_hand(next);
        laptop.ok(&["push", "--yes"]);
        mini.make_private_again(Some(&lines("one, mini's", "five", "nine, laptop's")));
        laptop.live(
            ".gitconfig",
            &lines("one", "five, laptop's", "nine, laptop's"),
        );
        laptop.ok(&["pull"]);

        laptop.ok(&["apply", "--merge", ".gitconfig", "--yes"]);

        assert_eq!(
            laptop.read_live(".gitconfig"),
            Some(lines("one, mini's", "five, laptop's", "nine, laptop's"))
        );
        assert_eq!(laptop.mode(".gitconfig"), 0o600);
        assert!(laptop.manifest().contains(PRIVATE));
    }
}

// Nothing dotlens runs sees this pull, so the push before it is the last that can catch up.
#[test]
fn a_permission_tightened_elsewhere_comes_with_a_git_pull_by_hand_too() {
    for next in [Next::CaptureAgain, Next::Pull, Next::Nothing] {
        let world = World::new();
        let (mini, laptop) = private_on_both(&world);
        laptop.loosen_by_hand(next);
        laptop.ok(&["push", "--yes"]);
        mini.make_private_again(None);

        laptop.git(&["pull", "-q"]);

        let expected = match next {
            Next::CaptureAgain => "mode changed in the data repo",
            _ => "changed here and on mini",
        };
        assert_eq!(laptop.says(), expected, "{next:?}");
        laptop.ok(&["capture", "--yes"]);
        assert!(laptop.manifest().contains(PRIVATE));
        if next == Next::CaptureAgain {
            laptop.ok(&["apply", "--yes"]);
            assert_eq!(laptop.mode(".gitconfig"), 0o600);
        }
    }
}

#[test]
fn a_permission_changed_by_hand_then_discarded_then_changed_again_is_only_this_machines() {
    let world = World::new();
    let (_mini, laptop) = private_on_both(&world);
    laptop
        .chmod(".gitconfig", 0o644)
        .live(".gitconfig", "newer\n")
        .edit_manifest(PRIVATE, "");
    laptop.run(&["capture", "--yes"]);
    laptop.git(&["checkout", "-q", "dotlens.toml"]);

    assert_eq!(laptop.says(), "changed here");
    laptop.chmod(".gitconfig", 0o640);
    assert_eq!(laptop.says(), "changed here");
    laptop.chmod(".gitconfig", 0o600);
    laptop.ok(&["capture", "--yes"]);
    assert_eq!(laptop.says(), "in sync");
    assert!(laptop.manifest().contains(PRIVATE));
}

const LEFT_OUT: &str = "Left out:\n  ~/.gitconfig: its permission in dotlens.toml isn't committed; commit it or discard it first\n";

/// Both machines edited `~/.gitconfig` and `~/.zshrc`, and laptop pulled.
fn both_edited(mini: &Machine, laptop: &Machine) {
    mini.live(".gitconfig", &lines("one, mini's", "five", "nine"))
        .live(".zshrc", &lines("one, mini's", "five", "nine"));
    mini.ok(&["capture", "--yes"]);
    mini.ok(&["push", "--yes"]);
    laptop
        .live(".gitconfig", &lines("one", "five", "nine, laptop's"))
        .live(".zshrc", &lines("one", "five", "nine, laptop's"));
    laptop.ok(&["pull"]);
}

/// mini and laptop in sync, laptop's edit to the private file's line in the manifest waiting.
fn edited_by_hand(world: &World) -> (Machine<'_>, Machine<'_>) {
    let (mini, laptop) = private_on_both(world);
    mini.live(".zshrc", &lines("one", "five", "nine"));
    mini.ok(&["capture", "--yes"]);
    mini.ok(&["push", "--yes"]);
    laptop.ok(&["pull"]);
    laptop.ok(&["apply", "--yes"]);
    (mini, laptop)
}

#[test]
fn a_capture_leaves_out_a_file_whose_permission_isnt_committed_and_takes_the_rest() {
    let world = World::new();
    let (_mini, laptop) = edited_by_hand(&world);
    laptop
        .edit_manifest(PRIVATE, "")
        .chmod(".gitconfig", 0o644)
        .live(".gitconfig", "newer\n")
        .live(".zshrc", "newer\n");

    let status = laptop.ok(&["status"]);
    let out = laptop.ok(&["capture", "--yes"]);
    let named = laptop.ok(&["capture", "--yes", ".gitconfig"]);

    assert!(
        status.contains("\nCan't capture or apply yet:\n  ~/.gitconfig: its permission in dotlens.toml isn't committed; commit it or discard it first\n"),
        "{status}"
    );
    assert!(out.contains(LEFT_OUT), "{out}");
    assert!(out.ends_with("Captured 1 file.\n"), "{out}");
    assert_eq!(
        laptop.git(&["show", "--name-only", "--format=", "HEAD"]),
        "base/.zshrc\n"
    );
    assert!(named.contains(LEFT_OUT), "{named}");
    assert!(named.ends_with("\nNothing to capture.\n"), "{named}");
}

#[test]
fn an_apply_leaves_out_a_file_whose_permission_isnt_committed_and_writes_the_rest() {
    let world = World::new();
    let (mini, laptop) = edited_by_hand(&world);
    mini.live(".gitconfig", "newer\n").live(".zshrc", "newer\n");
    mini.ok(&["capture", "--yes"]);
    mini.ok(&["push", "--yes"]);
    laptop.ok(&["pull"]);
    laptop.edit_manifest(PRIVATE, "");

    let out = laptop.ok(&["apply", "--yes"]);
    let named = laptop.ok(&["apply", "--yes", ".gitconfig"]);

    assert!(out.contains(LEFT_OUT), "{out}");
    assert!(out.contains("Applied 1 file."), "{out}");
    assert_eq!(laptop.read_live(".zshrc").as_deref(), Some("newer\n"));
    assert!(named.contains(LEFT_OUT), "{named}");
    assert!(named.ends_with("\nNothing to apply.\n"), "{named}");
    assert_ne!(laptop.read_live(".gitconfig").as_deref(), Some("newer\n"));
    assert_eq!(laptop.mode(".gitconfig"), 0o600);
}

#[test]
fn settling_a_conflict_leaves_out_a_file_whose_permission_isnt_committed() {
    for (flag, command, done) in [
        ("--keep-live", "capture", "Captured 1 file."),
        ("--take-snapshot", "apply", "Applied 1 file."),
        ("--merge", "apply", "Merged and captured 1 file."),
    ] {
        let world = World::new();
        let (mini, laptop) = edited_by_hand(&world);
        both_edited(&mini, &laptop);
        laptop.edit_manifest(PRIVATE, "");
        let before = laptop.read_live(".gitconfig");

        let out = laptop.ok(&[command, "--yes", flag, ".gitconfig", flag, ".zshrc"]);

        assert!(out.contains(LEFT_OUT), "{flag}: {out}");
        assert!(out.contains(done), "{flag}: {out}");
        assert_eq!(laptop.read_live(".gitconfig"), before, "{flag}");
        assert_eq!(laptop.mode(".gitconfig"), 0o600, "{flag}");

        // Committed, it goes through.
        laptop.git(&["commit", "-qam", "By hand"]);
        let out = laptop.ok(&[command, "--yes", flag, ".gitconfig"]);
        assert!(out.contains(done), "{flag}, committed: {out}");
    }
}
