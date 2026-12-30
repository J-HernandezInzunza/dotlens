//! Git through the user's `git` CLI, so their config, credentials and hooks apply.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::{Env, Error, Result, fs_util};

/// The data repo's root commit, reached from HEAD. With several roots (merged histories), the
/// smallest hash, so the answer doesn't depend on their order.
pub fn root_commit(env: &Env, repo: &Path) -> Result<String> {
    let no_commits = || Error::RepoHasNoCommits(repo.to_path_buf());
    match run(env, repo, &["rev-list", "--max-parents=0", "HEAD"]) {
        Ok(stdout) => stdout
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .min()
            .map(String::from)
            .ok_or_else(no_commits),
        // rev-list fails both outside a repo and in a repo without commits; tell them apart.
        Err(err @ Error::Git { .. }) => {
            let is_repo = run(env, repo, &["rev-parse", "--git-dir"]).is_ok();
            let has_head = run(env, repo, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_ok();
            if is_repo && !has_head {
                Err(no_commits())
            } else {
                Err(err)
            }
        }
        Err(err) => Err(err),
    }
}

/// The line dotlens keeps in the data repo's `info/attributes`. It outranks any tracked
/// `.gitattributes`, so git stores and checks out every snapshot's bytes unchanged.
pub(crate) const EXACT_BYTES: &str = "* -text -filter -eol -ident -working-tree-encoding";

/// Adds [`EXACT_BYTES`] to the repo's `info/attributes` unless it's there, keeping the rest.
pub(crate) fn keep_bytes_exact(env: &Env, repo: &Path) -> Result<()> {
    let path = run(env, repo, &["rev-parse", "--git-path", "info/attributes"])?;
    let path = repo.join(path.trim());
    let current = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(source) => return Err(Error::Read { path, source }),
    };
    if current.lines().any(|line| line.trim() == EXACT_BYTES) {
        return Ok(());
    }
    let separator = if current.is_empty() || current.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    fs_util::write_atomic(&path, &format!("{current}{separator}{EXACT_BYTES}\n"))
}

/// What the data repo is in the middle of. Capture and restore only work in `Ready`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoState {
    Ready,
    Merging,
    Rebasing,
    CherryPicking,
    Reverting,
    /// HEAD isn't on a branch, so a commit would be left behind.
    Detached,
}

impl RepoState {
    /// What the repo is in the middle of: "in the middle of a merge". `Ready` is "ready".
    pub fn doing(&self) -> &'static str {
        match self {
            RepoState::Ready => "ready",
            RepoState::Merging => "in the middle of a merge",
            RepoState::Rebasing => "in the middle of a rebase",
            RepoState::CherryPicking => "in the middle of a cherry-pick",
            RepoState::Reverting => "in the middle of a revert",
            RepoState::Detached => "not on a branch (detached HEAD)",
        }
    }

    /// What gets the repo ready again.
    pub fn way_out(&self) -> &'static str {
        match self {
            RepoState::Detached => "switch to a branch with git first",
            _ => "finish or abort it with git first",
        }
    }
}

/// The repo's HEAD commit.
pub(crate) fn head(env: &Env, repo: &Path) -> Result<String> {
    Ok(run(env, repo, &["rev-parse", "HEAD"])?.trim().to_string())
}

/// Which of `paths` have uncommitted changes, untracked files included. Asks about the whole
/// repo: `git status` takes paths only as arguments, which have a size limit.
pub(crate) fn dirty_paths(env: &Env, repo: &Path, paths: &[&str]) -> Result<Vec<String>> {
    let paths = stored_names(env, repo, paths)?;
    let mut dirty = uncommitted(env, repo)?;
    dirty.retain(|path| paths.contains(path));
    Ok(dirty)
}

