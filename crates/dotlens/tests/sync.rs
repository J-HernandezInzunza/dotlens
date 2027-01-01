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

    #[track_caller]
    fn ok(&self, args: &[&str]) -> String {
        let run = self.run(args);
        assert_eq!(run.err, None, "dotlens {}\n{}", args.join(" "), run.out);
        run.out
    }

    /// Init with a remote, capture what's tracked, and push.
    #[track_caller]
    fn publish(&self) {
        self.publish_as("base");
    }

    /// [`Machine::publish`] with a name for the profile.
    #[track_caller]
    fn publish_as(&self, profile: &str) {
        self.ok(&["init", "--machine", "mini", "--profile", profile, "--yes"]);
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

    // The profile's name: the one offered; pi: yes; .zshrc: no; .gitconfig: yes.
    let run = mini.answer(&["init", "--machine", "mini"], "\ny\nn\ny\n");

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

    let run = mini.answer(&["init", "--machine", "mini"], "\ny\nn\n");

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
fn init_offers_the_single_files_people_keep_most() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".bashrc", "export A=1\n")
        .live(".config/starship.toml", "add_newline = false\n")
        .live(".vimrc", "set number\n")
        .live(".tmux.conf", "set -g mouse on\n");

    mini.ok(&["init", "--machine", "mini", "--yes"]);
    mini.ok(&["capture", "--yes"]);

    for path in [".bashrc", ".config/starship.toml", ".vimrc", ".tmux.conf"] {
        assert!(mini.repo().join("base").join(path).is_file(), "{path}");
    }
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
    assert!(mini.ok(&["status"]).contains("profile personal\n"));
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

/// Everything in the machine's home but dotlens's own folders and the data repo: each path with
/// what it holds.
fn home_files(machine: &Machine) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    let mut folders = vec![machine.env.home.clone()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let own = [
                &machine.env.config_dir,
                &machine.env.state_dir,
                &machine.repo(),
            ];
            if own.contains(&&path) {
                continue;
            }
            match path.is_dir() {
                true => folders.push(path),
                false => files.push((path.clone(), fs::read_to_string(path).unwrap())),
            }
        }
    }
    files.sort();
    files
}

/// `mini`, which published a `.zshrc` and a `.gitconfig` in the profile `work`.
#[track_caller]
fn mini_at_work(world: &World) -> Machine<'_> {
    let mini = world.machine("mini");
    mini.live(".zshrc", "z\n").live(".gitconfig", "work\n");
    mini.publish_as("work");
    mini
}

#[test]
fn clone_asks_with_the_only_profile_as_the_default() {
    let world = World::new();
    mini_at_work(&world);
    let laptop = world.machine("laptop");

    let run = laptop.answer(&["clone", world.hub_url(), "--machine", "laptop"], "\n");

    assert_eq!(run.err, None, "{}", run.out);
    insta::assert_snapshot!(run.out);
    let named = world.machine("named");
    let run = named.answer(&["clone", world.hub_url()], "work\n");
    assert_eq!(run.err, None, "{}", run.out);
    assert!(run.out.contains("· profile work\n"), "{}", run.out);
}

#[test]
fn clone_creates_a_new_profile_on_a_yes() {
    let world = World::new();
    let mini = mini_at_work(&world);
    let laptop = world.machine("laptop");
    laptop.live(".zshrc", "mine\n").live(".config/app/a", "a\n");
    let before = home_files(&laptop);

    let clone = ["clone", world.hub_url(), "--machine", "laptop"];
    let run = laptop.answer(&clone, "personal\ny\n");

    assert_eq!(run.err, None, "{}", run.out);
    insta::assert_snapshot!(run.out);
    assert_eq!(home_files(&laptop), before);
    let subject = git(&laptop.repo(), &["log", "-1", "--format=%s"]);
    assert_eq!(subject, "Add profile personal\n");

    laptop.ok(&["track", "~/.zshrc", "--yes"]);
    laptop.ok(&["push", "--yes"]);
    let pulled = mini.ok(&["pull"]);
    assert!(pulled.contains("Add profile personal"), "{pulled}");
    let status = mini.ok(&["status"]);
    assert!(status.contains("· profile work\n"), "{status}");
    assert!(
        status.ends_with("Everything is in sync (2 files).\n"),
        "{status}"
    );
    assert_eq!(mini.read_live(".zshrc").as_deref(), Some("z\n"));
}

