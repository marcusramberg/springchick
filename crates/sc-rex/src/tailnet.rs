//! Finding Rex servers on a tailnet. Pure: it reads what
//! `tailscale status --json` printed.
//!
//! A server started with `--tailscale` is a tailnet device of its own, named
//! `rex` unless `--tailscale-hostname` says otherwise. Nothing else marks it,
//! so the name is the convention: `rex`, `rex-NAME` or `NAME-rex`. Tailscale
//! numbers a second `rex` as `rex-1`, which names no machine.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    /// What to call the machine: `NAME`, or the device's own name when it
    /// holds none (`rex`, `rex-1`).
    pub label: String,
    /// For [`crate::connect`].
    pub endpoint: String,
}

/// The online devices named like a Rex server. Each still has to answer as
/// one.
pub fn servers(status: &Value) -> Vec<Peer> {
    let peers = status["Peer"].as_object().into_iter().flatten();
    peers
        .filter(|(_, peer)| peer["Online"] == true)
        .filter_map(|(_, peer)| {
            let dns = peer["DNSName"].as_str()?.trim_end_matches('.');
            let device = dns.split('.').next()?.to_lowercase();
            let name = match device.as_str() {
                "rex" => "rex",
                other => other
                    .strip_prefix("rex-")
                    .or_else(|| other.strip_suffix("-rex"))?,
            };
            let numbered = name.bytes().all(|b| b.is_ascii_digit());
            Some(Peer {
                label: if numbered { &device } else { name }.to_owned(),
                endpoint: format!("https://{dns}"),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn online_devices_named_for_rex_are_servers() {
        let peer =
            |dns: &str, online: bool| json!({"DNSName": dns, "Online": online, "HostName": "x"});
        let status = json!({"Peer": {
            "a": peer("rex.pig-crested.ts.net.", true),
            "b": peer("mtop-rex.pig-crested.ts.net.", true),
            "c": peer("Rex-fox.pig-crested.ts.net.", true),
            "d": peer("rex-away.pig-crested.ts.net.", false),
            "e": peer("mtop.pig-crested.ts.net.", true),
            "f": peer("trex.pig-crested.ts.net.", true),
            "g": peer("rex-1.pig-crested.ts.net.", true),
        }});
        let mut found: Vec<(String, String)> = servers(&status)
            .into_iter()
            .map(|p| (p.label, p.endpoint))
            .collect();
        found.sort();
        assert_eq!(
            found,
            [
                (
                    "fox".to_owned(),
                    "https://Rex-fox.pig-crested.ts.net".to_owned()
                ),
                (
                    "mtop".to_owned(),
                    "https://mtop-rex.pig-crested.ts.net".to_owned()
                ),
                (
                    "rex".to_owned(),
                    "https://rex.pig-crested.ts.net".to_owned()
                ),
                (
                    "rex-1".to_owned(),
                    "https://rex-1.pig-crested.ts.net".to_owned()
                ),
            ]
        );
        assert_eq!(servers(&json!({})), []);
    }
}
