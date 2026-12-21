//! Reading what a terminal block's `ports` returns, and its `ports_changed`
//! event, which says the same. Pure.

use serde_json::Value;

/// The TCP ports the block's programs listen on, each once, lowest first.
pub fn listening(reply: &Value) -> Vec<u16> {
    let entries = reply["ports"].as_array().into_iter().flatten();
    let mut ports: Vec<u16> = entries
        .filter(|p| p["protocol"] == "tcp")
        .filter_map(|p| u16::try_from(p["port"].as_u64()?).ok())
        .filter(|port| *port != 0)
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn port(port: u64, address: &str, protocol: &str) -> Value {
        json!({"port": port, "address": address, "protocol": protocol,
            "first_seen_at": "2026-12-21T00:29:43Z"})
    }

    #[test]
    fn a_port_bound_on_two_addresses_is_one_port() {
        let reply = json!({"status": "ok", "processes": [], "ports": [
            port(8000, "::", "tcp"),
            port(3000, "127.0.0.1", "tcp"),
            port(8000, "0.0.0.0", "tcp"),
        ]});
        assert_eq!(listening(&reply), [3000, 8000]);
    }

    #[test]
    fn a_protocol_not_known_and_a_port_out_of_range_are_skipped() {
        let reply = json!({"status": "partial", "ports": [
            port(5353, "0.0.0.0", "udp"),
            port(70000, "0.0.0.0", "tcp"),
            port(0, "0.0.0.0", "tcp"),
        ]});
        assert_eq!(listening(&reply), [] as [u16; 0]);
        assert_eq!(listening(&json!({"status": "unsupported"})), [] as [u16; 0]);
    }
}