#[test]
fn clone_asks_again_after_a_no_or_a_name_it_cant_use() {
    let world = World::new();
    mini_at_work(&world);
    let laptop = world.machine("laptop");

    let run = laptop.answer(
        &["clone", world.hub_url(), "--machine", "laptop"],
        "wrok\n\nmy laptop\nWork\npersonal\nyes\n",
    );

    assert_eq!(run.err, None, "{}", run.out);
    insta::assert_snapshot!(run.out);
    assert!(!laptop.manifest().contains("wrok"));
}

#[test]
fn clone_stops_at_the_end_of_input_and_leaves_nothing() {
    let world = World::new();
    mini_at_work(&world);
    let laptop = world.machine("laptop");

    for answers in ["", "personal\n", "personal\nn\n", "my laptop\n"] {
        let run = laptop.answer(&["clone", world.hub_url()], answers);
        assert_eq!(
            run.err.as_deref(),
            Some("no profile chosen; nothing set up"),
            "{answers:?}: {}",
            run.out
        );
        assert_eq!(fs::read_dir(&laptop.env.home).unwrap().count(), 0);
    }
    let run = laptop.answer(&["clone", world.hub_url()], "\n");
    assert_eq!(run.err, None, "{}", run.out);
}

#[test]
fn clone_with_several_profiles_asks_which_one_this_machine_uses() {
    let world = World::new();
    mini_with_two(&world);
    let laptop = world.machine("laptop");
    let phone = world.machine("phone");

    let refused = laptop.run(&["clone", world.hub_url(), "--machine", "laptop"]);
    let none = laptop.answer(&["clone", world.hub_url()], "\n");
    assert!(
        !laptop.repo().exists(),
        "a refused clone leaves nothing behind"
    );
    let chosen = phone.answer(&["clone", world.hub_url(), "--machine", "phone"], "work\n");

    insta::assert_snapshot!(refused.err.unwrap());
    assert_eq!(none.err.unwrap(), "no profile chosen; nothing set up");
    assert_eq!(chosen.err, None, "{}", chosen.out);
    insta::assert_snapshot!(chosen.out);
    let new = laptop.answer(&["clone", world.hub_url()], "studio\ny\n");
    assert_eq!(new.err, None, "{}", new.out);
    assert!(new.out.contains("· profile studio\n"), "{}", new.out);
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

    #[track_caller]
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

// Profiles

/// `mini`, which uses `personal`: `~/.zshrc`, and a `~/.gitconfig` that `work` has too, pushed.
#[track_caller]
fn mini_with_two(world: &World) -> Machine<'_> {
    let mini = world.machine("mini");
    mini.live(".zshrc", "z\n").live(".gitconfig", "personal\n");
    mini.publish_as("personal");
    mini.ok(&["profile", "add", "work"]);
    mini.ok(&["profile", "use", "work", "--yes"]);
    mini.live(".gitconfig", "work\n");
    mini.ok(&["track", "~/.gitconfig", "--yes"]);
    mini.ok(&["profile", "use", "personal", "--yes"]);
    mini.ok(&["apply", "--yes"]);
    mini.ok(&["push"]);
    mini
}

/// `laptop`, a clone of the data repo that uses `profile` and has applied it.
#[track_caller]
fn laptop_with<'w>(world: &'w World, profile: &str) -> Machine<'w> {
    let laptop = world.machine("laptop");
    let machine = ["--machine", "laptop", "--profile", profile];
    laptop.ok(&[&["clone", world.hub_url()][..], &machine].concat());
    laptop.ok(&["apply", "--yes"]);
    laptop
}

/// Runs each of `commands` on `machine`, and returns them with what they printed.
fn said(machine: &Machine, commands: &[&[&str]]) -> String {
    let mut said = String::new();
    for args in commands {
        let run = machine.run(args);
        let err = run.err.map_or(String::new(), |e| format!("error: {e}\n"));
        said += &format!("$ dotlens {}\n{}{err}\n", args.join(" "), run.out);
    }
    said
}

