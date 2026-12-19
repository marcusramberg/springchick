//! A server's host list: the other servers its devices connect to by label,
//! as `hosts.list` gives them, `hosts.put` takes them and `hosts.remove`
//! lets them go. Every connection is sent `hosts_changed` when it changes.

use serde_json::{json, Value};

use crate::probe::{self, Server};
use crate::transport::Transport;
use crate::{Control, Error};

/// The event's `type`; its payload holds the list's new `hash`.
pub const CHANGED: &str = "hosts_changed";

/// What `added_from` says of a host put from here.
const ADDED_FROM: &str = "springchick";

/// A host in the list.
#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    /// `host:<uuid>`, which `hosts.remove` takes; empty when the server
    /// gave none.
    pub id: String,
    pub label: String,
    /// As the list spells them, in the order to try: `NAME`, `NAME:PORT`,
    /// `https://NAME:PORT`, or what only another kind of client can dial.
    pub endpoints: Vec<String>,
    /// Where the server's configuration declares it, such as `init.lua:4`;
    /// `None` for one a client put.
    pub source: Option<String>,
}

impl Listed {
    /// Where to ask it, on every search. The endpoints springchick can't
    /// dial are left out.
    pub fn server(&self) -> Server {
        let mut endpoints: Vec<String> = Vec::new();
        let dialled = self.endpoints.iter().filter_map(|e| probe::configured(e));
        for endpoint in dialled.flat_map(|s| s.endpoints) {
            if !endpoints.contains(&endpoint) {
                endpoints.push(endpoint);
            }
        }
        Server {
            label: self.label.clone(),
            endpoints,
            always: true,
        }
    }
}

/// The machine names `endpoints` are at, lowercase.
pub fn names(endpoints: &[String]) -> Vec<String> {
    let names = endpoints.iter().filter_map(|e| crate::remote(e));
    names.map(|(name, _)| name).collect()
}

/// A `hosts.list` answer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct List {
    pub hosts: Vec<Listed>,
    /// The same for the same list, here and in [`CHANGED`].
    pub hash: String,
}

fn strings(value: &Value) -> Vec<String> {
    let all = value.as_array().into_iter().flatten();
    all.filter_map(|s| s.as_str().map(str::to_owned)).collect()
}

fn host(value: &Value) -> Option<Listed> {
    Some(Listed {
        id: value["id"].as_str().unwrap_or_default().to_owned(),
        label: value["label"].as_str()?.to_owned(),
        endpoints: strings(&value["endpoints"]),
        source: value["source"].as_str().map(str::to_owned),
    })
}

pub fn listed(answer: &Value) -> List {
    let hosts = answer["hosts"].as_array().into_iter().flatten();
    List {
        hosts: hosts.filter_map(host).collect(),
        hash: answer["hash"].as_str().unwrap_or_default().to_owned(),
    }
}

/// The hash a [`CHANGED`] event carries; `None` for any other event.
pub fn changed(event: &Value) -> Option<&str> {
    (event["type"] == CHANGED).then(|| event["payload"]["hash"].as_str().unwrap_or_default())
}

/// What to do with a server named as `[rex] hosts` spelled one.
#[derive(Debug, Clone, PartialEq)]
pub enum Move {
    /// The list holds a host at its machine already.
    There,
    /// The host to `hosts.put`.
    Put(Value),
    /// It is no server's address.
    NoServer,
}

/// What putting `entry` in `list` takes. Its label is the machine's first
/// name, or its whole name when another host has that label.
pub fn moving(entry: &str, list: &[Listed]) -> Move {
    let entry = entry.trim();
    let Some(server) = probe::configured(entry) else {
        return Move::NoServer;
    };
    let at = names(&server.endpoints);
    let there = |h: &Listed| names(&h.server().endpoints).iter().any(|n| at.contains(n));
    if list.iter().any(there) {
        return Move::There;
    }
    let taken = list
        .iter()
        .any(|h| h.label.to_lowercase() == server.label.to_lowercase());
    let label = match at.first() {
        Some(name) if taken => name.clone(),
        _ => server.label,
    };
    // The list takes no `wss://`.
    let endpoint = match (entry.contains("://"), crate::remote(entry)) {
        (true, Some((name, port))) => crate::https(&name, port),
        _ => entry.to_owned(),
    };
    Move::Put(json!({
        "label": label,
        "endpoints": [endpoint],
        "added_from": ADDED_FROM,
    }))
}

/// Whether the server is one from before it kept hosts.
pub fn unknown(e: &Error) -> bool {
    matches!(e, Error::Rpc(e) if e.code == "method_not_found")
}

pub fn list<S: Transport>(control: &mut Control<S>) -> Result<List, Error> {
    let (answer, _) = control.call("hosts.list", json!({}))?;
    Ok(listed(&answer))
}

/// Stores `host`, as [`moving`] made it, and gives it back as stored.
pub fn put<S: Transport>(control: &mut Control<S>, host: Value) -> Result<Listed, Error> {
    let (answer, _) = control.call("hosts.put", json!({"host": host}))?;
    self::host(&answer["host"]).ok_or_else(|| Error::Protocol("hosts.put returned no host".into()))
}

