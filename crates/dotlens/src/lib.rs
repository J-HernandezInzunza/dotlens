//! The dotlens CLI over the engine. Every write shows its plan first and asks once; `--yes`
//! answers for scripts, and with no terminal and no `--yes` nothing is written.

mod args;
mod capture;
mod render;
mod restore;
mod status;
mod track;

use std::fmt;
use std::io::{self, BufRead, Write};
use std::path::Path;

use clap::{Parser, Subcommand};
use dotlens_core::{Context, Env, MachineConfig};

#[derive(Debug, Parser)]
#[command(
    name = "dotlens",
    version,
    about = "See your dotfiles before you sync them"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Show what changed here, on other machines, or on both since the last sync
    Status {
        /// List files that are in sync too
        #[arg(long)]
        all: bool,
    },
    /// Start tracking a file or folder; on a tracked folder, review a newer recipe
    Track {
        path: String,
        /// The profile to keep it in; needed when this machine uses more than one
        #[arg(long)]
        profile: Option<String>,
        /// Accept a newer recipe without asking
        #[arg(long, short)]
        yes: bool,
    },
    /// Leave paths inside a tracked folder out from now on
    Ignore {
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Copy this machine's changes into the data repo and commit them
    Capture {
        /// Only these files or folders (default: everything changed here)
        paths: Vec<String>,
        /// For a file changed on both sides, or deleted elsewhere: keep this machine's version
        #[arg(long, value_name = "PATH")]
        keep_live: Vec<String>,
        /// Capture without asking
        #[arg(long, short)]
        yes: bool,
    },
    /// Write changes from the data repo onto this machine, after a backup
    Restore {
        /// Only these files or folders (default: everything changed elsewhere)
        paths: Vec<String>,
        /// For a file changed on both sides, or deleted here: take the data repo's version
        #[arg(long, value_name = "PATH")]
        take_snapshot: Vec<String>,
        /// For a file changed on both sides: merge the two, with git's merge tool if needed
        #[arg(long, value_name = "PATH")]
        merge: Vec<String>,
        /// Restore without asking
        #[arg(long, short)]
        yes: bool,
    },
    /// Put back what a restore replaced
    Undo {
        /// Which backup (default: the newest)
        backup: Option<String>,
        /// List the backups instead
        #[arg(long)]
        list: bool,
        /// Undo without asking
        #[arg(long, short)]
        yes: bool,
    },
}

/// Where output goes and answers come from.
pub struct Terminal<'a> {
    pub out: &'a mut dyn Write,
    pub input: &'a mut dyn BufRead,
    /// A person can answer questions (stdin is a terminal).
    pub interactive: bool,
}

impl Terminal<'_> {
    /// Asks and returns the trimmed answer; empty at end of input.
    fn ask(&mut self, question: &str) -> Result<String, CliError> {
        write!(self.out, "{question} ")?;
        self.out.flush()?;
        let mut answer = String::new();
        self.input.read_line(&mut answer)?;
        Ok(answer.trim().to_string())
    }

    /// One yes-or-no before a write. `yes` answers for scripts; with no terminal to ask on,
    /// refuses with how to go ahead.
    fn confirm(&mut self, question: &str, yes: bool) -> Result<bool, CliError> {
        if yes {
            return Ok(true);
        }
        if !self.interactive {
            return Err(CliError::Message(
                "nothing written: there's no terminal to confirm on; run again with --yes".into(),
            ));
        }
        let answer = self.ask(&format!("{question} [y/N]"))?;
        Ok(matches!(answer.to_lowercase().as_str(), "y" | "yes"))
    }
}

#[derive(Debug)]
pub enum CliError {
    Engine(dotlens_core::Error),
    Io(io::Error),
    /// A refusal or usage problem, worded for the person at the terminal.
    Message(String),
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::Engine(err) => {
                write!(f, "{err}")?;
                // Add causes the message doesn't already include (an OS error behind "can't read").
                let mut shown = err.to_string();
                let mut source = std::error::Error::source(err);
                while let Some(cause) = source {
                    let cause_text = cause.to_string();
                    if !shown.contains(&cause_text) {
                        write!(f, ": {cause_text}")?;
                        shown.push_str(&cause_text);
                    }
                    source = cause.source();
                }
                Ok(())
            }
            CliError::Io(err) => write!(f, "{err}"),
            CliError::Message(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for CliError {}

impl From<dotlens_core::Error> for CliError {
    fn from(err: dotlens_core::Error) -> CliError {
        CliError::Engine(err)
    }
}

impl From<io::Error> for CliError {
    fn from(err: io::Error) -> CliError {
        CliError::Io(err)
    }
}

/// Runs one command. `cwd` resolves relative path arguments.
pub fn run(cli: Cli, env: Env, cwd: &Path, term: &mut Terminal) -> Result<(), CliError> {
    let config = MachineConfig::path(&env);
    if !config.exists() {
        return Err(CliError::Message(format!(
            "this machine isn't set up for dotlens yet: there's no `{}`",
            config.display()
        )));
    }
    let mut ctx = Context::load(env)?;
    match cli.command {
        Command::Status { all } => status::status(&ctx, term, all),
        Command::Track { path, profile, yes } => {
            let target = args::home_path(&path, &ctx.env().home, cwd)?;
            track::track(&mut ctx, term, &target, profile, yes)
        }
        Command::Ignore { paths } => {
            let paths = args::home_paths(&paths, &ctx.env().home, cwd)?;
            track::ignore(&mut ctx, term, &paths)
        }
        Command::Capture {
            paths,
            keep_live,
            yes,
        } => {
            let choice = capture::Choice {
                paths: args::home_paths(&paths, &ctx.env().home, cwd)?,
                keep_live: args::home_paths(&keep_live, &ctx.env().home, cwd)?,
            };
            capture::capture(&mut ctx, term, &choice, yes)
        }
        Command::Restore {
            paths,
            take_snapshot,
            merge,
            yes,
        } => {
            let choice = restore::Choice {
                paths: args::home_paths(&paths, &ctx.env().home, cwd)?,
                take_snapshot: args::home_paths(&take_snapshot, &ctx.env().home, cwd)?,
                merge: args::home_paths(&merge, &ctx.env().home, cwd)?,
            };
            restore::restore(&mut ctx, term, &choice, yes)
        }
        Command::Undo { backup, list, yes } => {
            if list {
                restore::list_backups(&ctx, term)
            } else {
                restore::undo(&mut ctx, term, backup, yes)
            }
        }
    }
}
