//! Opening what a program in the block asks for with `rex open`. The server
//! asks the client that owns the block, which is this one, and this one runs
//! on the desktop, where the block's shell doesn't.

use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

const ACTION: &str = "client.url.open";
const SCHEMES: [&str; 4] = ["http", "https", "mailto", "file"];

#[derive(Debug, PartialEq)]
pub struct Refusal {
    code: &'static str,
    message: String,
}

fn refuse<T>(code: &'static str, message: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal {
        code,
        message: message.into(),
    })
}

/// What a `client_perform_requested` asks to open, if it may: only a process
/// of `uid` on this machine, asking a server on this machine.
fn wanted(request: &Value, local: bool, uid: u32) -> Result<&str, Refusal> {
    if request["action"] != ACTION {
        return refuse("not_supported", "this client only opens links and files");
    }
    let from = &request["requester"]["principal"];
    if !local || from["kind"] != "peer" || from["uid"] != uid {
        return refuse("refused", "only programs on this machine can open things");
    }
    let url = request["args"]["url"].as_str().unwrap_or_default();
    let scheme = url.split_once(':').map_or("", |(scheme, _)| scheme);
    if !SCHEMES.iter().any(|s| scheme.eq_ignore_ascii_case(s)) || url.contains(char::is_control) {
        return refuse("refused", format!("only opens {}", SCHEMES.join(", ")));
    }
    Ok(url)
}

/// Answers a request: the payload for `client.reply`.
pub fn answer(request: &Value, local: bool) -> Value {
    let uid = rustix::process::getuid().as_raw();
    let done = wanted(request, local, uid).and_then(|url| {
        open(url).or_else(|e| refuse("internal", format!("cannot run xdg-open: {e}")))
    });
    let id = &request["call_id"];
    match done {
        Ok(()) => json!({"call_id": id, "result": null}),
        Err(Refusal { code, message }) => {
            json!({"call_id": id, "error": {"code": code, "message": message}})
        }
    }
}

/// In a scope of its own, so an app this starts isn't throttled with the
/// terminal, and out of the terminal's process group, so it isn't hung up
/// with it. With a token from springchick naming this terminal's window, so
/// what opens comes forward only while the user is in it, and beside it.
fn open(url: &str) -> std::io::Result<()> {
    let token = sc_ipc::query("token").filter(|t| !t.is_empty());
    let scope = ["--user", "--scope", "--quiet", "--collect"];
    let mut scoped = Command::new("systemd-run");
    scoped.args(scope).args(["--slice=app.slice", "--"]);
    scoped.args(["xdg-open", url]);
    let mut plain = Command::new("xdg-open");
    plain.arg(url);

    let token = token.as_deref();
    let mut child = spawn(&mut scoped, token).or_else(|_| spawn(&mut plain, token))?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

fn spawn(command: &mut Command, token: Option<&str>) -> std::io::Result<std::process::Child> {
    // It would ask this client again.
    if std::env::var("BROWSER").is_ok_and(|b| b.ends_with("rex-open")) {
        command.env_remove("BROWSER");
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        // The terminal's own launch used these.
        .env_remove("XDG_ACTIVATION_TOKEN")
        .env_remove("DESKTOP_STARTUP_ID");
    if let Some(token) = token {
        command.env("XDG_ACTIVATION_TOKEN", token);
    }
    command.spawn()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(url: &str) -> Value {
        json!({
            "action": ACTION,
            "args": {"url": url},
            "call_id": "1",
            "requester": {"principal": {"kind": "peer", "uid": 1000}},
        })
    }

    #[test]
    fn opens_links_and_files() {
        for url in [
            "https://example.com/login",
            "HTTP://localhost:9999/x",
            "mailto:a@example.com",
            "file:///tmp/a.pdf",
        ] {
            assert_eq!(wanted(&request(url), true, 1000), Ok(url));
        }
    }

    #[test]
    fn refuses_other_schemes() {
        for url in ["", "--help", "javascript:x", "ssh://host", "https://a\nb"] {
            let refused = wanted(&request(url), true, 1000).unwrap_err();
            assert_eq!(refused.code, "refused", "{url}");
        }
    }

    #[test]
    fn refuses_other_machines_and_users() {
        let url = "https://example.com";
        assert!(wanted(&request(url), false, 1000).is_err());
        assert!(wanted(&request(url), true, 1001).is_err());
        let mut tailnet = request(url);
        tailnet["requester"]["principal"] = json!({"kind": "tailscale"});
        assert!(wanted(&tailnet, true, 1000).is_err());
    }

    #[test]
    fn an_unknown_action_is_answered() {
        let reply = answer(&json!({"call_id": "7", "action": "pane.split"}), true);
        assert_eq!(reply["call_id"], "7");
        assert_eq!(reply["error"]["code"], "not_supported");
    }
}
