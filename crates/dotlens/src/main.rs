use std::io::{self, IsTerminal};
use std::process::ExitCode;

use clap::Parser;
use dotlens::{Cli, Terminal, run};
use dotlens_core::Env;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = Env::from_process()
        .map_err(dotlens::CliError::from)
        .and_then(|env| {
            let cwd = std::env::current_dir()?;
            let stdin = io::stdin();
            let mut terminal = Terminal {
                out: &mut io::stdout(),
                interactive: stdin.is_terminal(),
                input: &mut stdin.lock(),
            };
            run(cli, env, &cwd, &mut terminal)
        });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
