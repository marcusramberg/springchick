#![forbid(unsafe_code)]

mod cli;
mod tui;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args = match cli::args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(said) => {
            eprintln!("pwdxy: {said}\n\n{}", cli::HELP);
            return ExitCode::from(2);
        }
    };
    let done = match args {
        cli::Args::Help => {
            println!("{}", cli::HELP);
            Ok(())
        }
        cli::Args::Tui => tui::run(),
        cli::Args::Command(command) => cli::run(command),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(said) => {
            cli::complain(&said);
            ExitCode::FAILURE
        }
    }
}
