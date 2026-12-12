//! `controls`: each tool's drawer in the terminal, its verbs once each, and
//! its model as JSON.

#![forbid(unsafe_code)]

mod tui;
mod wifi;

use std::process::ExitCode;

/// Done, failed, used wrongly, not allowed.
const FAILED: u8 = 1;
const USAGE: u8 = 2;
const NOT_ALLOWED: u8 = 3;

const HELP: &str = "\
usage: controls wifi
       controls wifi list [--json]
       controls wifi --json --watch
       controls wifi connect <ssid> [--password-stdin]
       controls wifi disconnect
       controls wifi forget <ssid>
       controls wifi scan
       controls wifi on | off";

/// Why a command didn't do what it was asked, as stderr gets it.
pub(crate) struct Fail {
    text: String,
    code: u8,
}

impl Fail {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let code = match text == controls_wifi::NOT_ALLOWED {
            true => NOT_ALLOWED,
            false => FAILED,
        };
        Fail { text, code }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args.split_first() {
        Some((&"wifi", rest)) => match wifi::parse(rest) {
            Some(command) => wifi::run(command),
            None => Err(Fail {
                text: HELP.into(),
                code: USAGE,
            }),
        },
        Some((&("-h" | "--help"), _)) => {
            println!("{HELP}");
            Ok(())
        }
        _ => Err(Fail {
            text: HELP.into(),
            code: USAGE,
        }),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(fail) => {
            eprintln!("{}", fail.text);
            ExitCode::from(fail.code)
        }
    }
}