#[test]
fn a_switch_there_and_back_shows_what_changes_and_one_apply_finishes_it() {
    let world = World::new();
    let mini = mini_with_two(&world);

    insta::assert_snapshot!(said(
        &mini,
        &[
            &["profile"],
            &["profile", "use", "work", "--yes"],
            &["capture", "--yes"],
            &["apply", "--yes"],
            &["status"],
            &["profile", "use", "personal", "--yes"],
            &["capture", "--yes"],
        ]
    ));
    assert_eq!(mini.read_live(".gitconfig").as_deref(), Some("work\n"));
    mini.ok(&["apply", "--yes"]);
    assert_eq!(mini.read_live(".gitconfig").as_deref(), Some("personal\n"));
    let shared = |path: &str| fs::read_to_string(mini.repo().join(path)).unwrap();
    assert_eq!(shared("work/.gitconfig"), "work\n");
    assert_eq!(shared("personal/.gitconfig"), "personal\n");
}

// A pull records what matches, and never which files were left as the old profile had them.
#[test]
fn a_switch_that_cant_save_its_records_says_what_comes_of_it() {
    let world = World::new();
    mini_with_two(&world);
    let laptop = laptop_with(&world, "personal");

    let out = with_state_read_only(&laptop, || laptop.ok(&["profile", "use", "work", "--yes"]));

    let (before, after) = out.split_once("This machine now uses work.\n").unwrap();
    assert!(
        before.contains("Then `dotlens apply` replaces ~/.gitconfig."),
        "{out}"
    );
    assert!(
        after.starts_with("Couldn't record the switch: can't write `[tmp]/laptop/"),
        "{out}"
    );
    let says = "\nYou may have to choose for files that `dotlens apply` would have replaced.\n";
    assert!(after.contains(says), "{out}");
    let asks = "Differs from the data repo; choose for each:\n  ~/.gitconfig";
    assert!(after.contains(asks), "{out}");
    let pulled = laptop.ok(&["pull"]);
    assert!(!pulled.contains(UNRECORDED), "{pulled}");
    let status = laptop.ok(&["status"]);
    assert!(status.contains(asks), "{status}");
}

/// A plain capture that must take nothing, then a plain apply that must leave `machine` with
/// `profile`'s contents of `~/.gitconfig` and nothing to choose.
#[track_caller]
fn finishes_the_switch_to(machine: &Machine, profile: &str) {
    let head = git(&machine.repo(), &["rev-parse", "HEAD"]);
    machine.ok(&["capture", "--yes"]);
    assert_eq!(git(&machine.repo(), &["rev-parse", "HEAD"]), head);
    machine.ok(&["apply", "--yes"]);
    let here = machine.read_live(".gitconfig").unwrap();
    assert_eq!(here, format!("{profile}\n"));
    let status = machine.ok(&["status"]);
    assert!(status.contains("Everything is in sync"), "{status}");
}

#[test]
fn a_change_from_another_machine_not_applied_yet_doesnt_get_in_the_way_of_a_switch() {
    let world = World::new();
    let mini = mini_with_two(&world);
    let laptop = laptop_with(&world, "personal");
    laptop.live(".gitconfig", "personal, newer\n");
    laptop.ok(&["capture", "--yes"]);
    laptop.ok(&["push"]);
    mini.ok(&["pull"]);

    mini.ok(&["profile", "use", "work", "--yes"]);

    finishes_the_switch_to(&mini, "work");
}

#[test]
fn switching_twice_without_applying_leaves_only_an_apply() {
    let world = World::new();
    let mini = mini_with_two(&world);
    mini.ok(&["profile", "add", "studio"]);
    mini.ok(&["profile", "use", "studio", "--yes"]);
    mini.live(".gitconfig", "studio\n");
    mini.ok(&["track", "~/.gitconfig", "--yes"]);
    mini.ok(&["profile", "use", "personal", "--yes"]);
    mini.ok(&["apply", "--yes"]);

    mini.ok(&["profile", "use", "work", "--yes"]);
    mini.ok(&["profile", "use", "studio", "--yes"]);

    finishes_the_switch_to(&mini, "studio");
}

#[test]
fn a_switch_from_a_profile_removed_on_another_machine_leaves_only_an_apply() {
    let world = World::new();
    let mini = mini_with_two(&world);
    let laptop = laptop_with(&world, "work");
    mini.ok(&["profile", "remove", "work", "--yes"]);
    mini.ok(&["push"]);
    for _ in 0..2 {
        assert!(
            laptop
                .run(&["pull"])
                .err
                .unwrap()
                .contains("`work` isn't in")
        );
    }

    laptop.ok(&["profile", "use", "personal", "--yes"]);

    finishes_the_switch_to(&laptop, "personal");
}

