//! Helpers shared by the CLI tests.

#![allow(dead_code)]

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;

use clap::Parser;
use dotlens::{Cli, Terminal, run};
use dotlens_core::Env;

/// One run: what it printed, and the error it ended with, if any.
pub struct Run {
    pub out: String,
    pub err: Option<String>,
}

/// Runs the CLI with `env` from `cwd`. `answers` is `None` for a run without a terminal, or
/// the lines a person types. Paths under `root` print as `[tmp]`.
pub fn run_cli(env: &Env, cwd: &Path, args: &[&str], answers: Option<&str>, root: &Path) -> Run {
    let cli = Cli::try_parse_from(std::iter::once("dotlens").chain(args.iter().copied())).unwrap();
    let mut out = Vec::new();
    let mut input = Cursor::new(answers.unwrap_or("").as_bytes().to_vec());
    let mut terminal = Terminal {
        out: &mut out,
        input: &mut input,
        interactive: answers.is_some(),
    };
    let command = cli.command.expect("tests name a command");
    let result = run(command, env.clone(), cwd, &mut terminal);
    let redact = |text: String| text.replace(&root.display().to_string(), "[tmp]");
    Run {
        out: redact(String::from_utf8(out).unwrap()),
        err: result.err().map(|err| redact(err.to_string())),
    }
}

pub fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

/// Writes a script that can be run at once, from a process of its own: a file open for writing
/// can't be run on Linux ("Text file busy"), and a process another test starts at that moment
/// would hold this one's open files for a while.
pub fn write_script(path: &Path, text: &str) {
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

/// Runs git for test setup, isolated from the user's config.
pub fn git(repo: &Path, args: &[&str]) -> String {
    git_with(Path::new("git"), repo, args)
}

/// [`git`] through a given executable, such as [`isolated_git`] for commits whose ids must be
/// the same in every run.
pub fn git_with(git: &Path, repo: &Path, args: &[&str]) -> String {
    let output = Command::new(git)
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

/// A `git` for `Env::git` that ignores the user's config, commits as a test identity, and pins
/// commit dates, so a commit made by hand has the same id in every run. One dotlens makes doesn't:
/// it holds its machine's id, which is random.
pub fn isolated_git(dir: &Path) -> PathBuf {
    let path = dir.join("isolated-git");
    let script = "#!/bin/sh\n\
        export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\n\
        export GIT_AUTHOR_NAME=Test GIT_AUTHOR_EMAIL=test@example.com\n\
        export GIT_COMMITTER_NAME=Test GIT_COMMITTER_EMAIL=test@example.com\n\
        export GIT_AUTHOR_DATE=2026-01-01T00:00:00Z GIT_COMMITTER_DATE=2026-01-01T00:00:00Z\n\
        exec git \"$@\"\n";
    write_script(&path, script);
    path
}
