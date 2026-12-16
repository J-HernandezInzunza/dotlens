//! Git through the user's `git` CLI, so their config, credentials and hooks apply.

use std::path::Path;
use std::process::Command;

use crate::{Env, Error, Result};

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

/// Runs `git -C <repo> <args>` and returns stdout, or a typed error naming the command.
pub(crate) fn run(env: &Env, repo: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new(&env.git)
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|source| Error::GitNotFound {
            path: env.git.clone(),
            source,
        })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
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
    let status = Command::new(&env.git)
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .map_err(|source| Error::GitNotFound {
            path: env.git.clone(),
            source,
        })?;
    Ok(status.success())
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

    fn env_in(dir: &Path) -> Env {
        let home = dir.join("home");
        Env::from_vars(|name| (name == "HOME").then(|| OsString::from(&home))).unwrap()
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
}