#[test]
fn use_asks_and_names_the_changes_that_arent_captured() {
    let world = World::new();
    let mini = mini_with_two(&world);
    mini.live(".gitconfig", "edited\n")
        .live(".zshrc", "edited\n");

    let no = mini.answer(&["profile", "use", "work"], "n\n");
    assert!(mini.ok(&["status"]).contains("· profile personal\n"));
    let unasked = mini.run(&["profile", "use", "work"]);
    let yes = mini.answer(&["profile", "use", "work"], "y\n");

    insta::assert_snapshot!(no.out);
    assert_eq!(
        unasked.err.unwrap(),
        "nothing written: there's no terminal to confirm on; run again with --yes"
    );
    insta::assert_snapshot!(yes.out);
    mini.ok(&["capture", "--yes"]);
    let shared = fs::read_to_string(mini.repo().join("work/.gitconfig")).unwrap();
    assert_eq!(shared, "work\n");
    assert_eq!(mini.read_live(".gitconfig").as_deref(), Some("edited\n"));
}

#[test]
fn add_copies_on_a_yes_and_starts_empty_otherwise() {
    let world = World::new();
    let mini = mini_with_two(&world);

    let copied = mini.answer(&["profile", "add", "laptop"], "y\n");
    insta::assert_snapshot!(copied.out);
    let empty = mini.answer(&["profile", "add", "studio"], "\n");
    assert!(
        empty.out.contains("Added profile studio, empty."),
        "{}",
        empty.out
    );
    let taken = mini.answer(&["profile", "add", "work"], "y\n");
    assert_eq!(taken.out, "", "refused before it asks");
    assert_eq!(taken.err.unwrap(), "there's already a profile `work`");

    let mut all = said(
        &mini,
        &[
            &["profile", "add", "other"],
            &["profile", "add", "mini", "--copy"],
            &["profile"],
        ],
    );
    let switched = mini.ok(&["profile", "use", "mini", "--yes"]);
    assert!(
        switched.ends_with("Everything is in sync (2 files).\n"),
        "{switched}"
    );
    all += &said(
        &mini,
        &[&["profile", "use", "studio", "--yes"], &["profile"]],
    );
    // Nothing tracked to copy, so there's nothing to ask.
    let nothing = mini.answer(&["profile", "add", "next"], "");
    assert!(!nothing.out.contains('?'), "{}", nothing.out);
    insta::assert_snapshot!(all);
}

// The scan looks at every line a push sends, and the copy is all new lines.
#[test]
fn a_secret_allowed_in_one_profile_is_allowed_in_its_copy() {
    let world = World::new();
    let mini = world.machine("mini");
    let token = format!("ghp_{}", "a1B2".repeat(9));
    mini.live(".zshrc", &format!("export GITHUB_TOKEN={token}\n"));
    mini.publish();
    let plan = mini.ok(&["capture", "--yes"]);
    let allow: Vec<&str> = plan
        .lines()
        .map(str::trim)
        .filter(|line| {
            ["[[secrets", "file =", "rule =", "fingerprint ="]
                .iter()
                .any(|start| line.starts_with(start))
        })
        .collect();
    assert_eq!(allow.len(), 4, "{plan}");
    let manifest = format!("{}\n{}\n", mini.manifest(), allow.join("\n"));
    write(&mini.repo().join("dotlens.toml"), &manifest);
    git(&mini.repo(), &["commit", "-qam", "Allow it"]);
    mini.ok(&["capture", "--yes"]);
    mini.ok(&["push"]);

    mini.ok(&["profile", "add", "work", "--copy"]);

    mini.ok(&["push"]);
}

#[test]
fn remove_shows_what_goes_and_asks() {
    let world = World::new();
    let mini = mini_with_two(&world);
    write(&mini.repo().join("work/notes"), "x\n");
    git(&mini.repo(), &["add", "-A"]);
    git(&mini.repo(), &["commit", "-q", "-m", "notes"]);

    let no = mini.answer(&["profile", "remove", "work"], "n\n");
    assert!(no.out.ends_with("Nothing removed.\n"), "{}", no.out);
    assert!(mini.repo().join("work/.gitconfig").exists());
    let yes = mini.answer(&["profile", "remove", "work"], "y\n");

    insta::assert_snapshot!(yes.out);
    assert!(!mini.repo().join("work/.gitconfig").exists());
    mini.ok(&["profile", "add", "empty"]);
    insta::assert_snapshot!(said(
        &mini,
        &[
            &["profile", "remove", "empty", "--yes"],
            &["profile", "remove", "personal", "--yes"],
        ]
    ));
}

