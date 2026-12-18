use std::io::{self, IsTerminal};
use std::process::ExitCode;

use clap::Parser;
use dotlens::{Cli, Launch, Terminal, help, is_set_up, launch, run};
use dotlens_core::Env;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = Env::from_process()
        .map_err(dotlens::CliError::from)
        .and_then(|env| {
            let terminal = io::stdin().is_terminal() && io::stdout().is_terminal();
            let command = match launch(cli.command, terminal, is_set_up(&env)) {
                Launch::Command(command) => command,
                Launch::Tui => dotlens::Command::Tui { theme: cli.theme },
                Launch::Help => {
                    // What clap does for a missing command: usage on stderr, exit code 2.
                    eprint!("{}", help());
                    return Ok(ExitCode::from(2));
                }
            };
            let cwd = std::env::current_dir()?;
            let stdin = io::stdin();
            let mut terminal = Terminal {
                out: &mut io::stdout(),
                interactive: stdin.is_terminal(),
                input: &mut stdin.lock(),
            };
            run(command, env, &cwd, &mut terminal).map(|()| ExitCode::SUCCESS)
        });
    match result {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
