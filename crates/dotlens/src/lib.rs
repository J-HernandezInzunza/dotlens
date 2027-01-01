//! The dotlens CLI over the engine. Every write shows its plan first and asks once; `--yes`
//! answers for scripts, and with no terminal and no `--yes` nothing is written.

mod args;
mod capture;
mod profile;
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
    about = "Sync your dotfiles across machines, and see every change first",
    args_conflicts_with_subcommands = true
)]
pub struct Cli {
    /// The TUI's colors, over the machine config's `theme`
    #[arg(long, value_enum)]
    pub theme: Option<ThemeArg>,
    /// None opens the TUI on a terminal; see `launch`.
    #[command(subcommand)]
    pub command: Option<Command>,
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
        /// The first profile's name (default: ask, or `base` without a terminal or with --yes)
        #[arg(long)]
        profile: Option<String>,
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
        /// The profile this machine uses (default: ask, or the only one without a terminal)
        #[arg(long)]
        profile: Option<String>,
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
        /// The profile to keep it in; only matters when this machine's config lists several
        #[arg(long)]
        profile: Option<String>,
        /// Take all of a folder: not only its recipe's files, or the rest of one that's partly
        /// tracked
        #[arg(long)]
        all: bool,
        /// Track a link into another git repo as a link, instead of replacing it with a real copy
        #[arg(long)]
        keep_link: bool,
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
        /// machine's version, for every machine that uses the profile (a file new elsewhere
        /// leaves the data repo)
        #[arg(long, value_name = "PATH")]
        keep_live: Vec<String>,
        /// Capture without asking
        #[arg(long, short)]
        yes: bool,
    },
    /// Write the data repo's changes onto this machine, after a backup
    Apply {
        /// Only these files or folders (default: everything changed elsewhere)
        paths: Vec<String>,
        /// For a file changed on both sides, or deleted here: take the data repo's version
        #[arg(long, value_name = "PATH")]
        take_snapshot: Vec<String>,
        /// For a file changed on both sides: merge the two (git's merge tool if needed), write
        /// the result here and capture it
        #[arg(long, value_name = "PATH")]
        merge: Vec<String>,
        /// Apply without asking
        #[arg(long, short)]
        yes: bool,
    },
    /// Send captured commits to the remote, after a secret scan of everything outgoing
    Push {
        /// Answer the first push's question without asking
        #[arg(long, short)]
        yes: bool,
    },
    /// Bring in other machines' commits; only fast-forwards unless --rebase
    Pull {
        /// When both sides moved on, put this machine's commits after the remote's (a rebase;
        /// a conflict changes nothing)
        #[arg(long)]
        rebase: bool,
    },
    /// List the profiles, switch this machine to another, or add and remove them
    Profile {
        #[command(subcommand)]
        change: Option<ProfileCommand>,
    },
    /// Show what dotlens always leaves out, and the recipes; with a name, one recipe
    Rules {
        /// A recipe's name, such as `pi`
        recipe: Option<String>,
    },
    /// Put back what an apply or merge replaced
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
    /// Open the TUI (what `dotlens` alone opens on a terminal)
    Tui {
        /// Its colors, over the machine config's `theme`
        #[arg(long, value_enum)]
        theme: Option<ThemeArg>,
    },
}

#[derive(Debug, Subcommand)]
pub enum ProfileCommand {
    /// List the profiles, as `dotlens profile` alone does
    List,
    /// Switch this machine to a profile, after showing what changes; nothing in home does
    Use {
        name: String,
        /// Switch without asking
        #[arg(long, short)]
        yes: bool,
    },
    /// Create a profile in the data repo; this machine doesn't switch to it
    Add {
        name: String,
        /// Start it as a copy of the one this machine uses (default: ask, or empty without a
        /// terminal)
        #[arg(long)]
        copy: bool,
    },
    /// Remove a profile and its files from the data repo; no machine's own files change
    Remove {
        name: String,
        /// Remove without asking
        #[arg(long, short)]
        yes: bool,
    },
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum ThemeArg {
    Dark,
    Light,
}

impl From<ThemeArg> for dotlens_core::Theme {
    fn from(theme: ThemeArg) -> dotlens_core::Theme {
        match theme {
            ThemeArg::Dark => dotlens_core::Theme::Dark,
            ThemeArg::Light => dotlens_core::Theme::Light,
        }
    }
}

/// What a run of the binary does.
#[derive(Debug)]
pub enum Launch {
    Tui,
    /// Usage on stderr, as for any missing command.
    Help,
    Command(Command),
}

/// `dotlens` alone opens the TUI when a person is at a terminal (stdin and stdout)
/// and the machine is set up; otherwise it prints help, so scripts and first-time users see the
/// commands. A named command always runs, `tui` included.
pub fn launch(command: Option<Command>, terminal: bool, set_up: bool) -> Launch {
    match command {
        Some(command) => Launch::Command(command),
        None if terminal && set_up => Launch::Tui,
        None => Launch::Help,
    }
}

/// The usage text `dotlens --help` prints.
pub fn help() -> String {
    use clap::CommandFactory;
    Cli::command().render_help().to_string()
}

/// Whether this machine has a machine config (`init` or `clone` has run).
pub fn is_set_up(env: &Env) -> bool {
    MachineConfig::path(env).exists()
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
        Ok(self.ask_line(question)?.unwrap_or_default())
    }