#[test]
fn a_profile_removed_on_one_machine_is_replaced_on_the_other() {
    let world = World::new();
    let mini = mini_with_two(&world);
    let laptop = laptop_with(&world, "work");
    mini.ok(&["profile", "remove", "work", "--yes"]);
    mini.ok(&["push"]);

    insta::assert_snapshot!(said(
        &laptop,
        &[
            &["pull"],
            &["status"],
            &["profile", "add", "other"],
            &["profile"],
            &["profile", "use", "personal", "--yes"],
        ]
    ));
    assert_eq!(laptop.read_live(".gitconfig").as_deref(), Some("work\n"));
}

/// `mini`, with `~/.claude` in both `personal` and `work`, and a `settings.json` that only
/// `personal` has captured.
#[track_caller]
fn mini_with_claude(world: &World) -> Machine<'_> {
    let mini = world.machine("mini");
    mini.live(".claude/CLAUDE.md", "hi\n");
    mini.publish_as("personal");
    mini.ok(&["profile", "add", "work", "--copy"]);
    mini.live(SETTINGS, "{}\n");
    // `work` tracks the file too, but has no copy, so a plain capture takes it.
    mini.ok(&["capture", "--yes"]);
    assert!(mini.repo().join("personal").join(SETTINGS).exists());
    mini
}

const SETTINGS: &str = ".claude/settings.json";

// The records can't tell a file the other profile left here from one made here: both are new.
#[test]
fn a_plain_capture_after_a_switch_leaves_the_other_profiles_new_file_until_its_named() {
    let world = World::new();
    let mini = mini_with_claude(&world);
    let shared = mini.repo().join("work").join(SETTINGS);
    mini.ok(&["profile", "use", "work", "--yes"]);

    let left = mini.ok(&["capture", "--yes"]);
    assert!(!shared.exists(), "{left}");
    insta::assert_snapshot!(left);
    let skipped = mini.answer(&["capture"], "s\n");
    assert!(!shared.exists(), "{}", skipped.out);
    insta::assert_snapshot!(skipped.out);

    mini.ok(&["capture", "~/.claude/settings.json", "--yes"]);
    assert!(shared.exists());
}

#[test]
fn a_file_deleted_in_one_profile_isnt_captured_there_again_from_the_other() {
    let world = World::new();
    let mini = mini_with_claude(&world);
    mini.ok(&["profile", "use", "work", "--yes"]);
    mini.ok(&["capture", "~/.claude/settings.json", "--yes"]);
    fs::remove_file(mini.env.home.join(SETTINGS)).unwrap();
    mini.ok(&["capture", "--yes"]);
    mini.ok(&["profile", "use", "personal", "--yes"]);
    mini.ok(&["apply", "--yes"]);
    assert!(mini.read_live(SETTINGS).is_some());
    mini.ok(&["profile", "use", "work", "--yes"]);

    let left = mini.ok(&["capture", "--yes"]);

    assert!(!mini.repo().join("work").join(SETTINGS).exists(), "{left}");
}

// A tracked file that isn't in a folder can't be ignored, only untracked.
#[test]
fn a_whole_tracked_file_the_other_profile_has_is_asked_about_without_ignore() {
    let world = World::new();
    let mini = mini_with_two(&world);
    mini.ok(&["profile", "use", "work", "--yes"]);
    let entry = "\n[[entry]]\nprofile = \"work\"\ntarget = \"~/.zshrc\"\n";
    write(
        &mini.repo().join("dotlens.toml"),
        &(mini.manifest() + entry),
    );
    git(&mini.repo(), &["commit", "-qam", "By hand"]);

    let asked = mini.answer(&["capture"], "i\nt\ny\n");

    assert_eq!(asked.err, None, "{}", asked.out);
    let question = "New file ~/.zshrc, which personal has too: [t]rack or [s]kip?";
    assert_eq!(asked.out.matches(question).count(), 2, "{}", asked.out);
    assert!(mini.repo().join("work/.zshrc").exists());
}

