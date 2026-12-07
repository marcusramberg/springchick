//! The `springchick` command line: what it takes, the control socket's client
//! side, and the same commands as an MCP server. No Wayland; the compositor's
//! `main` runs [`parse`] and acts on the [`Invocation`].

#![forbid(unsafe_code)]

pub mod cli;
pub mod commands;
pub mod mcp;

pub use cli::Invocation;
/// The control socket's client side.
pub use sc_ipc as wire;

use std::process::ExitCode;

/// Exits by itself on `--help`, `--version`, a completion request (0) or a
/// command line it can't take (2).
pub fn parse(version: &'static str) -> Invocation {
    let words = cli::completing_ipc(std::env::args_os().skip(1).collect());
    let args = bpaf::Args::from(words.as_slice()).set_name("springchick");
    match cli::options(version).run_inner(args) {
        Ok(invocation) => invocation,
        Err(failure) => {
            failure.print_message(100);
            // bpaf's own code for a bad command line is 1, which is `err`'s.
            std::process::exit(match failure {
                bpaf::ParseFailure::Stderr(_) => 2,
                _ => 0,
            })
        }
    }
}

/// Sends `line` and prints the reply. Exit 0 on `ok`, 1 on `err` or a socket
/// failure.
pub fn send(line: &str) -> ExitCode {
    match wire::send(line) {
        Ok(reply) => {
            if !reply.is_empty() {
                println!("{}", wire::lines(&reply));
            }
            match wire::is_ok(&reply) {
                true => ExitCode::SUCCESS,
                false => ExitCode::from(1),
            }
        }
        Err(e) => {
            eprintln!("springchick: {e}");
            ExitCode::from(1)
        }
    }
}
