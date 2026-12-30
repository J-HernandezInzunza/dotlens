//! The CLI end to end, in fixture homes: a temp folder with `home/`, a data repo with a real
//! `git init`, and the state folder, all passed through `Env`. No test touches the real home.

mod common;

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use common::{Run, git, run_cli, write, write_script};
use dotlens_core::{Env, FixedClock};
use tempfile::TempDir;

const MANIFEST: &str = r#"version = 1

[profiles.base]

[[entry]]
profile = "base"
target = "~/.zshrc"

[[entry]]
profile = "base"
target = "~/.config/app"
"#;

struct Fixture {
    dir: TempDir,
    env: Env,
    repo: PathBuf,
}

impl Fixture {
    fn new(manifest: &str, profiles: &[&str]) -> Fixture {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let env = Env::from_vars(|name| (name == "HOME").then(|| OsString::from(&home))).unwrap();
        // Backup ids are timestamps; a fixed clock keeps them the same in every run.
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_765_000_000);
        let env = Env {
            clock: Arc::new(FixedClock(at)),
            ..env
        };
        let repo = dir.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        let no_hooks = repo.join(".git/no-hooks");
        fs::create_dir_all(&no_hooks).unwrap();
        for (key, value) in [
            ("user.name", "Test"),
            ("user.email", "test@example.com"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", no_hooks.to_str().unwrap()),
        ] {
            git(&repo, &["config", key, value]);
        }
        fs::write(repo.join("dotlens.toml"), manifest).unwrap();
        git(&repo, &["add", "dotlens.toml"]);
        git(&repo, &["commit", "-q", "-m", "manifest"]);
        let profiles: Vec<String> = profiles.iter().map(|p| format!("\"{p}\"")).collect();
        let config = format!(
            "repo = \"{}\"\nmachine = \"mini\"\nprofiles = [{}]\n",
            repo.display(),
            profiles.join(", ")
        );
        fs::create_dir_all(&env.config_dir).unwrap();
        fs::write(env.config_dir.join("config.toml"), config).unwrap();
        Fixture { dir, env, repo }
    }

    fn live(&self, relative: &str, contents: &str) -> &Fixture {
        write(&self.env.home.join(relative), contents);
        self
    }

    /// Sets `capture_on_track` in this machine's config.
    fn capture_on_track(&self, on: bool) -> &Fixture {
        let path = self.env.config_dir.join("config.toml");
        let config = fs::read_to_string(&path).unwrap();
        fs::write(path, format!("{config}capture_on_track = {on}\n")).unwrap();
        self
    }

    fn read_live(&self, relative: &str) -> Option<String> {
        fs::read_to_string(self.env.home.join(relative)).ok()
    }

    /// Commits a snapshot as another machine's capture would.
    fn snapshot_from(&self, machine: &str, repo_path: &str, contents: &str) -> &Fixture {
        write(&self.repo.join(repo_path), contents);
        git(&self.repo, &["add", "-A"]);
        let message = format!("Capture from {machine}\n\nMachine: {machine}");
        git(&self.repo, &["commit", "-q", "-m", &message]);
        self
    }

    fn manifest(&self) -> String {
        fs::read_to_string(self.repo.join("dotlens.toml")).unwrap()
    }

    fn commits(&self) -> usize {
        git(&self.repo, &["rev-list", "--count", "HEAD"])
            .trim()
            .parse()
            .unwrap()
    }

    /// Runs without a terminal, as a script would.
    fn run(&self, args: &[&str]) -> Run {
        self.run_with(args, None)
    }

    /// Runs as if on a terminal, answering each question with the next line of `answers`.
    fn answer(&self, args: &[&str], answers: &str) -> Run {
        self.run_with(args, Some(answers))
    }

    fn run_with(&self, args: &[&str], answers: Option<&str>) -> Run {
        run_cli(&self.env, &self.env.home, args, answers, self.dir.path())
    }

    fn ok(&self, args: &[&str]) -> String {
        let run = self.run(args);
        assert_eq!(run.err, None, "{}", run.out);
        run.out
    }
}

/// A fixture where every path under `~/.config/app` is in a different state, captured once so
/// this machine has bases.
fn every_state() -> Fixture {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".zshrc", "export A=1\n")
        .live(".config/app/clean.toml", "same = true\n")
        .live(".config/app/edited.toml", "a = 1\n")
        .live(".config/app/theirs.toml", "b = 1\n")
        .live(".config/app/both.toml", "c = 1\n")
        .live(".config/app/gone-there.toml", "d = 1\n")
        .live(".config/app/gone-here.toml", "e = 1\n");
    // New files in a folder are only captured unasked when named.
    let mut first = vec!["capture", "--yes", "~/.zshrc"];
    let names = [
        "clean",
        "edited",
        "theirs",
        "both",
        "gone-there",
        "gone-here",
    ]
    .map(|name| format!("~/.config/app/{name}.toml"));
    first.extend(names.iter().map(String::as_str));
    fx.ok(&first);

    fx.live(".config/app/edited.toml", "a = 2\n")
        .live(".config/app/both.toml", "c = mine\n")
        .live(".config/app/new.toml", "n = 1\n");
    fs::remove_file(fx.env.home.join(".config/app/gone-here.toml")).unwrap();
    fx.snapshot_from("laptop", "base/.config/app/theirs.toml", "b = 2\n")
        .snapshot_from("laptop", "base/.config/app/both.toml", "c = theirs\n")
        .snapshot_from("laptop", "base/.config/app/only-there.toml", "o = 1\n");
    fs::remove_file(fx.repo.join("base/.config/app/gone-there.toml")).unwrap();
    git(
        &fx.repo,
        &["commit", "-q", "-am", "Delete\n\nMachine: laptop"],
    );
    fx
}