#[test]
fn a_machine_set_up_again_leaves_the_other_profiles_new_file() {
    let world = World::new();
    let mini = mini_with_claude(&world);
    mini.ok(&["push"]);
    fs::remove_dir_all(mini.repo()).unwrap();
    fs::remove_file(mini.env.config_dir.join("config.toml")).unwrap();

    mini.ok(&["clone", world.hub_url(), "--profile", "work"]);
    let left = mini.ok(&["capture", "--yes"]);

    assert!(!mini.repo().join("work").join(SETTINGS).exists(), "{left}");
}

// Both profiles take every file then, and neither has one.
#[test]
fn a_profile_copied_before_the_first_capture_doesnt_hold_it_back() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.live(".zshrc", "z\n").live(".claude/CLAUDE.md", "hi\n");
    mini.ok(&["init", "--profile", "personal", "--yes"]);
    mini.ok(&["profile", "add", "work", "--copy"]);

    let captured = mini.ok(&["capture", "--yes"]);

    assert!(captured.contains("Captured 2 files."), "{captured}");
}

/// `mini`, about to go from `work` to `personal`, with a file of each kind in `~/.config/app`:
/// `other` has another version in `personal`, `new` is only there, `left` is only in `work`,
/// `edited` has a change that isn't captured, and `folder` is a folder in `personal`.
#[track_caller]
fn mini_with_each_kind(world: &World) -> Machine<'_> {
    let mini = world.machine("mini");
    mini.ok(&["init", "--machine", "mini", "--profile", "work"]);
    for name in ["edited", "folder", "left", "other"] {
        mini.live(&format!(".config/app/{name}"), "work\n");
    }
    mini.ok(&["track", "~/.config/app", "--yes"]);
    let entry =
        "\n[profiles.personal]\n\n[[entry]]\nprofile = \"personal\"\ntarget = \"~/.config/app\"\n";
    write(
        &mini.repo().join("dotlens.toml"),
        &(mini.manifest() + entry),
    );
    for name in ["edited", "folder/inside", "new", "other"] {
        let path = mini.repo().join("personal/.config/app").join(name);
        write(&path, "personal\n");
    }
    git(&mini.repo(), &["add", "-A"]);
    git(&mini.repo(), &["commit", "-qm", "By hand"]);
    mini.live(".config/app/edited", "mine\n");
    mini
}

#[test]
fn a_switch_says_what_happens_to_each_kind_of_file() {
    let world = World::new();
    let mini = mini_with_each_kind(&world);

    let switched = mini.answer(&["profile", "use", "personal"], "y\n");

    insta::assert_snapshot!(switched.out);
}

// This machine's records of `work` are old, and `personal` has written the file since. Compared
// with them, the contents of `personal` would read as a change to capture into `work`.
#[test]
fn a_machine_set_up_again_with_another_profile_doesnt_trust_its_old_records() {
    let world = World::new();
    let mini = mini_with_two(&world);
    fs::remove_dir_all(mini.repo()).unwrap();
    fs::remove_file(mini.env.config_dir.join("config.toml")).unwrap();

    mini.ok(&["clone", world.hub_url(), "--profile", "work"]);
    mini.ok(&["capture", "--yes"]);

    let shared = fs::read_to_string(mini.repo().join("work/.gitconfig")).unwrap();
    assert_eq!(shared, "work\n");
    let status = mini.ok(&["status"]);
    assert!(status.contains("~/.gitconfig"), "{status}");
}

// What it says before the question is what `apply` then does.
#[test]
fn use_says_what_an_apply_will_write_before_it_asks() {
    let world = World::new();
    let mini = mini_with_two(&world);
    mini.ok(&["profile", "use", "work", "--yes"]);
    mini.ok(&["apply", "--yes"]);
    for name in ["a", "b", "c", "d", "e"] {
        mini.live(&format!(".config/app/{name}"), "x\n");
    }
    mini.ok(&["track", "~/.config/app", "--yes"]);
    mini.ok(&["profile", "use", "personal", "--yes"]);
    mini.ok(&["apply", "--yes"]);
    fs::remove_dir_all(mini.env.home.join(".config/app")).unwrap();

    let asked = mini.answer(&["profile", "use", "work"], "y\n");

    let says = "\nThen `dotlens apply` replaces ~/.gitconfig and adds ~/.config/app/a, ~/.config/app/b, ~/.config/app/c and 2 more.\n";
    let (before, after) = asked.out.split_once("Switch to work?").unwrap();
    assert!(before.contains(says), "{before}");
    assert!(after.contains("~/.config/app/e  not on this machine yet"));
    let applied = mini.ok(&["apply", "--yes"]);
    assert!(applied.contains("Applied 6 files."), "{applied}");
}

