//! Finding Rex servers on a tailnet. Pure: it reads what
//! `tailscale status --json` printed.
//!
//! Nothing marks a device as running Rex, so every computer that is online
//! could be one. A server started with `--tailscale` is a tailnet device of
//! its own, named `rex` unless `--tailscale-hostname` says otherwise, on port
//! 443: the name is the convention, `rex`, `rex-NAME` or `NAME-rex`.
//! Tailscale numbers a second `rex` as `rex-1`, which names no machine. Any
//! other machine is asked on [`PORT`], where a server it runs itself is
//! published (`tailscale serve`, a login server).

use serde_json::Value;

/// Where a server on a machine of its own answers on the tailnet.
pub const PORT: u16 = 7297;

/// What `OS` says of a device no Rex server runs on.
const NO_SERVER: [&str; 3] = ["ios", "android", "tvos"];

/// The exit nodes a Mullvad subscription adds to a tailnet, hundreds of them.
const MULLVAD: &str = ".mullvad.ts.net";

#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    /// What to call the machine: `NAME`, or the device's own name when it
    /// holds none (`rex`, `rex-1`, `fox`).
    pub label: String,
    /// For [`crate::connect`].
    pub endpoint: String,
}

/// The online devices that could be a Rex server, and where one would
/// answer. Each still has to answer as one.
pub fn servers(status: &Value) -> Vec<Peer> {
    let peers = status["Peer"].as_object().into_iter().flatten();
    peers
        .filter(|(_, peer)| peer["Online"] == true)
        .filter(|(_, peer)| {
            let os = peer["OS"].as_str().unwrap_or_default().to_lowercase();
            !NO_SERVER.contains(&os.as_str())
        })
        .filter_map(|(_, peer)| {
            let dns = peer["DNSName"].as_str()?.trim_end_matches('.');
            if dns.ends_with(MULLVAD) {
                return None;
            }
            let device = dns.split('.').next().filter(|d| !d.is_empty())?;
            let device = device.to_lowercase();
            let name = match device.as_str() {
                "rex" => Some("rex"),
                other => other
                    .strip_prefix("rex-")
                    .or_else(|| other.strip_suffix("-rex")),
            };
            Some(match name {
                Some(name) => {
                    let numbered = name.bytes().all(|b| b.is_ascii_digit());
                    Peer {
                        label: if numbered { &device } else { name }.to_owned(),
                        endpoint: crate::https(dns, 443),
                    }
                }
                None => Peer {
                    endpoint: crate::https(dns, PORT),
                    label: device,
                },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn peer(dns: &str, online: bool) -> Value {
        json!({"DNSName": dns, "Online": online, "HostName": "x", "OS": "linux"})
    }

    fn found(status: &Value) -> Vec<(String, String)> {
        let mut found: Vec<(String, String)> = servers(status)
            .into_iter()
            .map(|p| (p.label, p.endpoint))
            .collect();
        found.sort();
        found
    }

    fn pair(label: &str, endpoint: &str) -> (String, String) {
        (label.to_owned(), endpoint.to_owned())
    }

    #[test]
    fn devices_named_for_rex_are_asked_on_443() {
        let status = json!({"Peer": {
            "a": peer("rex.pig-crested.ts.net.", true),
            "b": peer("mtop-rex.pig-crested.ts.net.", true),
            "c": peer("Rex-fox.pig-crested.ts.net.", true),
            "g": peer("rex-1.pig-crested.ts.net.", true),
        }});
        assert_eq!(
            found(&status),
            [
                pair("fox", "https://rex-fox.pig-crested.ts.net"),
                pair("mtop", "https://mtop-rex.pig-crested.ts.net"),
                pair("rex", "https://rex.pig-crested.ts.net"),
                pair("rex-1", "https://rex-1.pig-crested.ts.net"),
            ]
        );
    }

    #[test]
    fn any_other_online_computer_is_asked_on_7297() {
        let status = json!({"Peer": {
            "a": peer("fox.little-lenok.ts.net.", true),
            "b": peer("trex.little-lenok.ts.net.", true),
            "c": peer("mrack01.pig-crested.ts.net.", true),
            "d": peer("away.little-lenok.ts.net.", false),
            "e": json!({"DNSName": "black.little-lenok.ts.net.", "OS": "linux"}),
            "f": json!({"DNSName": "aMini.little-lenok.ts.net.", "Online": true, "OS": "macOS"}),
            "g": json!({"DNSName": "ruter.little-lenok.ts.net.", "Online": true, "OS": "freebsd"}),
            "h": json!({"DNSName": "box.little-lenok.ts.net.", "Online": true}),
            "i": json!({"DNSName": "", "Online": true, "OS": "linux"}),
        }});
        assert_eq!(
            found(&status),
            [
                pair("amini", "https://amini.little-lenok.ts.net:7297"),
                pair("box", "https://box.little-lenok.ts.net:7297"),
                pair("fox", "https://fox.little-lenok.ts.net:7297"),
                pair("mrack01", "https://mrack01.pig-crested.ts.net:7297"),
                pair("ruter", "https://ruter.little-lenok.ts.net:7297"),
                pair("trex", "https://trex.little-lenok.ts.net:7297"),
            ]
        );
    }

    #[test]
    fn phones_tablets_tvs_and_mullvad_exits_are_not_asked() {
        let device = |os: &str| json!({"DNSName": "d.x.ts.net.", "Online": true, "OS": os});
        let status = json!({"Peer": {
            "a": device("iOS"),
            "b": device("android"),
            "c": device("tvOS"),
            "d": json!({"DNSName": "se-got-wg-001.mullvad.ts.net.", "Online": true, "OS": "linux"}),
        }});
        assert_eq!(found(&status), []);
        assert_eq!(servers(&json!({})), []);
    }
}