/// Which of `paths` HEAD has just as they are in the repo folder. An ignored file or one in a
/// nested repo isn't among them, though git doesn't call it uncommitted.
pub(crate) fn committed(env: &Env, repo: &Path, paths: &[&str]) -> Result<HashSet<String>> {
    let head = run(env, repo, &["ls-tree", "-r", "-z", "--name-only", "HEAD"])?;
    let mut committed: HashSet<&str> = head.split_terminator('\0').collect();
    for path in &uncommitted(env, repo)? {
        committed.remove(path.as_str());
    }
    let stored = stored_names(env, repo, paths)?;
    let pairs = paths.iter().zip(&stored);
    Ok(pairs
        .filter(|(_, stored)| committed.contains(stored.as_str()))
        .map(|(path, _)| path.to_string())
        .collect())
}

/// The most names one git call takes as arguments: macOS allows 1 MB for all of them, and a path
/// is at most 1 KB.
const NAMES_PER_CALL: usize = 500;

/// `paths` as git stores them, in the same order. On macOS git spells accents its own way in
/// arguments (`core.precomposeunicode`) but takes stdin as it comes, so names bound for stdin
/// go through here first. `check-attr` only repeats them; its answer isn't used.
pub(crate) fn stored_names(env: &Env, repo: &Path, paths: &[&str]) -> Result<Vec<String>> {
    let mut names: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
    if !cfg!(target_os = "macos") {
        return Ok(names);
    }
    let mut accented: Vec<&mut String> = names.iter_mut().filter(|n| !n.is_ascii()).collect();
    for chunk in accented.chunks_mut(NAMES_PER_CALL) {
        let mut args = vec!["check-attr", "-z", "text", "--"];
        args.extend(chunk.iter().map(|name| name.as_str()));
        // Each answer is `path NUL attribute NUL value NUL`.
        let output = run(env, repo, &args)?;
        let stored: Vec<String> = output.split('\0').step_by(3).map(String::from).collect();
        // The last NUL leaves an empty piece at the end.
        if stored.len() != chunk.len() + 1 {
            return Err(Error::GitOutput(output));
        }
        for (name, stored) in chunk.iter_mut().zip(stored) {
            **name = stored;
        }
    }
    Ok(names)
}

/// Every path with uncommitted changes, untracked files included.
pub(crate) fn uncommitted(env: &Env, repo: &Path) -> Result<Vec<String>> {
    let args = [
        "status",
        "--porcelain",
        "-z",
        "--untracked-files=all",
        "--no-renames",
        // Git would open each submodule, and stop at a broken one. `all` would also hide a file
        // that took a submodule's place.
        "--ignore-submodules=dirty",
    ];
    // Entries are `XY path`, NUL-separated.
    Ok(run(env, repo, &args)?
        .split('\0')
        .filter_map(|entry| entry.get(3..))
        .filter(|path| !path.is_empty())
        .map(String::from)
        .collect())
}

pub fn repo_state(env: &Env, repo: &Path) -> Result<RepoState> {
    let markers = [
        ("MERGE_HEAD", RepoState::Merging),
        ("rebase-merge", RepoState::Rebasing),
        ("rebase-apply", RepoState::Rebasing),
        ("CHERRY_PICK_HEAD", RepoState::CherryPicking),
        ("REVERT_HEAD", RepoState::Reverting),
    ];
    for (marker, state) in markers {
        // --git-path resolves worktrees and a moved git dir.
        let path = run(env, repo, &["rev-parse", "--git-path", marker])?;
        if repo.join(path.trim()).exists() {
            return Ok(state);
        }
    }
    match run(env, repo, &["symbolic-ref", "-q", "HEAD"]) {
        Ok(_) => Ok(RepoState::Ready),
        Err(Error::Git { .. }) => Ok(RepoState::Detached),
        Err(err) => Err(err),
    }
}