#[test]
fn a_file_never_synced_here_is_listed_apart_from_one_changed_on_both_sides() {
    let world = World::new();
    let mini = mini_with_two(&world);
    let phone = world.machine("phone");
    phone.live(".gitconfig", "phone\n");
    phone.ok(&[
        "clone",
        world.hub_url(),
        "--machine",
        "phone",
        "--profile",
        "personal",
    ]);
    phone.ok(&["apply", "--yes"]);
    phone.live(".zshrc", "phone\n");
    mini.capture_and_push(".zshrc", "mini\n");
    phone.ok(&["pull"]);

    insta::assert_snapshot!(phone.ok(&["status"]));
    let capture = phone.ok(&["capture", "--yes"]);
    assert!(
        capture.contains("  2 files waiting for your choice (see `dotlens status`)\n"),
        "{capture}"
    );
}

#[test]
fn profile_list_is_profile() {
    let world = World::new();
    let mini = mini_with_two(&world);

    assert_eq!(mini.ok(&["profile", "list"]), mini.ok(&["profile"]));
}

/// Lists `profiles` in the machine's config by hand, as 0.1.0 could write it.
fn use_by_hand(machine: &Machine, profiles: &str) {
    let path = machine.env.config_dir.join("config.toml");
    let text = fs::read_to_string(&path).unwrap();
    let line = text
        .lines()
        .find(|line| line.starts_with("profiles"))
        .unwrap();
    fs::write(
        &path,
        text.replace(line, &format!("profiles = [{profiles}]")),
    )
    .unwrap();
}