    /// [`Terminal::ask`], with `None` at end of input.
    fn ask_line(&mut self, question: &str) -> Result<Option<String>, CliError> {
        write!(self.out, "{question} ")?;
        self.out.flush()?;
        let mut answer = String::new();
        let read = self.input.read_line(&mut answer)?;
        Ok((read > 0).then(|| answer.trim().to_string()))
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

impl From<dotlens_tui::Error> for CliError {
    fn from(err: dotlens_tui::Error) -> CliError {
        match err {
            dotlens_tui::Error::Engine(err) => CliError::Engine(err),
            dotlens_tui::Error::Io(err) => CliError::Io(err),
        }
    }
}

impl From<io::Error> for CliError {
    fn from(err: io::Error) -> CliError {
        CliError::Io(err)
    }
}

/// Runs one command. `cwd` resolves relative path arguments.
pub fn run(command: Command, env: Env, cwd: &Path, term: &mut Terminal) -> Result<(), CliError> {
    let command = match command {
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
    if !is_set_up(&env) {
        return Err(CliError::Message(format!(
            "this machine isn't set up for dotlens yet: there's no `{}`",
            MachineConfig::path(&env).display()
        )));
    }
    if let Command::Profile { change } = command {
        return profile::profile(env, term, change);
    }
    let mut ctx = Context::load(env)?;
    match command {
        Command::Init { .. }
        | Command::Clone { .. }
        | Command::Rules { .. }
        | Command::Profile { .. } => {
            unreachable!("handled above")
        }
        Command::Push { yes } => sync::push(&ctx, term, yes),
        Command::Pull { rebase } => sync::pull(&mut ctx, term, rebase),
        Command::Tui { theme } => Ok(dotlens_tui::run(&mut ctx, theme.map(Into::into))?),
        Command::Status { all } => status::status(&ctx, term, all),
        Command::Track {
            path,
            profile,
            all,
            keep_link,
            yes,
        } => {
            let target = args::home_path(&path, &ctx.env().home, cwd)?;
            let how = track::How {
                profile,
                all,
                keep_link,
            };
            track::track(&mut ctx, term, &target, how, yes)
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
        Command::Apply {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Option<Command> {
        Cli::try_parse_from(std::iter::once("dotlens").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[test]
    fn no_command_on_a_terminal_opens_the_tui() {
        assert!(matches!(launch(parse(&[]), true, true), Launch::Tui));
    }

    #[test]
    fn no_command_without_a_terminal_prints_help() {
        assert!(matches!(launch(parse(&[]), false, true), Launch::Help));
        assert!(matches!(launch(parse(&[]), false, false), Launch::Help));
    }

    #[test]
    fn no_command_on_a_machine_not_set_up_prints_help() {
        // Someone trying dotlens for the first time sees `init` and `clone`, not an error.
        assert!(matches!(launch(parse(&[]), true, false), Launch::Help));
    }

    #[test]
    fn the_tui_command_always_opens_it() {
        for (terminal, set_up) in [(true, true), (false, true), (true, false), (false, false)] {
            assert!(
                matches!(
                    launch(parse(&["tui"]), terminal, set_up),
                    Launch::Command(Command::Tui { theme: None })
                ),
                "terminal {terminal}, set up {set_up}"
            );
        }
    }

    #[test]
    fn a_named_command_runs_whatever_the_terminal() {
        for terminal in [true, false] {
            assert!(matches!(
                launch(parse(&["status"]), terminal, true),
                Launch::Command(Command::Status { all: false })
            ));
        }
    }

    #[test]
    fn theme_goes_on_dotlens_alone_or_on_tui() {
        let cli = Cli::try_parse_from(["dotlens", "--theme", "light"]).unwrap();
        assert!(matches!(
            (cli.theme, cli.command),
            (Some(ThemeArg::Light), None)
        ));
        let cli = Cli::try_parse_from(["dotlens", "tui", "--theme", "dark"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Command::Tui {
                theme: Some(ThemeArg::Dark)
            })
        ));
        assert!(Cli::try_parse_from(["dotlens", "--theme", "light", "status"]).is_err());
        assert!(Cli::try_parse_from(["dotlens", "--theme", "blue"]).is_err());
    }

    #[test]
    fn help_lists_the_tui_command() {
        let help = help();
        assert!(
            help.contains("Usage: dotlens [OPTIONS]\n       dotlens <COMMAND>"),
            "{help}"
        );
        assert!(help.contains("\n  tui "), "{help}");
    }
}