/// A git command for `dir` that can't prompt and isn't steered by git variables this process
/// inherited (a dotlens run from inside a git hook, for one).
pub(crate) fn command(env: &Env, dir: &Path) -> Command {
    let mut command = Command::new(&env.git);
    command
        .arg("-C")
        .arg(dir)
        // It would print each signed commit's check among what's read here.
        .args(["-c", "log.showSignature=false"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0");
    for inherited in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
    ] {
        command.env_remove(inherited);
    }
    command
}

/// Runs `git -C <repo> <args>` and returns stdout, or a typed error naming the command.
pub(crate) fn run(env: &Env, repo: &Path, args: &[&str]) -> Result<String> {
    run_input(env, repo, args, &[], &[])
}

/// [`run`] with extra environment variables (`GIT_INDEX_FILE` for a temporary index) and `input`
/// on stdin, for lists of any length: arguments have a size limit.
pub(crate) fn run_input(
    env: &Env,
    repo: &Path,
    args: &[&str],
    vars: &[(&str, &OsStr)],
    input: &[u8],
) -> Result<String> {
    run_bytes_with(env, repo, args, vars, input)
        .map(|out| String::from_utf8_lossy(&out).into_owned())
}

/// [`run`] returning stdout's bytes as they are, for file contents.
pub(crate) fn run_bytes(env: &Env, repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    run_bytes_with(env, repo, args, &[], &[])
}

/// [`run_input`] returning stdout's bytes as they are.
pub(crate) fn run_bytes_with(
    env: &Env,
    repo: &Path,
    args: &[&str],
    vars: &[(&str, &OsStr)],
    input: &[u8],
) -> Result<Vec<u8>> {
    let mut child = command(env, repo)
        .args(args)
        .envs(vars.iter().copied())
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| not_started(env, source))?;
    let stdin = child.stdin.take();
    let output = std::thread::scope(|scope| {
        if let Some(mut stdin) = stdin {
            // From a thread, since git may answer before it has read everything. A write fails
            // only when git stopped early, and its exit status says why.
            scope.spawn(move || stdin.write_all(input));
        }
        child.wait_with_output()
    })
    .map_err(|source| not_started(env, source))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(Error::Git {
            args: args.join(" "),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        })
    }
}

/// Runs `git -C <dir> <args>` in the user's terminal (for merge tools), returning whether it
/// succeeded.
pub(crate) fn run_interactive(env: &Env, dir: &Path, args: &[&str]) -> Result<bool> {
    let status = command(env, dir)
        .args(args)
        .status()
        .map_err(|source| not_started(env, source))?;
    Ok(status.success())
}