// Status

#[test]
fn status_names_every_state_in_words() {
    let fx = every_state();

    let out = fx.ok(&["status"]);

    insta::assert_snapshot!(out);
}

#[test]
fn status_names_a_repo_mid_merge_and_doesnt_call_issues_in_sync() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".zshrc", "export A=1\n")
        .live(".config/app/a.toml", "a = 1\n");
    fx.ok(&["capture", "--yes", "~/.zshrc", "~/.config/app/a.toml"]);
    // A hand edit in the repo, and a merge left half done.
    write(&fx.repo.join("base/.zshrc"), "<<<<<<< ours\n");
    let merge_head = git(&fx.repo, &["rev-parse", "--git-path", "MERGE_HEAD"]);
    write(
        &fx.repo.join(merge_head.trim()),
        "0000000000000000000000000000000000000000\n",
    );

    let out = fx.ok(&["status"]);

    insta::assert_snapshot!(out);
}

#[test]
fn status_all_lists_clean_files_too() {
    let fx = every_state();

    let out = fx.ok(&["status", "--all"]);

    assert!(out.contains("~/.config/app/clean.toml"), "{out}");
    assert!(out.contains("~/.zshrc"), "{out}");
}

#[test]
fn status_with_nothing_tracked_says_how_to_start() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);

    let out = fx.ok(&["status"]);

    insta::assert_snapshot!(out);
}

#[test]
fn status_offers_a_newer_recipe() {
    let manifest = r#"version = 1

[profiles.base]

[[entry]]
profile = "base"
target = "~/.pi/agent"
recipe = { name = "pi", version = 0 }
include = ["settings.json", "old.json"]
"#;
    let fx = Fixture::new(manifest, &["base"]);
    fx.live(".pi/agent/settings.json", "{}\n");

    let out = fx.ok(&["status"]);

    insta::assert_snapshot!(out);
}

// Track and ignore

#[test]
fn track_a_recipe_folder_pins_the_recipe_and_warns_about_mixed_files() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.capture_on_track(false);
    fx.live(".pi/agent/settings.json", "{}\n")
        .live(".pi/agent/models.json", "{}\n")
        .live(".pi/agent/sessions/today.jsonl", "{}\n");

    let out = fx.ok(&["track", "~/.pi/agent"]);

    insta::assert_snapshot!(out);
    assert!(fx.manifest().contains("name = \"pi\""));
}

#[test]
fn track_inside_a_recipe_folder_opts_in_and_ignore_takes_it_back() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.capture_on_track(false);
    fx.live(".pi/agent/settings.json", "{}\n")
        .live(".pi/agent/skills/review/SKILL.md", "# Review\n");
    let tracked = fx.ok(&["track", "~/.pi/agent"]);

    let opted_in = fx.ok(&["track", "~/.pi/agent/skills"]);
    let status = fx.ok(&["status"]);
    let undone = fx.ok(&["ignore", "~/.pi/agent/skills"]);

    insta::assert_snapshot!(tracked);
    insta::assert_snapshot!(opted_in);
    assert!(
        status.contains("~/.pi/agent/skills/review/SKILL.md"),
        "{status}"
    );
    assert!(undone.contains("~/.pi/agent/skills"), "{undone}");
    assert!(!fx.ok(&["status"]).contains("SKILL.md"));
    assert!(fx.manifest().contains("added = []"), "{}", fx.manifest());
}

#[test]
fn track_a_file_in_an_untracked_folder_writes_an_allowlist_entry() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.capture_on_track(false);
    fx.live(".config/ghostty/config", "font-size = 13\n")
        .live(".config/ghostty/themes/dusk", "bg = 0\n");

    let tracked = fx.ok(&["track", "~/.config/ghostty/config"]);
    let more = fx.ok(&["track", "~/.config/ghostty/themes"]);

    insta::assert_snapshot!(tracked);
    insta::assert_snapshot!(more);
    insta::assert_snapshot!(fx.manifest());
}

#[test]
fn track_all_takes_a_recipes_whole_folder() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.live(".claude/CLAUDE.md", "# Me\n")
        .live(".claude/notes/todo.md", "- one\n")
        .live(".claude/skills/synced/s.md", "# Theirs\n");

    let out = fx.ok(&["track", "~/.claude", "--all", "--yes"]);

    insta::assert_snapshot!(out);
    insta::assert_snapshot!(fx.manifest());
}

#[test]
fn track_all_takes_the_rest_of_a_tracked_folder() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.live(".config/ghostty/config", "font-size = 13\n")
        .live(".config/ghostty/themes/dusk", "bg = 0\n");
    fx.ok(&["track", "~/.config/ghostty/config", "--yes"]);

    let out = fx.ok(&["track", "~/.config/ghostty", "--all", "--yes"]);
    let again = fx.run(&["track", "~/.config/ghostty", "--all", "--yes"]);

    insta::assert_snapshot!(out);
    assert!(fx.manifest().contains("include = [] # empty"));
    assert!(
        again
            .err
            .as_deref()
            .is_some_and(|e| e.contains("already tracked")),
        "{:?}",
        again.err
    );
}

#[test]
fn track_all_shows_no_manifest_change_when_the_lists_take_the_files_already() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.live(".tool/a", "a\n");
    fx.ok(&["track", "~/.tool", "--yes"]);
    fx.live(".tool/new/b", "b\n");

    let out = fx.ok(&["track", "~/.tool/new", "--all", "--yes"]);

    assert!(out.contains("captured 1 file"), "{out}");
    assert!(!out.contains("dotlens.toml"), "{out}");
}

