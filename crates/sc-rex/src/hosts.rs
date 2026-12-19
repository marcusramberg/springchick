//! A server's host list: the other servers its devices connect to by label.

use serde_json::{json, Value};

use crate::probe::{self, Server};
use crate::transport::Transport;
use crate::{Control, Error};

#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    /// `host:<uuid>`, which `hosts.remove` takes.
    pub id: String,
    pub label: String,
    pub endpoints: Vec<String>,
    /// Where the server's configuration declares it, such as `init.lua:4`.
    pub source: Option<String>,
}

impl Listed {
    /// Where to ask it. Endpoints springchick can't dial are left out.
    pub fn server(&self) -> Server {
        let dialled = self.endpoints.iter().filter_map(|e| probe::configured(e));
        let mut endpoints: Vec<String> = dialled.flat_map(|s| s.endpoints).collect();
        endpoints.dedup();
        Server {
            label: self.label.clone(),
            endpoints,
            always: true,
        }
    }
}

fn host(value: &Value) -> Option<Listed> {
    let endpoints = value["endpoints"].as_array().into_iter().flatten();
    Some(Listed {
        id: value["id"].as_str()?.to_owned(),
        label: value["label"].as_str()?.to_owned(),
        endpoints: endpoints
            .filter_map(|e| e.as_str().map(str::to_owned))
            .collect(),
        source: value["source"].as_str().map(str::to_owned),
    })
}

/// The hash a `hosts_changed` event carries; `None` for any other event.
pub fn changed(event: &Value) -> Option<&str> {
    (event["type"] == "hosts_changed").then(|| event["payload"]["hash"].as_str().unwrap_or(""))
}

/// The hosts and the list's hash, which [`changed`] gives again.
pub fn list<S: Transport>(control: &mut Control<S>) -> Result<(Vec<Listed>, String), Error> {
    let (answer, _) = control.call("hosts.list", json!({}))?;
    let hosts = answer["hosts"].as_array().into_iter().flatten();
    let hash = answer["hash"].as_str().unwrap_or_default().to_owned();
    Ok((hosts.filter_map(host).collect(), hash))
}

/// Stores the server `entry` names, as the omnibar's add spells one, under
/// its machine's first name. The list takes no `wss://`.
pub fn put<S: Transport>(control: &mut Control<S>, entry: &str) -> Result<Listed, Error> {
    let (entry, no) = (entry.trim(), |why: &str| Error::Protocol(why.into()));
    let server = probe::configured(entry).ok_or_else(|| no("not a Rex server's address"))?;
    let endpoint = match (entry.contains("://"), crate::remote(entry)) {
        (true, Some((name, port))) => crate::https(&name, port),
        _ => entry.to_owned(),
    };
    let host = json!({
        "label": server.label,
        "endpoints": [endpoint],
        "added_from": "springchick",
    });
    let (answer, _) = control.call("hosts.put", json!({"host": host}))?;
    self::host(&answer["host"]).ok_or_else(|| no("hosts.put returned no host"))
}

pub fn remove<S: Transport>(control: &mut Control<S>, id: &str) -> Result<(), Error> {
    control.call("hosts.remove", json!({"id": id})).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake;

    fn black() -> Value {
        json!({
            "hosts": [
                {
                    "added_from": "Little Arms on black",
                    "endpoints": ["https://heimvon-rex.little-lenok.ts.net"],
                    "host_id": "3521bd54-0169-4c45-83b0-bc6658333399",
                    "label": "heimvon-rex",
                    "id": "host:01a252b7",
                    "updated_at": "2026-12-07T22:54:57.338404075Z"
                },
                {
                    "id": "host:6f1c1d4e",
                    "label": "attic",
                    "endpoints": ["attic.x.ts.net", "192.168.1.20:7297", "unix:///tmp/rex.sock"],
                    "source": "init.lua:4"
                }
            ],
            "hash": "44bd"
        })
    }

    #[test]
    fn the_list_is_read_and_a_host_put_and_removed() {
        let (mut control, _stream) = fake::connect_to(|msg| {
            let sent = &msg["payload"];
            match msg["method"].as_str().unwrap() {
                "hosts.list" => json!({"payload": black()}),
                "hosts.put" => {
                    let mut host = sent["host"].clone();
                    host["id"] = "host:1".into();
                    json!({"payload": {"host": host, "hash": "h"}})
                }
                "hosts.remove" if sent["id"] == "host:1" => json!({"payload": {"removed": true}}),
                _ => json!({"error": {"code": "bad_request", "message": "no", "status": 400}}),
            }
        });
        let (hosts, hash) = list(&mut control).unwrap();
        assert_eq!(hash, "44bd");
        assert_eq!(hosts[0].id, "host:01a252b7");
        assert_eq!(hosts[0].source, None);
        assert_eq!(
            hosts[0].server().endpoints,
            ["https://heimvon-rex.little-lenok.ts.net"]
        );
        assert_eq!(hosts[1].label, "attic");
        assert_eq!(hosts[1].source.as_deref(), Some("init.lua:4"));
        assert_eq!(
            hosts[1].server().endpoints,
            [
                "https://attic.x.ts.net",
                "https://attic.x.ts.net:7297",
                "https://192.168.1.20:7297",
            ]
        );
        let stored = put(&mut control, " wss://Fox.x.ts.net:7297/ ").unwrap();
        assert_eq!(stored.id, "host:1");
        assert_eq!(stored.label, "fox");
        assert_eq!(stored.endpoints, ["https://fox.x.ts.net:7297"]);
        assert_eq!(
            put(&mut control, "fox.x.ts.net").unwrap().endpoints,
            ["fox.x.ts.net"]
        );
        assert!(put(&mut control, "fox/x").is_err());
        remove(&mut control, "host:1").unwrap();
        assert!(remove(&mut control, "nonsense").is_err());
    }

    #[test]
    fn only_a_hosts_changed_event_carries_a_hash() {
        let event = json!({"type": "hosts_changed", "payload": {"hash": "9231"}});
        assert_eq!(changed(&event), Some("9231"));
        let other = json!({"type": "keymap_changed", "payload": {"hash": "9231"}});
        assert_eq!(changed(&other), None);
    }
}