fn not_started(env: &Env, source: std::io::Error) -> Error {
    let path = env.git.clone();
    match source.kind() {
        std::io::ErrorKind::NotFound => Error::GitNotFound { path, source },
        _ => Error::GitNotStarted { path, source },
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use tempfile::TempDir;

    use super::*;

    /// Runs git for test setup, isolated from the user's config (no signing, no hooks).
    pub(crate) fn git(repo: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// A new repo with one empty commit; returns its hash. Its local config lets the engine's own
    /// git calls commit without the user's identity, signing or hooks.
    pub(crate) fn init_repo(repo: &Path) -> String {
        std::fs::create_dir_all(repo).unwrap();
        git(repo, &["init", "-q", "-b", "main"]);
        let no_hooks = repo.join(".git/no-hooks");
        std::fs::create_dir_all(&no_hooks).unwrap();
        for (key, value) in [
            ("user.name", "Test"),
            ("user.email", "test@example.com"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", no_hooks.to_str().unwrap()),
        ] {
            git(repo, &["config", key, value]);
        }
        git(repo, &["commit", "-q", "--allow-empty", "-m", "root"]);
        git(repo, &["rev-parse", "HEAD"]).trim().to_string()
    }

    /// Writes a script that can be run at once, from a process of its own: a file open for writing
    /// can't be run on Linux ("Text file busy"), and a process another test starts at that moment
    /// would hold this one's open files for a while.
    pub(crate) fn write_script(path: &Path, text: &str) {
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

    /// A git that has `text` as the person's own config, in a home under `dir`. Through HOME, since
    /// GIT_CONFIG_GLOBAL came with git 2.32 and an older git ignores it.
    pub(crate) fn git_with_config(dir: &Path, text: &str) -> PathBuf {
        let home = dir.join("configured-home");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join(".gitconfig"), text).unwrap();
        let wrapper = dir.join("configured-git");
        let script = format!(
            "#!/bin/sh\nunset GIT_CONFIG_GLOBAL XDG_CONFIG_HOME\nexport HOME='{}'\nexec git \"$@\"\n",
            home.display()
        );
        write_script(&wrapper, &script);
        wrapper
    }

    /// A `git` for `Env::git` that ignores the user's global and system config and commits as
    /// a test identity, for repos the engine creates itself (init, clone).
    pub(crate) fn isolated_git(dir: &Path) -> PathBuf {
        let path = dir.join("isolated-git");
        let script = "#!/bin/sh\n\
            export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\n\
            export GIT_AUTHOR_NAME=Test GIT_AUTHOR_EMAIL=test@example.com\n\
            export GIT_COMMITTER_NAME=Test GIT_COMMITTER_EMAIL=test@example.com\n\
            exec git \"$@\"\n";
        write_script(&path, script);
        path
    }

    /// A `git` for `Env::git` that fails when its arguments match `pattern`, one of the shell's.
    pub(crate) fn git_failing_on(dir: &Path, pattern: &str) -> PathBuf {
        let path = dir.join("failing-git");
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in {pattern}) echo refused >&2; exit 1;; esac\nexec git \"$@\"\n"
        );
        write_script(&path, &script);
        path
    }

    /// A `git` for `Env::git` that adds each call's arguments to `log`, one line per call.
    pub(crate) fn logging_git(dir: &Path, log: &Path) -> PathBuf {
        let path = dir.join("logging-git");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec git \"$@\"\n",
            log.display()
        );
        write_script(&path, &script);
        path
    }

    fn env_in(dir: &Path) -> Env {
        let home = dir.join("home");
        Env::from_vars(|name| (name == "HOME").then(|| OsString::from(&home))).unwrap()
    }

    #[test]
    fn a_script_runs_while_other_tests_start_processes() {
        let dir = TempDir::new().unwrap();
        std::thread::scope(|scope| {
            for worker in 0..8 {
                let dir = dir.path();
                scope.spawn(move || {
                    for round in 0..40 {
                        let script = dir.join(format!("{worker}-{round}"));
                        write_script(&script, "#!/bin/sh\nexit 0\n");
                        let ran = Command::new(&script).status();
                        assert!(ran.as_ref().is_ok_and(|s| s.success()), "{ran:?}");
                    }
                });
            }
        });
    }

    #[test]
    fn commands_cant_prompt_and_ignore_inherited_git_variables() {
        let dir = TempDir::new().unwrap();
        let env = env_in(dir.path());

        let command = command(&env, dir.path());

        let vars: Vec<(String, Option<String>)> = command
            .get_envs()
            .map(|(k, v)| {
                let value = v.map(|v| v.to_string_lossy().into_owned());
                (k.to_string_lossy().into_owned(), value)
            })
            .collect();
        for (name, value) in [
            ("GIT_TERMINAL_PROMPT", Some("0")),
            ("GIT_OPTIONAL_LOCKS", Some("0")),
            ("GIT_DIR", None),
            ("GIT_WORK_TREE", None),
            ("GIT_INDEX_FILE", None),
            ("GIT_COMMON_DIR", None),
        ] {
            let expected = (name.to_string(), value.map(String::from));
            assert!(vars.contains(&expected), "{name}: {vars:?}");
        }
    }

    #[test]
    fn dirty_paths_lists_changed_and_untracked_paths_among_those_asked() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        init_repo(&repo);
        for name in ["kept", "edited"] {
            std::fs::write(repo.join(name), "v1").unwrap();
        }
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "files"]);
        std::fs::write(repo.join("edited"), "v2").unwrap();
        std::fs::create_dir_all(repo.join("new")).unwrap();
        std::fs::write(repo.join("new/file"), "x").unwrap();
        std::fs::write(repo.join("unasked"), "x").unwrap();
        let env = env_in(dir.path());

        let dirty = dirty_paths(&env, &repo, &["kept", "edited", "new/file"]).unwrap();

        assert_eq!(dirty, ["edited", "new/file"]);
        assert_eq!(
            head(&env, &repo).unwrap(),
            git(&repo, &["rev-parse", "HEAD"]).trim()
        );
    }

    // Git reports a staged rename as one entry unless told not to, which would hide the old path.
    #[test]
    fn dirty_paths_sees_the_old_path_of_a_staged_rename() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        init_repo(&repo);
        std::fs::write(repo.join("old"), "the same contents").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "files"]);
        git(&repo, &["mv", "old", "new"]);
        let env = env_in(dir.path());

        assert_eq!(dirty_paths(&env, &repo, &["old"]).unwrap(), ["old"]);
        assert_eq!(dirty_paths(&env, &repo, &["new"]).unwrap(), ["new"]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn dirty_paths_sees_a_name_whose_accents_git_spells_otherwise() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        init_repo(&repo);
        std::fs::write(repo.join("cafe\u{301}"), "x").unwrap();
        let env = env_in(dir.path());

        assert_eq!(
            dirty_paths(&env, &repo, &["cafe\u{301}"]).unwrap(),
            ["caf\u{e9}"]
        );
    }

    // Git composes an accent, but leaves alone a character Unicode would replace by another
    // (U+FA19, in Japanese names). More names than one call takes, and odd ones among them.
    #[cfg(target_os = "macos")]
    #[test]
    fn stored_names_are_the_ones_git_add_stores() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        init_repo(&repo);
        let env = env_in(dir.path());
        let mut names: Vec<String> = (0..NAMES_PER_CALL + 10)
            .map(|i| format!("{i} e\u{301}"))
            .collect();
        names.extend(
            [
                "\u{fa19}",
                "-e\u{301}",
                "two\nlines e\u{301}",
                "[e\u{301}]",
                "plain",
            ]
            .map(String::from),
        );
        for name in &names {
            std::fs::write(repo.join(name), "x").unwrap();
        }
        git(&repo, &["add", "-A"]);
        let listed = git(&repo, &["ls-files", "-z"]);
        let mut added: Vec<&str> = listed.split_terminator('\0').collect();

        let paths: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut stored = stored_names(&env, &repo, &paths).unwrap();

        assert_eq!(stored[0], "0 \u{e9}");
        assert_eq!(stored.last().unwrap(), "plain");
        added.sort();
        stored.sort();
        assert_eq!(stored, added);
    }

    // Git answers while it still reads, so both pipes have to move at once.
    #[test]
    fn input_and_output_larger_than_a_pipe_go_through() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        let root = init_repo(&repo);
        let env = env_in(dir.path());
        let asked = format!("{root}\n").repeat(20_000);

        let args = ["cat-file", "--batch-check"];
        let answered = run_input(&env, &repo, &args, &[], asked.as_bytes()).unwrap();

        assert_eq!(answered.lines().count(), 20_000);
    }

    #[test]
    fn repo_state_names_merges_rebases_and_detached_heads() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        init_repo(&repo);
        let env = env_in(dir.path());
        let commit = |contents: &str, message: &str| {
            std::fs::write(repo.join("f"), contents).unwrap();
            git(&repo, &["add", "f"]);
            git(&repo, &["commit", "-q", "-m", message]);
        };
        commit("base", "base");
        assert_eq!(repo_state(&env, &repo).unwrap(), RepoState::Ready);

        git(&repo, &["checkout", "-q", "-b", "other"]);
        commit("other", "other");
        git(&repo, &["checkout", "-q", "main"]);
        commit("main", "main");
        let conflicted = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@e",
                "merge",
                "-q",
                "other",
            ])
            .output()
            .unwrap();
        assert!(!conflicted.status.success());
        assert_eq!(repo_state(&env, &repo).unwrap(), RepoState::Merging);
        git(&repo, &["merge", "--abort"]);

        let rebase = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@e",
                "rebase",
                "-q",
                "other",
            ])
            .output()
            .unwrap();
        assert!(!rebase.status.success());
        assert_eq!(repo_state(&env, &repo).unwrap(), RepoState::Rebasing);
        git(&repo, &["rebase", "--abort"]);

        git(&repo, &["checkout", "-q", "--detach", "HEAD"]);
        assert_eq!(repo_state(&env, &repo).unwrap(), RepoState::Detached);
    }

    #[test]
    fn root_commit_is_the_first_commit_from_head() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        let root = init_repo(&repo);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "second"]);

        assert_eq!(root_commit(&env_in(dir.path()), &repo).unwrap(), root);
    }

    #[test]
    fn with_two_roots_the_smallest_wins() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        let first = init_repo(&repo);
        git(&repo, &["checkout", "-q", "--orphan", "other"]);
        git(
            &repo,
            &["commit", "-q", "--allow-empty", "-m", "other root"],
        );
        let second = git(&repo, &["rev-parse", "HEAD"]).trim().to_string();
        git(&repo, &["checkout", "-q", "main"]);
        git(
            &repo,
            &[
                "merge",
                "-q",
                "--allow-unrelated-histories",
                "-m",
                "join",
                "other",
            ],
        );

        let root = root_commit(&env_in(dir.path()), &repo).unwrap();

        assert_eq!(root, first.min(second));
    }

    #[test]
    fn a_repo_without_commits_is_its_own_error() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);

        let err = root_commit(&env_in(dir.path()), &repo).unwrap_err();

        assert!(matches!(err, Error::RepoHasNoCommits(_)), "{err:?}");
    }

    #[test]
    fn a_folder_that_isnt_a_repo_is_a_git_error_with_its_message() {
        let dir = TempDir::new().unwrap();
        let folder = dir.path().join("plain");
        std::fs::create_dir_all(&folder).unwrap();

        let err = root_commit(&env_in(dir.path()), &folder).unwrap_err();

        assert!(
            matches!(&err, Error::Git { stderr, .. } if stderr.contains("not a git repository")),
            "{err:?}"
        );
    }

    #[test]
    fn missing_git_is_its_own_error() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        init_repo(&repo);
        let env = Env {
            git: PathBuf::from("/nonexistent/git"),
            ..env_in(dir.path())
        };

        let err = root_commit(&env, &repo).unwrap_err();

        assert!(matches!(err, Error::GitNotFound { .. }), "{err:?}");
    }
    #[test]
    fn a_git_that_cant_start_isnt_called_missing() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        init_repo(&repo);
        let not_a_program = dir.path().join("git");
        std::fs::write(&not_a_program, "").unwrap();
        let env = Env {
            git: not_a_program,
            ..env_in(dir.path())
        };

        let err = root_commit(&env, &repo).unwrap_err();

        assert!(matches!(err, Error::GitNotStarted { .. }), "{err:?}");
    }

    // With `log.showSignature`, git prints the check of each signed commit into the log's output.
    #[test]
    fn signature_checks_stay_out_of_what_git_prints() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("repo");
        init_repo(&repo);
        let gpg = dir.path().join("gpg");
        write_script(
            &gpg,
            "#!/bin/sh\ncat > /dev/null\n\
             case \"$*\" in\n\
             *--verify*) echo 'checked by gpg' >&2 ;;\n\
             *) printf '\\n[GNUPG:] SIG_CREATED \\n' >&2\n\
                printf -- '-----BEGIN PGP SIGNATURE-----\\n\\nx\\n-----END PGP SIGNATURE-----\\n' ;;\n\
             esac\n",
        );
        for (key, value) in [
            ("gpg.program", gpg.to_str().unwrap()),
            ("log.showSignature", "true"),
        ] {
            git(&repo, &["config", key, value]);
        }
        std::fs::write(repo.join("a"), "1").unwrap();
        git(&repo, &["add", "a"]);
        git(
            &repo,
            &["commit", "-q", "-S", "-m", "Capture a\n\nMachine: laptop"],
        );
        assert!(git(&repo, &["log", "-1"]).contains("checked by gpg"));

        let format = "--format=%(trailers:key=Machine,valueonly)";
        let machine = run(&env_in(dir.path()), &repo, &["log", "-1", format]).unwrap();

        assert_eq!(machine.trim(), "laptop");
    }
}