#[test]
fn track_inside_an_ignored_folder_adds_an_exception() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.capture_on_track(false);
    fx.live(".config/app/a.toml", "a\n")
        .live(".config/app/skills/review/SKILL.md", "# Review\n")
        .live(".config/app/skills/other/SKILL.md", "# Other\n");
    fx.ok(&["track", "~/.config/app"]);
    fx.ok(&["ignore", "~/.config/app/skills"]);

    let out = fx.ok(&["track", "~/.config/app/skills/review"]);
    let status = fx.ok(&["status"]);

    insta::assert_snapshot!(out);
    assert!(
        fx.manifest()
            .contains("ignore = [\"/skills/\", \"!/skills/review/\"]"),
        "{}",
        fx.manifest()
    );
    assert!(
        status.contains("~/.config/app/skills/review/SKILL.md"),
        "{status}"
    );
    assert!(!status.contains("other"), "{status}");
}

#[test]
fn track_shows_the_files_it_captures_and_asks_once() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.live(".config/ghostty/config", "font-size = 13\n")
        .live(".config/ghostty/themes/dusk", "bg = 0\n");

    let declined = fx.answer(&["track", "~/.config/ghostty/config"], "n\n");
    let unchanged = fx.manifest();
    let accepted = fx.answer(&["track", "~/.config/ghostty/config"], "y\n");

    insta::assert_snapshot!(declined.out);
    assert_eq!(declined.err, None);
    assert_eq!(unchanged, "version = 1\n\n[profiles.base]\n");
    insta::assert_snapshot!(accepted.out);
    assert_eq!(accepted.err, None);
    assert!(
        fx.ok(&["status"])
            .contains("Everything is in sync (1 file)."),
        "{}",
        fx.ok(&["status"])
    );
}

#[test]
fn track_without_a_terminal_shows_the_plan_and_needs_yes() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.live(".config/ghostty/config", "font-size = 13\n");

    let refused = fx.run(&["track", "~/.config/ghostty/config"]);
    let tracked = fx.ok(&["track", "~/.config/ghostty/config", "--yes"]);

    assert!(
        refused.out.contains("Capture into the data repo:"),
        "{}",
        refused.out
    );
    assert!(
        refused.err.as_deref().is_some_and(|e| e.contains("--yes")),
        "{:?}",
        refused.err
    );
    assert!(
        tracked.contains("Tracked ~/.config/ghostty/config and captured 1 file."),
        "{tracked}"
    );
}

#[test]
fn track_with_capture_on_track_off_only_tracks() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.capture_on_track(false)
        .live(".config/ghostty/config", "font-size = 13\n");

    let out = fx.ok(&["track", "~/.config/ghostty/config"]);

    insta::assert_snapshot!(out);
    assert!(fx.ok(&["status"]).contains("new here, not captured yet"));
}

#[test]
fn track_stops_offering_a_suggested_folder_once_ignored() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.capture_on_track(false)
        .live(".pi/agent/settings.json", "{}\n")
        .live(".pi/agent/prompts/review.md", "r\n")
        .live(".pi/agent/themes/dark.json", "{}\n");
    let tracked = fx.ok(&["track", "~/.pi/agent"]);
    assert!(tracked.contains("~/.pi/agent/prompts"), "{tracked}");

    fx.ok(&["ignore", "~/.pi/agent/prompts"]);
    let opted_in = fx.ok(&["track", "~/.pi/agent/themes"]);

    assert!(!opted_in.contains("prompts"), "{opted_in}");
}

#[test]
fn untrack_shows_what_leaves_the_data_repo_and_asks_once() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".config/app/a.toml", "a = 1\n")
        .live(".config/app/b.toml", "b = 1\n");
    fx.ok(&[
        "capture",
        "~/.config/app/a.toml",
        "~/.config/app/b.toml",
        "--yes",
    ]);
    assert!(fx.repo.join("base/.config/app/a.toml").exists());

    let declined = fx.answer(&["untrack", "~/.config/app"], "n\n");
    let accepted = fx.answer(&["untrack", "~/.config/app"], "y\n");

    insta::assert_snapshot!(declined.out);
    insta::assert_snapshot!(accepted.out);
    assert_eq!(accepted.err, None);
    assert!(
        !fx.manifest().contains("~/.config/app"),
        "{}",
        fx.manifest()
    );
    assert!(!fx.repo.join("base/.config/app/a.toml").exists());
    assert_eq!(
        fx.read_live(".config/app/a.toml").as_deref(),
        Some("a = 1\n")
    );
}

#[test]
fn untrack_of_a_path_inside_a_folder_points_to_ignore() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".config/app/a.toml", "a = 1\n");

    let run = fx.run(&["untrack", "~/.config/app/a.toml", "--yes"]);

    insta::assert_snapshot!(run.err.unwrap());
}

#[test]
fn track_names_the_scripts_it_starts_tracking() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.capture_on_track(false)
        .live(".dots/rc.toml", "a = 1\n")
        .live(".dots/bin/run.sh", "echo hi\n")
        .live(".dots/hooks/pre", "#!/bin/sh\n");

    let out = fx.ok(&["track", "~/.dots"]);

    insta::assert_snapshot!(out);
}

#[test]
fn track_inside_a_folder_needs_no_profile_on_a_machine_with_several() {
    let fx = Fixture::new(
        "version = 1\n\n[profiles.base]\n\n[profiles.work]\n",
        &["base", "work"],
    );
    fx.capture_on_track(false);
    fx.live(".pi/agent/settings.json", "{}\n")
        .live(".pi/agent/skills/a.md", "a\n");
    fx.ok(&["track", "~/.pi/agent", "--profile", "work"]);

    let out = fx.ok(&["track", "~/.pi/agent/skills"]);

    assert!(out.contains("in work"), "{out}");
}

