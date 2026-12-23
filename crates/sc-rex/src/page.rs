use serde_json::{json, Value};

use crate::proto::web::{CREATOR, PAGE};
use crate::Error;

pub const PROGRAM: &str = "webxy";

pub fn is_browser(app: &str) -> bool {
    app == PROGRAM
}

const LABEL: &str = "web";

const LAUNCH: &str = "rex-page:";

pub fn launch_id(block: &str) -> String {
    format!("{LAUNCH}{block}")
}

pub fn block_of(launch: &str) -> Option<&str> {
    launch
        .strip_prefix(LAUNCH)
        .filter(|block| !block.is_empty())
}

pub fn server<'a>(endpoint: &'a str, default: Option<&str>) -> Option<&'a str> {
    let at = |e: &'a str| e.strip_prefix("unix://").unwrap_or(e);
    (Some(at(endpoint)) != default).then_some(endpoint)
}

pub fn command(program: &str, session: &str, block: &str, server: Option<&str>) -> Vec<String> {
    let mut argv = vec![program, "--block", block, "--session", session];
    if let Some(server) = server {
        argv.extend(["--server", server]);
    }
    argv.into_iter().map(str::to_owned).collect()
}

/// Longer than `webxy` waits itself for its profile's host.
pub const PATIENCE: std::time::Duration = std::time::Duration::from_secs(90);

pub fn over(page: bool, age: std::time::Duration, running: bool) -> Option<bool> {
    page.then_some(!running || age >= PATIENCE)
}

pub fn block(url: &str) -> Value {
    json!({"flavor": PAGE, "label": LABEL, "options": {"url": url}})
}

/// A server with no creator for the flavor answers `not_found`.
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
        assert_eq!(over(true, 30 * second, true), Some(false));
        assert_eq!(over(true, PATIENCE, true), Some(true));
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
