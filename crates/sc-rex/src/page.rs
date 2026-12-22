//! A web page block and the window that shows it. Pure: the names and the
//! command line; springchick starts the program and Rex keeps the block.
//!
//! The window is `webxy`'s, started once for each block. Every window of
//! one profile is drawn by one process, so the program started for a block
//! may only pass the window on to one already running: the window is known
//! as the block's by the launch it answers, never by whose process it is.

use serde_json::{json, Value};

use crate::proto::web::{CREATOR, PAGE};
use crate::Error;

/// The program that shows a page, and what its Rex clients are called.
pub const PROGRAM: &str = "webxy";

/// Whether the app with desktop id `app` is the program that shows pages:
/// links it would open are then pages of the session in view.
pub fn is_browser(app: &str) -> bool {
    app == PROGRAM
}

/// What a new page's block is called.
const LABEL: &str = "web";

const LAUNCH: &str = "rex-page:";

/// What the launch of block `block`'s window is named, in place of an app's
/// id.
pub fn launch_id(block: &str) -> String {
    format!("{LAUNCH}{block}")
}

/// The block a launch named `launch` is the window of.
pub fn block_of(launch: &str) -> Option<&str> {
    launch
        .strip_prefix(LAUNCH)
        .filter(|block| !block.is_empty())
}

/// What `webxy` is told of its server: nothing for the one every Rex
/// program finds by itself at `default`, else the endpoint as it is dialled
/// here.
pub fn server<'a>(endpoint: &'a str, default: Option<&str>) -> Option<&'a str> {
    let at = |e: &'a str| e.strip_prefix("unix://").unwrap_or(e);
    (Some(at(endpoint)) != default).then_some(endpoint)
}

/// The command that shows `block` of `session`, on the server
/// [`server`] names.
pub fn command(program: &str, session: &str, block: &str, server: Option<&str>) -> Vec<String> {
    let mut argv = vec![program, "--block", block, "--session", session];
    if let Some(server) = server {
        argv.extend(["--server", server]);
    }
    argv.into_iter().map(str::to_owned).collect()
}

/// How long `webxy` may take to show a page's window while it runs: longer
/// than it waits itself for its profile's host, which may first be taking
/// the site storage from the proxy.
pub const PATIENCE: std::time::Duration = std::time::Duration::from_secs(90);

/// Whether a launch started `age` ago is given up on, when it is a page's
/// (`page`); `None` for any other, which has its own rule. The program
/// stays for as long as its window does, so one that ended shows none.
pub fn over(page: bool, age: std::time::Duration, running: bool) -> Option<bool> {
    page.then_some(!running || age >= PATIENCE)
}

/// A new page on `url`, as the `block` of a layout.
pub fn block(url: &str) -> Value {
    json!({"flavor": PAGE, "label": LABEL, "options": {"url": url}})
}

/// Why a server made no page, as it is said. A server with no creator for
/// the flavor answers `not_found`.
pub fn refused(e: &Error) -> String {
    match e {
        Error::Rpc(e) if e.code == "not_found" => {
            format!("the Rex server has no {CREATOR} creator: its web plugin is not declared")
        }
        Error::Rpc(e) if e.code == "session_not_found" => {
            "the Rex server no longer holds the session".to_owned()
        }
        Error::Rpc(e) => e.message.clone(),
        _ => "the Rex server is not answering".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_webxy_s_links_are_pages() {
        assert!(is_browser("webxy"));
        assert!(!is_browser("librewolf"));
        assert!(!is_browser("org.gnome.Epiphany"));
    }
    use crate::proto::RpcError;

    const SOCK: &str = "/run/user/1000/rex/server.sock";

    #[test]
    fn a_launch_names_its_block() {
        let launch = launch_id("block:01a2");
        assert_eq!(block_of(&launch), Some("block:01a2"));
        assert_eq!(block_of("rex-page:"), None);
        assert_eq!(block_of("org.gnome.Epiphany"), None);
        assert_eq!(block_of("web:block:01a2"), None);
    }

    #[test]
    fn a_page_s_launch_is_waited_for_while_its_program_runs() {
        let second = std::time::Duration::from_secs(1);
        // A cold start: the host, the storage, a forward.
        assert_eq!(over(true, 30 * second, true), Some(false));
        assert_eq!(over(true, PATIENCE, true), Some(true));
        // It ended, well or not: no window comes from it.
        assert_eq!(over(true, second, false), Some(true));
        assert_eq!(over(false, second, true), None);
    }

    #[test]
    fn the_server_is_named_unless_it_is_the_one_found_by_default() {
        assert_eq!(server(SOCK, Some(SOCK)), None);
        assert_eq!(server(&format!("unix://{SOCK}"), Some(SOCK)), None);
        assert_eq!(server("/tmp/rex.sock", Some(SOCK)), Some("/tmp/rex.sock"));
        assert_eq!(server(SOCK, None), Some(SOCK));
        let fox = "https://fox.example.ts.net:7297";
        assert_eq!(server(fox, Some(SOCK)), Some(fox));
    }

    #[test]
    fn the_command_names_the_block_its_session_and_a_server_that_is_not_the_default() {
        assert_eq!(
            command("webxy", "session:s", "block:b", None),
            ["webxy", "--block", "block:b", "--session", "session:s"]
        );
        let fox = "https://fox.example.ts.net:7297";
        assert_eq!(
            command("/opt/sc/webxy", "session:s", "block:b", Some(fox)),
            [
                "/opt/sc/webxy",
                "--block",
                "block:b",
                "--session",
                "session:s",
                "--server",
                fox
            ]
        );
    }

    #[test]
    fn a_new_page_is_a_block_of_the_page_flavor_on_its_address() {
        assert_eq!(
            block("https://example.org/"),
            json!({"flavor": "com.fjordxy.web.page", "label": "web",
                "options": {"url": "https://example.org/"}})
        );
    }

    #[test]
    fn a_server_without_the_creator_is_said_plainly() {
        let rpc = |code: &str| {
            Error::Rpc(RpcError {
                code: code.into(),
                message: "the server's own words".into(),
                status: 404,
            })
        };
        assert_eq!(
            refused(&rpc("not_found")),
            "the Rex server has no com.fjordxy.web creator: its web plugin is not declared"
        );
        assert_eq!(refused(&rpc("conflict")), "the server's own words");
        assert!(refused(&rpc("session_not_found")).contains("session"));
        let io = Error::Io(std::io::ErrorKind::TimedOut.into());
        assert_eq!(refused(&io), "the Rex server is not answering");
    }
}