#[test]
fn track_accepts_an_absolute_path_under_home() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.capture_on_track(false);
    fx.live(".gitconfig", "[user]\n");
    let absolute = fx.env.home.join(".gitconfig");

    fx.ok(&["track", absolute.to_str().unwrap()]);

    assert!(fx.manifest().contains("target = \"~/.gitconfig\""));
}

#[test]
fn track_needs_a_profile_when_the_machine_uses_several() {
    let fx = Fixture::new(
        "version = 1\n\n[profiles.base]\n\n[profiles.work]\n",
        &["base", "work"],
    );
    fx.live(".gitconfig", "[user]\n");

    let run = fx.run(&["track", "~/.gitconfig"]);

    insta::assert_snapshot!(run.err.unwrap());
    assert!(!fx.manifest().contains("gitconfig"));
}

#[test]
fn track_refuses_a_path_outside_home() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);

    let run = fx.run(&["track", "/etc/hosts"]);

    insta::assert_snapshot!(run.err.unwrap());
}

#[test]
fn track_on_a_tracked_folder_with_a_newer_recipe_accepts_it_after_confirming() {
    let manifest = r#"version = 1

[profiles.base]

[[entry]]
profile = "base"
target = "~/.pi/agent"
recipe = { name = "pi", version = 0 }
include = ["settings.json", "old.json"]
"#;
    let fx = Fixture::new(manifest, &["base"]);
    fx.live(".pi/agent/settings.json", "{}\n");

    let declined = fx.answer(&["track", "~/.pi/agent"], "n\n");
    assert!(fx.manifest().contains("version = 0"));
    let accepted = fx.answer(&["track", "~/.pi/agent"], "y\n");

    insta::assert_snapshot!(declined.out);
    assert_eq!(accepted.err, None);
    assert!(fx.manifest().contains("version = 1"));
}

#[test]
fn ignore_leaves_a_new_file_out_of_status() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".config/app/settings.toml", "a = 1\n")
        .live(".config/app/cache.db", "x");

    let out = fx.ok(&["ignore", "~/.config/app/cache.db"]);

    insta::assert_snapshot!(out);
    assert!(!fx.ok(&["status"]).contains("cache.db"));
}

#[test]
fn ignore_says_which_snapshots_it_removed() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".config/app/settings.toml", "a = 1\n")
        .live(".config/app/themes/dark.toml", "x")
        .live(".config/app/themes/light.toml", "y");
    // New files in a folder are only captured unasked when named.
    fx.ok(&[
        "capture",
        "--yes",
        "~/.config/app/settings.toml",
        "~/.config/app/themes/dark.toml",
        "~/.config/app/themes/light.toml",
    ]);

    let out = fx.ok(&["ignore", "~/.config/app/themes"]);

    insta::assert_snapshot!(out);
    let left = git(&fx.repo, &["ls-files", "base"]);
    assert_eq!(left, "base/.config/app/settings.toml\n");
    assert!(fx.read_live(".config/app/themes/dark.toml").is_some());
    assert!(!fx.ok(&["status"]).contains("themes"));
}

// Capture

#[test]
fn capture_without_a_terminal_or_yes_shows_the_plan_and_refuses() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".zshrc", "export A=1\n");
    let before = fx.commits();

    let run = fx.run(&["capture", "~/.zshrc"]);

    insta::assert_snapshot!(run.out);
    insta::assert_snapshot!(run.err.unwrap());
    assert_eq!(fx.commits(), before);
}

#[test]
fn capture_with_yes_commits_and_leaves_status_clean() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".zshrc", "export A=1\n");
    fx.ok(&["capture", "~/.zshrc", "--yes"]);
    fx.live(".zshrc", "export A=2\n");

    let out = fx.ok(&["capture", "--yes"]);

    insta::assert_snapshot!(out);
    let log = git(&fx.repo, &["log", "-1", "--format=%B"]);
    assert!(log.contains("Machine: mini"), "{log}");
    assert!(fx.ok(&["status"]).contains("Everything is in sync"));
}

#[test]
fn capture_skips_new_files_without_a_terminal_unless_named() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".config/app/a.toml", "a = 1\n")
        .live(".config/app/b.toml", "b = 1\n");

    let unnamed = fx.ok(&["capture", "--yes"]);
    let named = fx.ok(&["capture", "--yes", "~/.config/app/a.toml"]);

    insta::assert_snapshot!(unnamed);
    assert!(named.contains("~/.config/app/a.toml"), "{named}");
    assert!(fx.repo.join("base/.config/app/a.toml").exists());
    assert!(!fx.repo.join("base/.config/app/b.toml").exists());
}

#[test]
fn capture_with_yes_skips_new_files_that_came_with_a_folder_on_a_terminal_too() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.live(".pi/agent/settings.json", "{}\n");
    fx.ok(&["track", "~/.pi/agent", "--yes"]);
    fx.live(".pi/agent/themes/dusk.json", "{}\n");
    fx.ok(&["track", "~/.pi/agent/themes", "--yes"]);
    fx.live(".pi/agent/themes/dawn.json", "{}\n")
        .live(".pi/agent/AGENTS.md", "# Agents\n");

    // No question is asked: there's no answer to give one.
    let run = fx.answer(&["capture", "--yes"], "");

    assert_eq!(run.err, None, "{}", run.out);
    assert!(
        fx.repo.join("base/.pi/agent/AGENTS.md").exists(),
        "on the recipe's list"
    );
    assert!(!fx.repo.join("base/.pi/agent/themes/dawn.json").exists());
    assert!(
        run.out.contains(
            "1 new file in tracked folders (name each file, or leave out --yes to choose)"
        ),
        "{}",
        run.out
    );
}

