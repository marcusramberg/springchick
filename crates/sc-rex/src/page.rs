use serde_json::{json, Value};

use crate::proto::web::PAGE;

pub const PROGRAM: &str = "webxy";

/// Has it open a window that is no page of a session.
pub const WINDOW: &str = "--window";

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

pub fn command(program: &str, block: &str, server: Option<&str>) -> Vec<String> {
    let mut argv = vec![program, "--block", block];
    if let Some(server) = server {
        argv.extend(["--server", server]);
    }
    argv.into_iter().map(str::to_owned).collect()
}

pub fn block(url: &str) -> Value {
    json!({"flavor": PAGE, "label": LABEL, "options": {"url": url}})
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
    fn the_server_is_named_unless_it_is_the_one_found_by_default() {
        assert_eq!(server(SOCK, Some(SOCK)), None);
        assert_eq!(server(&format!("unix://{SOCK}"), Some(SOCK)), None);
        assert_eq!(server("/tmp/rex.sock", Some(SOCK)), Some("/tmp/rex.sock"));
        assert_eq!(server(SOCK, None), Some(SOCK));
        let fox = "https://fox.example.ts.net:7297";
        assert_eq!(server(fox, Some(SOCK)), Some(fox));
    }

    #[test]
    fn the_command_names_the_block_and_a_server_that_is_not_the_default() {
        assert_eq!(
            command("webxy", "block:b", None),
            ["webxy", "--block", "block:b"]
        );
        let fox = "https://fox.example.ts.net:7297";
        assert_eq!(
            command("/opt/sc/webxy", "block:b", Some(fox)),
            ["/opt/sc/webxy", "--block", "block:b", "--server", fox]
        );
    }

    #[test]
    fn a_new_page_is_a_block_of_the_page_flavor_on_its_address() {
        assert_eq!(
            block("https://example.org/"),
            json!({"flavor": "org.fjordxy.web.page", "label": "web",
                "options": {"url": "https://example.org/"}})
        );
    }
}