/// Whether the host was in the list until now.
pub fn remove<S: Transport>(control: &mut Control<S>, id: &str) -> Result<bool, Error> {
    let (answer, _) = control.call("hosts.remove", json!({"id": id}))?;
    Ok(answer["removed"] == true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake;
    use crate::proto::RpcError;

    fn black() -> Value {
        json!({
            "hosts": [
                {
                    "added_from": "Little Arms on black",
                    "endpoints": ["https://heimvon-rex.little-lenok.ts.net"],
                    "host_id": "3521bd54-0169-4c45-83b0-bc6658333399",
                    "label": "heimvon-rex",
                    "id": "host:01a252b7-a73a-749c-9efa-73d42cb0d9d4",
                    "updated_at": "2026-12-07T22:54:57.338404075Z"
                },
                {
                    "id": "host:6f1c1d4e-2b7a-5c39-8e0f-3a9b7c5d1e2f",
                    "label": "attic",
                    "endpoints": ["attic.example-tailnet.ts.net", "192.168.1.20:7297", "unix:///tmp/rex.sock"],
                    "source": "init.lua:4"
                },
                {"endpoints": ["nameless.x.ts.net"]}
            ],
            "hash": "44bd",
            "diagnostics": [{"severity": "warning", "message": "x"}]
        })
    }

    #[test]
    fn a_list_is_read_as_the_server_sends_it() {
        let list = listed(&black());
        assert_eq!(list.hash, "44bd");
        assert_eq!(list.hosts.len(), 2);
        let rex = &list.hosts[0];
        assert_eq!(rex.id, "host:01a252b7-a73a-749c-9efa-73d42cb0d9d4");
        assert_eq!(rex.label, "heimvon-rex");
        assert_eq!(rex.source, None);
        assert_eq!(list.hosts[1].source.as_deref(), Some("init.lua:4"));
        assert_eq!(listed(&json!({"hosts": null, "hash": "e"})).hosts, []);
    }

    #[test]
    fn a_host_is_asked_where_its_endpoints_can_be_dialled() {
        let list = listed(&black());
        let rex = list.hosts[0].server();
        assert_eq!(rex.label, "heimvon-rex");
        assert_eq!(rex.endpoints, ["https://heimvon-rex.little-lenok.ts.net"]);
        assert!(rex.always);
        assert_eq!(
            list.hosts[1].server().endpoints,
            [
                "https://attic.example-tailnet.ts.net",
                "https://attic.example-tailnet.ts.net:7297",
                "https://192.168.1.20:7297",
            ]
        );
    }

    #[test]
    fn only_a_hosts_changed_event_carries_a_hash() {
        let event = json!({"type": "hosts_changed", "payload": {"hash": "9231"}});
        assert_eq!(changed(&event), Some("9231"));
        let other = json!({"type": "keymap_changed", "payload": {"hash": "9231"}});
        assert_eq!(changed(&other), None);
    }

    #[test]
    fn an_entry_is_put_unless_the_list_has_its_machine() {
        let list = listed(&black()).hosts;
        let put = |label: &str, endpoint: &str| {
            Move::Put(json!({
                "label": label,
                "endpoints": [endpoint],
                "added_from": "springchick",
            }))
        };
        assert_eq!(moving(" fox.x.ts.net ", &list), put("fox", "fox.x.ts.net"));
        assert_eq!(
            moving("fox.x.ts.net:7297", &list),
            put("fox", "fox.x.ts.net:7297")
        );
        assert_eq!(
            moving("wss://Fox.x.ts.net:7297/", &list),
            put("fox", "https://fox.x.ts.net:7297")
        );
        assert_eq!(
            moving("https://heimvon-rex.little-lenok.ts.net", &list),
            Move::There
        );
        assert_eq!(
            moving("attic.example-tailnet.ts.net:7297", &list),
            Move::There
        );
        assert_eq!(moving("192.168.1.20:7297", &list), Move::There);
        assert_eq!(
            moving("Attic.other.ts.net", &list),
            put("attic.other.ts.net", "Attic.other.ts.net")
        );
        assert_eq!(moving("fox/x", &list), Move::NoServer);
        assert_eq!(moving("unix:///run/rex.sock", &list), Move::NoServer);
    }

    #[test]
    fn the_calls_send_what_the_server_takes() {
        let (mut control, _stream) = fake::connect_to(|msg| {
            let payload = &msg["payload"];
            match msg["method"].as_str().unwrap() {
                "hosts.list" => json!({"payload": black()}),
                "hosts.put" => {
                    let mut host = payload["host"].clone();
                    host["id"] = "host:1".into();
                    json!({"payload": {"host": host, "hash": "h"}})
                }
                "hosts.remove" => {
                    json!({"payload": {"removed": payload["id"] == "host:1", "hash": "h"}})
                }
                _ => unreachable!(),
            }
        });
        assert_eq!(list(&mut control).unwrap(), listed(&black()));
        let Move::Put(host) = moving("fox.x.ts.net", &[]) else {
            panic!();
        };
        let stored = put(&mut control, host).unwrap();
        assert_eq!(stored.id, "host:1");
        assert_eq!(stored.label, "fox");
        assert_eq!(stored.endpoints, ["fox.x.ts.net"]);
        assert!(remove(&mut control, "host:1").unwrap());
        assert!(!remove(&mut control, "host:2").unwrap());
    }

    #[test]
    fn a_server_from_before_hosts_is_told_apart() {
        let (mut control, _stream) = fake::connect_to(|msg| {
            let method = msg["method"].as_str().unwrap();
            let message = format!("netapi: no handler for method {method:?}");
            json!({"error": {"code": "method_not_found", "message": message, "status": 404}})
        });
        let e = list(&mut control).unwrap_err();
        assert!(unknown(&e));
        let conflict = RpcError {
            code: "conflict".into(),
            message: "the label \"fox\" is already used".into(),
            status: 409,
        };
        assert!(!unknown(&Error::Rpc(conflict)));
    }
}