#[test]
fn capture_takes_new_files_in_a_recipe_folder_without_asking() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.capture_on_track(false);
    fx.live(".pi/agent/settings.json", "{}\n")
        .live(".pi/agent/AGENTS.md", "# Agents\n")
        .live(".pi/agent/extensions/orca/index.ts", "export {}\n");
    fx.ok(&["track", "~/.pi/agent"]);

    let out = fx.ok(&["capture", "--yes"]);

    assert!(!out.contains("new file"), "{out}");
    assert!(fx.repo.join("base/.pi/agent/settings.json").exists());
    assert!(fx.repo.join("base/.pi/agent/AGENTS.md").exists());
    // Folders are opt-in.
    assert!(!fx.repo.join("base/.pi/agent/extensions").exists());
}

#[test]
fn capture_asks_about_each_new_file_then_confirms_once() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".config/app/keep.toml", "k = 1\n")
        .live(".config/app/scratch.toml", "x\n")
        .live(".config/app/later.toml", "l = 1\n");

    // keep.toml: track; later.toml: skip; scratch.toml: ignore; then confirm.
    let run = fx.answer(&["capture"], "t\ns\ni\ny\n");

    insta::assert_snapshot!(run.out);
    assert_eq!(run.err, None);
    assert!(fx.repo.join("base/.config/app/keep.toml").exists());
    assert!(!fx.repo.join("base/.config/app/later.toml").exists());
    assert!(fx.manifest().contains("/scratch.toml"));
    // One commit for the capture and its ignore, naming both.
    assert_eq!(
        git(&fx.repo, &["log", "-1", "--format=%s"]).trim(),
        "Capture `~/.config/app/keep.toml` from mini; ignore ~/.config/app/scratch.toml"
    );
    assert_eq!(
        git(&fx.repo, &["show", "--name-only", "--format=", "HEAD"]),
        "base/.config/app/keep.toml\ndotlens.toml\n"
    );
}

#[test]
fn capture_asks_about_a_folder_of_new_files_once() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".config/app/top.toml", "t = 1\n")
        .live(".config/app/dist/a.js", "a\n")
        .live(".config/app/dist/b.js", "b\n")
        .live(".config/app/notes/only.md", "n\n")
        .live(".config/app/plugins/x/1.toml", "one\n")
        .live(".config/app/plugins/x/2.toml", "two\n");

    // dist/: ignore the folder; notes/only.md: skip; plugins/: ask each (1: track, 2: skip);
    // top.toml: track; then confirm.
    let run = fx.answer(&["capture"], "i\ns\na\nt\ns\nt\ny\n");

    assert_eq!(run.err, None, "{}", run.out);
    insta::assert_snapshot!(run.out);
    assert!(fx.manifest().contains("\"/dist/\""), "{}", fx.manifest());
    assert!(fx.repo.join("base/.config/app/top.toml").exists());
    assert!(fx.repo.join("base/.config/app/plugins/x/1.toml").exists());
    assert!(!fx.repo.join("base/.config/app/plugins/x/2.toml").exists());
    assert!(!fx.repo.join("base/.config/app/notes").exists());
    assert!(!fx.ok(&["status"]).contains("dist"));
}

#[test]
fn capture_can_track_a_whole_new_folder_at_once() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".config/app/themes/dark.json", "{}\n")
        .live(".config/app/themes/light.json", "{}\n");

    let run = fx.answer(&["capture"], "t\ny\n");

    assert_eq!(run.err, None, "{}", run.out);
    assert!(fx.repo.join("base/.config/app/themes/dark.json").exists());
    assert!(fx.repo.join("base/.config/app/themes/light.json").exists());
}

#[test]
fn capture_declined_changes_nothing() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".zshrc", "export A=1\n")
        .live(".config/app/scratch.toml", "x\n");
    let before = fx.commits();

    let run = fx.answer(&["capture"], "i\nn\n");

    assert_eq!(run.err, None);
    assert!(run.out.ends_with("Nothing changed.\n"), "{}", run.out);
    assert_eq!(fx.commits(), before);
    assert!(!fx.manifest().contains("scratch.toml"));
}

#[test]
fn capture_leaves_out_a_file_with_a_secret_and_says_how_to_allow_it() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    let secret = format!("ghp_{}", "a1B2".repeat(9));
    fx.live(".zshrc", &format!("export GITHUB_TOKEN={secret}\n"))
        .live(".config/app/ok.toml", "ok = 1\n");

    let out = fx.ok(&["capture", "--yes", "~/.zshrc", "~/.config/app/ok.toml"]);

    assert!(!out.contains(&secret));
    insta::assert_snapshot!(out);
    assert!(!fx.repo.join("base/.zshrc").exists());
    assert!(fx.repo.join("base/.config/app/ok.toml").exists());
}

#[test]
fn capture_leaves_conflicts_alone_unless_told_to_keep_live() {
    let fx = every_state();

    let skipped = fx.ok(&["capture", "--yes"]);
    let named = fx.run(&["capture", "--yes", "~/.config/app/both.toml"]);
    let kept = fx.ok(&["capture", "--yes", "--keep-live", "~/.config/app/both.toml"]);

    insta::assert_snapshot!(skipped);
    insta::assert_snapshot!(named.err.unwrap());
    assert!(kept.contains("both.toml"), "{kept}");
    let snapshot = fs::read_to_string(fx.repo.join("base/.config/app/both.toml")).unwrap();
    assert_eq!(snapshot, "c = mine\n");
}

