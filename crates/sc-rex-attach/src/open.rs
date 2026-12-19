//! Opening what a program in the block asks for with `rex open`: only for a
//! process of this user on this machine, asking a server on this machine.

use sc_rex::open::{self, Refusal, Verdict};
use serde_json::Value;

fn wanted(request: &Value, local: bool, uid: u32) -> Result<String, Refusal> {
    match open::judge(request, (!local).then_some("another machine"), uid)? {
        Verdict::Open(url) => Ok(url),
        Verdict::Ask { .. } => Err(Refusal::new(
            "refused",
            "only programs on this machine can open things",
        )),
    }
}

/// Answers a request: the payload for `client.reply`. With a token from
/// springchick naming this terminal's window, so what opens comes forward
/// only while the user is in it, and beside it.
pub fn answer(request: &Value, local: bool) -> Value {
    let uid = rustix::process::getuid().as_raw();
    let done = wanted(request, local, uid).and_then(|url| {
        let token = sc_ipc::query("token").filter(|t| !t.is_empty());
        open::open(&url, token.as_deref())
    });
    open::reply(request, done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(url: &str) -> Value {
        json!({
            "action": open::ACTION,
            "args": {"url": url},
            "call_id": "1",
            "requester": {"principal": {"kind": "peer", "uid": 1000}},
        })
    }

    #[test]
    fn opens_links_and_files() {
        let url = "https://example.com/login";
        assert_eq!(wanted(&request(url), true, 1000), Ok(url.to_owned()));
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
