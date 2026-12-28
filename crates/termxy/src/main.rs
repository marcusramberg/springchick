mod app;
mod capture;
mod clipboard;
mod config;
mod drag;
mod draw;
mod dump;
mod event;
mod fonts;
mod frame;
mod gl;
mod hints;
mod input;
mod keyboard;
mod keys;
mod links;
mod notices;
mod rex;
mod server;
mod shell;
mod snapshot;
mod sprites;
mod term;

use std::error::Error;
use std::process::ExitCode;

use libghostty_vt::sys;
use sc_rex::view::Kind;
use serde_json::json;

const USAGE: &str = "usage: termxy
       termxy show [--server ENDPOINT] BLOCK...
       termxy dump [--server ENDPOINT] [--images] BLOCK";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("termxy: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    sys::PNG_DECODER.install_with(|| Box::leak(Box::new(sys::RustPngDecoder::new())))?;
    let mut server = None;
    let mut images = false;
    let mut words = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--server" => server = Some(args.next().ok_or(USAGE)?),
            "--images" => images = true,
            _ => words.push(arg),
        }
    }
    let server = match server {
        Some(server) => server,
        None => sc_rex::local_socket()
            .ok_or("no XDG_RUNTIME_DIR to find the server in")?
            .to_string_lossy()
            .into_owned(),
    };
    match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["dump", block] => dump::run(&server, block, images),
        ["show", ref blocks @ ..] if !blocks.is_empty() => app::run(find(&server, blocks)?),
        [] => app::run(Vec::new()),
        _ => Err(USAGE.into()),
    }
}

fn find(server: &str, blocks: &[&str]) -> Result<Vec<shell::Wanted>, Box<dyn Error>> {
    let mut control = rex::control(server, None)?;
    let found = blocks
        .iter()
        .map(|block| {
            let session = rex::find(&mut control, block)?;
            let session = session.ok_or_else(|| format!("no session holds {block}"))?;
            let asked = json!({"session_id": session, "block_id": block});
            let (about, _) = control.call("session.describe_block", asked)?;
            let kind = Kind::of(&about["block"]).unwrap_or_default();
            Ok(shell::Wanted {
                block: (*block).to_owned(),
                session,
                route: server::Route {
                    endpoint: server.to_owned(),
                    creator: kind.creator().to_owned(),
                },
                visible: true,
            })
        })
        .collect();
    control.close();
    found
}