#[test]
fn keep_live_on_a_folder_removes_a_file_new_elsewhere_only_when_named() {
    let fx = every_state();
    let only_there = fx.repo.join("base/.config/app/only-there.toml");

    fx.ok(&["capture", "--yes", "--keep-live", "~/.config/app"]);
    assert!(
        only_there.exists(),
        "a folder doesn't remove another machine's new files"
    );
    assert_eq!(
        fs::read_to_string(fx.repo.join("base/.config/app/theirs.toml")).unwrap(),
        "b = 1\n"
    );

    fx.ok(&[
        "capture",
        "--yes",
        "--keep-live",
        "~/.config/app/only-there.toml",
    ]);
    assert!(!only_there.exists());
}

/// What the data repo and this machine hold in `~/.config/app`, to tell what a run changed.
fn both_sides(fx: &Fixture) -> [Vec<(String, String)>; 2] {
    [&fx.repo.join("base"), &fx.env.home].map(|root| {
        let mut files: Vec<(String, String)> = fs::read_dir(root.join(".config/app"))
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_str().unwrap().to_string();
                (name, fs::read_to_string(path).unwrap())
            })
            .collect();
        files.sort();
        files
    })
}

#[test]
fn naming_a_path_limits_the_run_to_it() {
    let fx = every_state();
    let [repo, here] = both_sides(&fx);
    let with = |files: &[(String, String)], name: &str, contents: &str| {
        let mut files = files.to_vec();
        files.retain(|(file, _)| file != name);
        files.push((name.to_string(), contents.to_string()));
        files.sort();
        files
    };

    fx.ok(&["capture", "--yes", "~/.config/app/edited.toml"]);
    let repo = with(&repo, "edited.toml", "a = 2\n");
    assert_eq!(both_sides(&fx), [repo.clone(), here.clone()]);

    fx.ok(&["apply", "--yes", "~/.config/app/theirs.toml"]);
    let here = with(&here, "theirs.toml", "b = 2\n");
    assert_eq!(both_sides(&fx), [repo.clone(), here.clone()]);

    // A flag names a path too.
    let gone = "~/.config/app/gone-here.toml";
    fx.ok(&["apply", "--yes", "--take-snapshot", gone]);
    let here = with(&here, "gone-here.toml", "e = 1\n");
    assert_eq!(both_sides(&fx), [repo, here]);
}

#[test]
fn naming_a_deletion_the_wrong_way_round_gives_the_choices_and_changes_nothing() {
    let fx = every_state();
    let before = both_sides(&fx);
    for (command, name, choices) in [
        (
            "capture",
            "gone-there",
            ["dotlens apply", "dotlens capture --keep-live"],
        ),
        (
            "apply",
            "gone-here",
            ["dotlens capture", "dotlens apply --take-snapshot"],
        ),
    ] {
        let path = format!("~/.config/app/{name}.toml");

        let err = fx.run(&[command, "--yes", &path]).err.unwrap();

        for choice in choices {
            assert!(err.contains(&format!("`{choice} {path}`")), "{err}");
        }
        assert_eq!(both_sides(&fx), before);
    }
}

#[test]
fn a_flag_on_a_path_it_doesnt_apply_to_is_an_error() {
    let fx = every_state();
    let before = both_sides(&fx);
    for (command, flag) in [
        ("capture", "--keep-live"),
        ("apply", "--take-snapshot"),
        ("apply", "--merge"),
    ] {
        let run = fx.run(&[command, "--yes", flag, "~/.config/app/edited.toml"]);

        let err = run.err.unwrap();
        assert!(err.contains(flag), "{err}");
    }
    let untracked = fx.run(&["apply", "--yes", "~/.bashrc"]).err.unwrap();
    assert!(untracked.contains("isn't tracked"), "{untracked}");
    assert_eq!(both_sides(&fx), before);
}

#[test]
fn capture_of_an_untracked_path_is_an_error() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".bashrc", "x\n");

    let run = fx.run(&["capture", "--yes", "~/.bashrc"]);

    insta::assert_snapshot!(run.err.unwrap());
}

// Apply and undo

#[test]
fn apply_writes_changes_from_other_machines_with_a_backup() {
    let fx = every_state();

    let out = fx.ok(&["apply", "--yes"]);

    insta::assert_snapshot!(out);
    assert_eq!(fx.read_live(".config/app/theirs.toml").unwrap(), "b = 2\n");
    assert_eq!(
        fx.read_live(".config/app/only-there.toml").unwrap(),
        "o = 1\n"
    );
    assert_eq!(fx.read_live(".config/app/gone-there.toml"), None);
    // Conflicts and this machine's own changes are untouched.
    assert_eq!(fx.read_live(".config/app/both.toml").unwrap(), "c = mine\n");
    assert_eq!(fx.read_live(".config/app/edited.toml").unwrap(), "a = 2\n");
}

#[test]
fn apply_without_a_terminal_or_yes_refuses() {
    let fx = every_state();

    let run = fx.run(&["apply"]);

    assert!(run.err.unwrap().contains("--yes"));
    assert_eq!(fx.read_live(".config/app/theirs.toml").unwrap(), "b = 1\n");
}

#[test]
fn apply_take_snapshot_resolves_a_conflict() {
    let fx = every_state();

    let named = fx.run(&["apply", "--yes", "~/.config/app/both.toml"]);
    fx.ok(&[
        "apply",
        "--yes",
        "--take-snapshot",
        "~/.config/app/both.toml",
    ]);

    insta::assert_snapshot!(named.err.unwrap());
    assert_eq!(
        fx.read_live(".config/app/both.toml").unwrap(),
        "c = theirs\n"
    );
}

