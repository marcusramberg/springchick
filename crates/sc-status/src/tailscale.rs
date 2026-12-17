//! tailscaled's state, from its local API.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use crate::Tailscale;

const SOCKETS: [&str; 2] = [
    "/run/tailscale/tailscaled.sock",
    "/var/run/tailscale/tailscaled.sock",
];
const TIMEOUT: Duration = Duration::from_secs(1);

/// Whether tailscaled has a socket here, and so a state worth asking for.
pub fn there() -> bool {
    SOCKETS.iter().any(|s| std::path::Path::new(s).exists())
}

/// `None` without tailscaled.
pub fn read() -> Option<Tailscale> {
    let mut stream = SOCKETS.iter().find_map(|s| UnixStream::connect(s).ok())?;
    stream.set_read_timeout(Some(TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(TIMEOUT)).ok()?;
    stream
        .write_all(
            b"GET /localapi/v0/status?peers=false HTTP/1.0\r\nHost: local-tailscaled.sock\r\n\r\n",
        )
        .ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    let (_, body) = response.split_once("\r\n\r\n")?;
    parse(body)
}

pub fn parse(body: &str) -> Option<Tailscale> {
    let status: serde_json::Value = serde_json::from_str(body).ok()?;
    Some(match status.get("BackendState")?.as_str()? {
        "Running" => Tailscale::Running {
            exit_node: status.get("ExitNodeStatus").is_some_and(|e| !e.is_null()),
        },
        "Starting" => Tailscale::Starting,
        "NeedsLogin" | "NeedsMachineAuth" => Tailscale::NeedsLogin,
        _ => Tailscale::Off,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_backend_state_and_the_exit_node() {
        let running = r#"{"BackendState": "Running", "Self": {}}"#;
        assert_eq!(
            parse(running),
            Some(Tailscale::Running { exit_node: false })
        );
        let exit = r#"{"BackendState":"Running","ExitNodeStatus":{"ID":"n1","Online":true}}"#;
        assert_eq!(parse(exit), Some(Tailscale::Running { exit_node: true }));
        assert_eq!(parse(r#"{"BackendState":"Stopped"}"#), Some(Tailscale::Off));
        assert_eq!(
            parse(r#"{"BackendState":"NeedsLogin"}"#),
            Some(Tailscale::NeedsLogin)
        );
        assert_eq!(parse("garbage"), None);
    }
}
