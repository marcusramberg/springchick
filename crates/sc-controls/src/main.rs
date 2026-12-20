//! `sc-controls`: a client for any tool that is installed. Its drawer in the
//! terminal, its verbs once each, and its model as JSON, all over the
//! tool's socket and all from what the tool itself says: this command
//! knows no tool by name.

#![forbid(unsafe_code)]

mod cli;
mod tui;

use std::process::ExitCode;

/// Exit codes, after 0 for done.
const FAILED: u8 = 1;
const USAGE: u8 = 2;
const NOT_ALLOWED: u8 = 3;

pub(crate) const HELP: &str = "\
usage: sc-controls                      the tools installed
       sc-controls TOOL                 its drawer, in the terminal
       sc-controls TOOL list [--json]   its rows, once
       sc-controls TOOL --json --watch  its model, a line each time it changes
       sc-controls TOOL describe        its id, protocol version and methods
       sc-controls TOOL on | off        its switch
       sc-controls TOOL VERB [ROW] [--password-stdin] [--no-wait]
                                        one of its verbs, as its key would
       sc-controls TOOL set ROW LEVEL   a slider, to 58% or 0.58
       sc-controls TOOL search TEXT [--json]
                                        the rows it would add to the omnibar
       sc-controls TOOL pick ID         one of those rows, chosen

TOOL is a tool's short name, its id or its name: wifi, org.springchick.wifi.
VERB is a verb's id from its model, and ROW a row's id, or its name when
that is enough to tell: sc-controls wifi connect fjordnett. A verb the drawer
does itself, such as copying an address, prints what it would have copied
or opened. For a tool whose manifest has [search], `search` and `pick` are the
two commands above; for any other they are verbs like the rest.";

/// Why a command didn't do what it was asked, as stderr gets it.
pub(crate) struct Fail {
    text: String,
    code: u8,
}

impl Fail {
    /// A tool's refusal for want of permission is its own exit code, by
    /// the words every tool says it in.
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let code = match text.starts_with("not allowed") {
            true => NOT_ALLOWED,
            false => FAILED,
        };
        Fail { text, code }
    }

    pub fn usage(text: impl Into<String>) -> Self {
        Fail {
            text: text.into(),
            code: USAGE,
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args.split_first() {
        None => cli::tools(),
        Some((&("-h" | "--help"), _)) => {
            println!("{HELP}");
            Ok(())
        }
        Some((tool, rest)) => match cli::parse(rest) {
            Some(command) => cli::run(tool, command),
            None => Err(Fail::usage(HELP)),
        },
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(fail) => {
            eprintln!("{}", fail.text);
            ExitCode::from(fail.code)
        }
    }
}