#[test]
fn apply_merge_writes_a_clean_merge() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".zshrc", "one\ntwo\nthree\nfour\nfive\n");
    fx.ok(&["capture", "--yes"]);
    fx.live(".zshrc", "ONE\ntwo\nthree\nfour\nfive\n");
    fx.snapshot_from("laptop", "base/.zshrc", "one\ntwo\nthree\nfour\nFIVE\n");

    let commits = fx.commits();

    let out = fx.ok(&["apply", "--yes", "--merge", "~/.zshrc"]);

    insta::assert_snapshot!(out);
    let both = "ONE\ntwo\nthree\nfour\nFIVE\n";
    assert_eq!(fx.read_live(".zshrc").unwrap(), both);
    assert_eq!(
        fs::read_to_string(fx.repo.join("base/.zshrc")).unwrap(),
        both
    );
    assert_eq!(
        fx.commits(),
        commits + 1,
        "written here and captured in one commit"
    );
    assert!(fx.ok(&["status"]).contains("Everything is in sync"));
}

#[test]
fn apply_merge_names_the_lines_the_merge_drops() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".zshrc", "one\n");
    fx.ok(&["capture", "--yes"]);
    fx.live(".zshrc", "one\nmine\n");
    fx.snapshot_from("laptop", "base/.zshrc", "one\nlaptop\n");
    let env = keeping_mine(&fx);

    let run = run_cli(
        &env,
        &env.home,
        &["apply", "--yes", "--merge", "~/.zshrc"],
        None,
        fx.dir.path(),
    );

    assert_eq!(run.err, None, "{}", run.out);
    insta::assert_snapshot!(run.out);
    assert_eq!(fx.read_live(".zshrc").unwrap(), "one\nmine\n");
}

/// A `git` whose merge tool keeps this machine's side, so a conflict resolves without a person.
fn keeping_mine(fx: &Fixture) -> Env {
    let git = fx.dir.path().join("git-keeping-mine");
    let script = r#"#!/bin/sh
export GIT_CONFIG_PARAMETERS="'merge.tool=mine' 'mergetool.mine.cmd=cp \"\$LOCAL\" \"\$MERGED\"' 'mergetool.mine.trustexitcode=true'"
exec git "$@"
"#;
    write_script(&git, script);
    Env {
        git,
        ..fx.env.clone()
    }
}

#[test]
fn apply_merge_says_when_the_base_is_gone() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".zshrc", "one\ntwo\nthree\nfour\nfive\n");
    fx.ok(&["capture", "--yes"]);
    let lost = git(&fx.repo, &["rev-parse", "--short=7", "HEAD"]);
    // `git pull --rebase` rewrote the capture, and git has since collected the original.
    git(&fx.repo, &["commit", "-q", "--amend", "-m", "rewritten"]);
    git(&fx.repo, &["reflog", "expire", "--expire=now", "--all"]);
    git(&fx.repo, &["gc", "-q", "--prune=now"]);
    fx.live(".zshrc", "ONE\ntwo\nthree\nfour\nfive\n");
    fx.snapshot_from("laptop", "base/.zshrc", "one\ntwo\nthree\nfour\nFIVE\n");

    let env = keeping_mine(&fx);

    let run = run_cli(
        &env,
        &env.home,
        &["apply", "--yes", "--merge", "~/.zshrc"],
        None,
        fx.dir.path(),
    );

    assert_eq!(run.err, None, "{}", run.out);
    insta::assert_snapshot!(run.out.replace(lost.trim(), "[id]"));
    assert_eq!(
        fx.read_live(".zshrc").unwrap(),
        "ONE\ntwo\nthree\nfour\nfive\n"
    );
}

#[test]
fn apply_merge_says_nothing_about_merge_tool_once_one_is_set() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".zshrc", "one\ntwo\nthree\nfour\nfive\n");
    fx.ok(&["capture", "--yes"]);
    fx.live(".zshrc", "ONE\ntwo\nthree\nfour\nfive\n");
    fx.snapshot_from("laptop", "base/.zshrc", "one\ntwo\nthree\nfour\nFIVE\n");
    git(&fx.repo, &["config", "merge.tool", "vimdiff"]);

    let out = fx.ok(&["apply", "--yes", "--merge", "~/.zshrc"]);

    assert!(!out.contains("merge.tool"), "{out}");
}

#[test]
fn undo_puts_back_what_the_last_apply_replaced() {
    let fx = every_state();
    fx.ok(&["apply", "--yes"]);

    let list = fx.ok(&["undo", "--list"]);
    let refused = fx.run(&["undo"]);
    let out = fx.ok(&["undo", "--yes"]);

    assert!(list.contains("3 files"), "{list}");
    assert!(refused.err.unwrap().contains("--yes"));
    insta::assert_snapshot!(out);
    assert_eq!(fx.read_live(".config/app/theirs.toml").unwrap(), "b = 1\n");
    assert_eq!(
        fx.read_live(".config/app/gone-there.toml").unwrap(),
        "d = 1\n"
    );
    assert_eq!(fx.read_live(".config/app/only-there.toml"), None);
}

#[test]
fn undo_of_a_merge_says_the_data_repo_keeps_the_merge() {
    let fx = Fixture::new(MANIFEST, &["base"]);
    fx.live(".zshrc", "one\ntwo\nthree\nfour\nfive\n");
    fx.ok(&["capture", "--yes"]);
    fx.live(".zshrc", "ONE\ntwo\nthree\nfour\nfive\n");
    fx.snapshot_from("laptop", "base/.zshrc", "one\ntwo\nthree\nfour\nFIVE\n");
    fx.ok(&["apply", "--yes", "--merge", "~/.zshrc"]);

    let list = fx.ok(&["undo", "--list"]);
    let out = fx.ok(&["undo", "--yes"]);

    assert!(list.contains("  merge  1 file"), "{list}");
    insta::assert_snapshot!(out);
    assert_eq!(
        fx.read_live(".zshrc").unwrap(),
        "ONE\ntwo\nthree\nfour\nfive\n"
    );
    assert!(
        fx.ok(&["status"])
            .contains("changed here and in the data repo")
    );
}

