//! `client.url.open`: what a program in a block asks for with `rex open`.
//! The server asks the client that owns the block, which runs on the
//! desktop, where the block's shell doesn't.

use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

pub const ACTION: &str = "client.url.open";
const SCHEMES: [&str; 4] = ["http", "https", "mailto", "file"];

#[derive(Clone, Debug, PartialEq)]
pub struct Refusal {
    code: &'static str,
    message: String,
}

impl Refusal {
    pub fn new(code: &'static str, message: impl Into<String>) -> Refusal {
        Refusal {
            code,
            message: message.into(),
        }
    }

    pub fn code(&self) -> &'static str {
        self.code
    }
}

fn refuse<T>(code: &'static str, message: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal::new(code, message))
}

#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Open(String),
    /// From another machine, or another user, named here: the person decides.
    Ask {
        url: String,
        from: String,
    },
}

/// What to do with a `client_perform_requested`. `server` is the remote
/// server's name, if it isn't on this machine; only a process of `uid` on
/// this machine is trusted.
pub fn judge(request: &Value, server: Option<&str>, uid: u32) -> Result<Verdict, Refusal> {
    if request["action"] != ACTION {
        return refuse("not_supported", "this client only opens links and files");
    }
    let url = request["args"]["url"].as_str().unwrap_or_default();
    let scheme = url.split_once(':').map_or("", |(scheme, _)| scheme);
    let scheme = scheme.to_ascii_lowercase();
    if !SCHEMES.contains(&scheme.as_str()) || url.contains(char::is_control) {
        return refuse("refused", format!("only opens {}", SCHEMES.join(", ")));
    }
    let from = &request["requester"]["principal"];
    let Some(server) = server else {
        if from["kind"] == "peer" && from["uid"] == uid {
            return Ok(Verdict::Open(url.to_owned()));
        }
        let name = ["node", "display", "remote_addr"]
            .iter()
            .find_map(|key| from[key].as_str().filter(|s| !s.is_empty()))
            .unwrap_or("Someone else");
        return ask(request, url, &scheme, name);
    };
    ask(request, url, &scheme, server)
}

fn ask(request: &Value, url: &str, scheme: &str, from: &str) -> Result<Verdict, Refusal> {
    if scheme == "file" {
        return refuse(
            "not_supported",
            "can't open a file from another machine yet",
        );
    }
    if !request["args"]["forward"].is_null() {
        return refuse("not_supported", "can't forward a port for a sign-in yet");
    }
    Ok(Verdict::Ask {
        url: url.to_owned(),
        from: from.chars().filter(|c| !c.is_control()).take(80).collect(),
    })
}

/// The payload for `client.reply`.
pub fn reply(request: &Value, result: Result<(), Refusal>) -> Value {
    let id = &request["call_id"];
    match result {
        Ok(()) => json!({"call_id": id, "result": null}),
        Err(Refusal { code, message }) => {
            json!({"call_id": id, "error": {"code": code, "message": message}})
        }
    }
}

pub fn open(url: &str, block: Option<&str>, token: Option<&str>) -> Result<(), Refusal> {
    launch(&["xdg-open".to_owned(), url.to_owned()], block, token)
}

/// In a scope of its own, so that an app this starts outlives the terminal
/// and isn't throttled with it, and out of its process group, so it isn't
/// hung up with it. With `token` as `XDG_ACTIVATION_TOKEN`, what it opens
/// can come to the window the token was made for; an app that knows no tokens
/// is placed by `block`.
pub fn launch(command: &[String], block: Option<&str>, token: Option<&str>) -> Result<(), Refusal> {
    let Some((program, args)) = command.split_first() else {
        return refuse("internal", "no command to run");
    };
    let mut scoped = Command::new("systemd-run");
    scoped
        .args(["--user", "--scope", "--quiet", "--collect"])
        .args(["--slice=app.slice", "--"])
        .args(command);
    let mut plain = Command::new(program);
    plain.args(args);
    let spawn = |command| prepare(command, block, token).spawn();
    match spawn(&mut scoped).or_else(|_| spawn(&mut plain)) {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
            Ok(())
        }
        Err(e) => refuse("internal", format!("cannot run {program}: {e}")),
    }
}

fn prepare<'a>(
    command: &'a mut Command,
    block: Option<&str>,
    token: Option<&str>,
) -> &'a mut Command {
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
    let known = [("REX_BLOCK", block), ("XDG_ACTIVATION_TOKEN", token)];
    command.envs(known.into_iter().filter_map(|(name, it)| Some((name, it?))))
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
    fn our_own_programs_open_links_and_files() {
        for url in [
            "https://a.example/login",
            "HTTP://localhost:99/x",
            "mailto:a@example.com",
            "file:///tmp/a.pdf",
        ] {
            let verdict = judge(&request(url), None, 1000);
            assert_eq!(verdict, Ok(Verdict::Open(url.to_owned())));
        }
    }

    #[test]
    fn other_schemes_are_refused() {
        for url in ["", "--help", "javascript:x", "ssh://host", "https://a\nb"] {
            assert_eq!(
                judge(&request(url), None, 1000).unwrap_err().code,
                "refused"
            );
        }
    }

    #[test]
    fn another_machine_or_user_is_named_and_asked_about() {
        let url = "https://a.example";
        let ask = |from: &str| {
            Ok(Verdict::Ask {
                url: url.to_owned(),
                from: from.to_owned(),
            })
        };
        assert_eq!(judge(&request(url), Some("fox"), 1000), ask("fox"));
        assert_eq!(judge(&request(url), None, 1001), ask("Someone else"));
        let mut tailnet = request(url);
        tailnet["requester"]["principal"] = json!({"kind": "tailscale", "node": "owl"});
        assert_eq!(judge(&tailnet, None, 1000), ask("owl"));
        assert!(judge(&request("file:///etc/passwd"), Some("fox"), 1000).is_err());
    }

    #[test]
    fn an_app_that_knows_no_tokens_is_told_its_block_as_well() {
        let mut command = Command::new("true");
        let command = prepare(&mut command, Some("block:a"), Some("tok"));
        let set: Vec<_> = command.get_envs().collect();
        assert!(set.contains(&("REX_BLOCK".as_ref(), Some("block:a".as_ref()))));
        assert!(set.contains(&("XDG_ACTIVATION_TOKEN".as_ref(), Some("tok".as_ref()))));
    }

    #[test]
    fn a_reply_carries_the_call() {
        let refused = reply(&request("x"), refuse("refused", "no"));
        assert_eq!(refused["call_id"], "1");
        assert_eq!(refused["error"]["code"], "refused");
        assert!(reply(&request("x"), Ok(()))["result"].is_null());
    }
}
