//! The dotlens CLI over the engine. Every write shows its plan first and asks once; `--yes`
//! answers for scripts, and with no terminal and no `--yes` nothing is written.

mod args;
mod capture;
mod render;
mod restore;
mod rules;
mod setup;
mod status;
mod sync;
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
    /// Create a data repo and set this machine up to use it
    Init {
        /// Where the data repo goes
        #[arg(default_value = "~/dotfiles")]
        path: String,
        /// This machine's name in commits (default: its host name)
        #[arg(long)]
        machine: Option<String>,
        /// The first profile's name
        #[arg(long, default_value = "base")]
        profile: String,
        /// Track every suggested file and app folder found here without asking
        #[arg(long, short)]
        yes: bool,
    },
    /// Clone an existing data repo and set this machine up to use it
    Clone {
        url: String,
        /// Where the data repo goes
        #[arg(default_value = "~/dotfiles")]
        path: String,
        /// This machine's name in commits (default: its host name)
        #[arg(long)]
        machine: Option<String>,
        /// A profile this machine uses; repeat for several (default: ask, or the only one)
        #[arg(long)]
        profile: Vec<String>,
    },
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
        /// Track, capture what tracking adds, or accept a newer recipe, without asking
        #[arg(long, short)]
        yes: bool,
    },
    /// Leave paths inside a tracked folder out from now on
    Ignore {
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Stop tracking a whole file or folder; the files here stay
    Untrack {
        path: String,
        /// Untrack without asking
        #[arg(long, short)]
        yes: bool,
    },
    /// Copy this machine's changes into the data repo and commit them
    Capture {
        /// Only these files or folders (default: everything changed here)
        paths: Vec<String>,
        /// For a file changed, deleted or new elsewhere, or changed on both sides: keep this
        /// machine's version (a file new elsewhere leaves the data repo)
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
        /// For a file changed on both sides: merge the two (git's merge tool if needed), write
        /// the result here and capture it
        #[arg(long, value_name = "PATH")]
        merge: Vec<String>,
        /// Restore without asking
        #[arg(long, short)]
        yes: bool,
    },
    /// Send captured commits to the remote, after a secret scan of everything outgoing
    Push {
        /// Answer the first push's question without asking
        #[arg(long, short)]
        yes: bool,
    },
    /// Bring in other machines' commits; only fast-forwards
    Pull,
    /// Show what dotlens always leaves out, and the recipes; with a name, one recipe
    Rules {
        /// A recipe's name, such as `pi`
        recipe: Option<String>,
    },
    /// Put back what a restore or a merge replaced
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

    /// A yes-or-no question; anything but yes is no.
    fn ask_yes(&mut self, question: &str) -> Result<bool, CliError> {
        let answer = self.ask(question)?;
        Ok(matches!(answer.to_lowercase().as_str(), "y" | "yes"))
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
        self.ask_yes(&format!("{question} [y/N]"))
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
    let command = match cli.command {
        Command::Init {
            path,
            machine,
            profile,
            yes,
        } => {
            let repo = args::folder(&path, &env.home, cwd);
            return setup::init(env, term, &repo, machine, profile, yes);
        }
        Command::Clone {
            url,
            path,
            machine,
            profile,
        } => {
            let repo = args::folder(&path, &env.home, cwd);
            return setup::clone(env, term, &url, &repo, machine, profile);
        }
        Command::Rules { recipe } => return rules::rules(term, recipe),
        other => other,
    };
    let config = MachineConfig::path(&env);
    if !config.exists() {
        return Err(CliError::Message(format!(
            "this machine isn't set up for dotlens yet: there's no `{}`",
            config.display()
        )));
    }
    let mut ctx = Context::load(env)?;
    match command {
        Command::Init { .. } | Command::Clone { .. } | Command::Rules { .. } => {
            unreachable!("handled above")
        }
        Command::Push { yes } => sync::push(&ctx, term, yes),
        Command::Pull => sync::pull(&mut ctx, term),
        Command::Status { all } => status::status(&ctx, term, all),
        Command::Track { path, profile, yes } => {
            let target = args::home_path(&path, &ctx.env().home, cwd)?;
            track::track(&mut ctx, term, &target, profile, yes)
        }
        Command::Ignore { paths } => {
            let paths = args::home_paths(&paths, &ctx.env().home, cwd)?;
            track::ignore(&mut ctx, term, &paths)
        }
        Command::Untrack { path, yes } => {
            let path = args::home_path(&path, &ctx.env().home, cwd)?;
            track::untrack(&mut ctx, term, &path, yes)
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