#[test]
fn undo_of_a_named_backup_leaves_the_others_alone() {
    let fx = every_state();
    let apply = |name: &str| {
        let out = fx.ok(&["apply", "--yes", &format!("~/.config/app/{name}.toml")]);
        let id = out.split("Backup ").nth(1).unwrap();
        id.split(';').next().unwrap().to_string()
    };
    let older = apply("theirs");
    let newer = apply("only-there");
    assert_ne!(older, newer);

    fx.ok(&["undo", &older, "--yes"]);

    assert_eq!(fx.read_live(".config/app/theirs.toml").unwrap(), "b = 1\n");
    assert!(fx.read_live(".config/app/only-there.toml").is_some());
    let unknown = fx.run(&["undo", "20000101T000000Z", "--yes"]).err.unwrap();
    assert!(unknown.contains("undo --list"), "{unknown}");
}

#[test]
fn a_merge_without_a_terminal_needs_yes_before_a_tool_can_open() {
    let fx = every_state();
    let before = both_sides(&fx);

    let run = fx.run(&["apply", "--merge", "~/.config/app/both.toml"]);

    assert!(run.err.unwrap().contains("merge tool"));
    assert_eq!(both_sides(&fx), before);
}

#[test]
fn undo_with_no_backups_says_so() {
    let fx = Fixture::new(MANIFEST, &["base"]);

    let run = fx.run(&["undo", "--yes"]);

    insta::assert_snapshot!(run.err.unwrap());
}

// The binary itself

#[test]
fn the_binary_reports_errors_on_stderr_with_a_failing_exit_code() {
    let dir = TempDir::new().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_dotlens"))
        .arg("status")
        .env("HOME", dir.path())
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_STATE_HOME")
        .output()
        .unwrap();

    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.starts_with("error: "), "{stderr}");
    assert!(output.stdout.is_empty());
}

#[test]
fn track_names_the_backup_copies_and_macos_files_it_starts_tracking() {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.capture_on_track(false)
        .live(".dots/rc.toml", "a = 1\n")
        .live(".dots/rc.toml.orig", "a = 0\n")
        .live(".dots/.cups/lpoptions", "x\n");

    let out = fx.ok(&["track", "~/.dots"]);

    insta::assert_snapshot!(out);
}

/// `~/old` as an old dotfiles repo, with `~/.zshrc` and `~/.config/nvim` links into it.
fn stowed() -> Fixture {
    let fx = Fixture::new("version = 1\n\n[profiles.base]\n", &["base"]);
    fx.live("old/zsh/.zshrc", "alias ll=ls\n")
        .live("old/nvim/settings.json", "{ \"a\": 1 }\n")
        .live("old/nvim/lua/settings.json", "{ \"b\": 1 }\n");
    let home = &fx.env.home;
    git(&home.join("old"), &["init", "-q"]);
    git(&home.join("old"), &["add", "-A"]);
    git(&home.join("old"), &["commit", "-qm", "old"]);
    symlink("old/zsh/.zshrc", home.join(".zshrc")).unwrap();
    fs::create_dir_all(home.join(".config")).unwrap();
    symlink("../old/nvim", home.join(".config/nvim")).unwrap();
    fx
}

#[test]
fn tracking_a_link_into_an_old_repo_shows_the_copy_and_asks_once() {
    let fx = stowed();

    let declined = fx.answer(&["track", "~/.zshrc"], "n\n");
    assert!(
        declined.out.contains("Nothing changed."),
        "{}",
        declined.out
    );
    assert!(fx.env.home.join(".zshrc").is_symlink());

    let out = fx.ok(&["track", "~/.zshrc", "--yes"]);
    insta::assert_snapshot!(out);
    assert!(!fx.env.home.join(".zshrc").is_symlink());

    let undone = fx.ok(&["undo", "--yes"]);
    assert!(
        undone.contains("Put back what the track in backup"),
        "{undone}"
    );
    assert!(fx.env.home.join(".zshrc").is_symlink());
}

#[test]
fn tracking_a_linked_folder_says_how_much_is_copied() {
    let fx = stowed();
    let out = fx.ok(&["track", "~/.config/nvim", "--yes"]);
    insta::assert_snapshot!(out);

    let undone = fx.ok(&["undo", "--yes"]);
    assert!(
        undone.contains("~/.config/nvim  puts the link back; removes the real copy (2 files)"),
        "{undone}"
    );
}

#[test]
fn keep_link_tracks_the_link() {
    let fx = stowed();
    fx.ok(&["track", "~/.zshrc", "--keep-link", "--yes"]);
    assert!(fx.env.home.join(".zshrc").is_symlink());
    assert!(fx.repo.join("base/.zshrc").is_symlink());
}

#[test]
fn capture_leaves_a_new_link_into_another_repo_out_and_says_what_to_do() {
    let fx = stowed();
    fx.live(".config/app/a", "x\n");
    fx.ok(&["track", "~/.config/app", "--yes"]);
    symlink("../../old/zsh/.zshrc", fx.env.home.join(".config/app/new")).unwrap();

    let out = fx.ok(&["capture", "--yes", "~/.config/app/new"]);

    assert!(
        out.contains("~/.config/app/new: a link into ~/old, another git repo; `dotlens track ~/.config/app/new` replaces the link with a real copy"),
        "{out}"
    );
    let out = fx.ok(&["track", "~/.config/app/new", "--yes"]);
    assert!(out.contains("captured 1 file"), "{out}");
}