#[test]
fn a_config_with_two_profiles_works_until_the_machine_switches() {
    let world = World::new();
    let mini = mini_with_two(&world);
    mini.ok(&["profile", "add", "extra"]);
    use_by_hand(&mini, r#""personal", "extra""#);

    mini.live(".zshrc", "z2\n").live(".npmrc", "n\n");
    mini.ok(&["capture", "--yes"]);
    mini.ok(&["track", "~/.npmrc", "--profile", "extra", "--yes"]);
    let status = mini.ok(&["status"]);
    assert!(status.contains("· profiles personal, extra\n"), "{status}");
    assert!(
        status.contains("Everything is in sync (3 files)."),
        "{status}"
    );

    insta::assert_snapshot!(said(
        &mini,
        &[
            &["profile"],
            &["profile", "use", "extra", "--yes"],
            &["profile"],
        ]
    ));
}

#[test]
fn two_profiles_that_overlap_are_refused_with_the_way_out() {
    let world = World::new();
    let mini = mini_with_two(&world);
    use_by_hand(&mini, r#""personal", "work""#);

    insta::assert_snapshot!(said(
        &mini,
        &[&["status"], &["profile", "use", "personal", "--yes"]]
    ));
}

#[test]
fn track_in_a_profile_this_machine_doesnt_use_names_the_command() {
    let world = World::new();
    let mini = mini_with_two(&world);
    mini.live(".npmrc", "x\n");

    let run = mini.run(&["track", "~/.npmrc", "--profile", "work", "--yes"]);

    assert_eq!(
        run.err.unwrap(),
        "this machine doesn't use profile `work`; `dotlens profile use work` switches to it"
    );
}

// The command it could name wouldn't work: the machine isn't set up.
#[test]
fn clone_with_a_profile_that_isnt_there_names_the_ones_that_are() {
    let world = World::new();
    mini_with_two(&world);
    let laptop = world.machine("laptop");

    let run = laptop.run(&["clone", world.hub_url(), "--profile", "wrok"]);

    assert_eq!(
        run.err.unwrap(),
        "dotlens.toml has no profile `wrok`; it has personal, work"
    );
    assert!(!laptop.repo().exists());
    // On a terminal too: naming it is a typo more often than a wish for a new one.
    let asked = laptop.answer(&["clone", world.hub_url(), "--profile", "wrok"], "y\n");
    assert_eq!(asked.out, "");
    assert!(asked.err.unwrap().contains("no profile `wrok`"));
    assert!(!laptop.repo().exists());
}

/// A plain capture on `mini`, which must leave what's shared at `repo_path` alone.
#[track_caller]
fn assert_capture_leaves(mini: &Machine, repo_path: &str) {
    let status = mini.ok(&["status"]);
    let differs = "Differs from the data repo; choose for each:\n  ~/.gitconfig";
    assert!(status.contains(differs), "{status}");
    mini.ok(&["capture", "--yes"]);
    let shared = fs::read_to_string(mini.repo().join(repo_path)).unwrap();
    assert_eq!(shared, "personal\n");
}

// `untrack` drops the sync record only on the machine it runs on. If the other machine kept its
// record, an older edit there would read as made since the file was tracked again.
#[test]
fn a_file_untracked_and_tracked_again_elsewhere_keeps_the_shared_version() {
    let world = World::new();
    let mini = mini_with_two(&world);
    let laptop = laptop_with(&world, "personal");
    mini.live(".gitconfig", "mine\n");
    laptop.ok(&["untrack", "~/.gitconfig", "--yes"]);
    laptop.ok(&["push"]);
    mini.ok(&["pull"]);

    laptop.ok(&["track", "~/.gitconfig", "--yes"]);
    laptop.ok(&["push"]);
    mini.ok(&["pull"]);

    assert_capture_leaves(&mini, "personal/.gitconfig");
}

// Status fails on the pattern, and with it recording what matches.
#[test]
fn a_file_untracked_beside_a_bad_pattern_and_tracked_again_keeps_the_shared_version() {
    let world = World::new();
    let mini = mini_with_two(&world);
    let laptop = laptop_with(&world, "personal");
    mini.live(".gitconfig", "mine\n")
        .live(".config/app/a", "a\n");
    laptop.ok(&["untrack", "~/.gitconfig", "--yes"]);
    let good = laptop.manifest();
    let bad =
        "\n[[entry]]\nprofile = \"personal\"\ntarget = \"~/.config/app\"\nignore = [\"{a\"]\n";
    let push = |manifest: &str| {
        write(&laptop.repo().join("dotlens.toml"), manifest);
        git(&laptop.repo(), &["commit", "-qam", "By hand"]);
        git(&laptop.repo(), &["push", "-q"]);
    };
    push(&format!("{good}{bad}"));
    let err = mini.run(&["pull"]).err.unwrap();
    assert!(err.contains("isn't a valid pattern"), "{err}");

    push(&good);
    laptop.ok(&["track", "~/.gitconfig", "--yes"]);
    laptop.ok(&["push"]);
    mini.ok(&["pull"]);

    assert_capture_leaves(&mini, "personal/.gitconfig");
}

// The names at setup

#[test]
fn init_asks_for_the_first_profiles_name_and_says_what_its_for() {
    let world = World::new();
    let mini = world.machine("mini");
    let named = mini.answer(&["init", "--machine", "mini"], "work\n");
    insta::assert_snapshot!(named.out);

    for (machine, args, answers, profile) in [
        ("enter", &["init"][..], "\n", "personal"),
        ("flag", &["init", "--profile", "studio"], "", "studio"),
        ("yes", &["init", "--yes"], "", "base"),
    ] {
        let machine = world.machine(machine);
        let run = machine.answer(args, answers);
        assert_eq!(run.err, None, "{}", run.out);
        let manifest = machine.manifest();
        let named = format!("[profiles.{profile}]");
        assert!(manifest.contains(&named), "{args:?}: {manifest}");
        assert_eq!(run.out.contains('['), answers == "\n", "{}", run.out);
    }
    let script = world.machine("script");
    script.ok(&["init"]);
    assert!(script.manifest().contains("[profiles.base]"));
}

#[test]
fn init_with_a_name_it_cant_use_creates_nothing() {
    let world = World::new();
    let mini = world.machine("mini");

    let run = mini.answer(&["init"], "my mac\n");

    assert_eq!(
        run.err.unwrap(),
        "profile name `my mac` must be letters, digits, `-` or `_`, starting with a letter or digit"
    );
    assert!(!mini.repo().exists());
    assert!(!mini.env.config_dir.exists());
}

#[test]
fn init_refuses_before_it_asks() {
    let world = World::new();
    let mini = world.machine("mini");
    mini.ok(&["init"]);

    let run = mini.answer(&["init", "~/other"], "work\n");

    assert_eq!(run.out, "");
    assert!(run.err.unwrap().contains("already set up"));
}
