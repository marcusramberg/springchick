//! What a request is and whether it may pass, decided from its method,
//! address and headers before anything is done for it.

use std::net::{IpAddr, SocketAddr};

use hudsucker::hyper::header::{HeaderMap, ORIGIN, PROXY_AUTHORIZATION};
use hudsucker::hyper::{Method, StatusCode, Uri};
use url::Url;

use crate::secret;

/// A name no site has: the proxy itself answers here, in the clear.
pub const OWN_HOST: &str = "webxy.proxy";

/// The header only a window sends; no page can add it without being asked.
pub const OWN_HEADER: &str = "x-webxy";

/// A `CONNECT` that was let through. Every request inside it is its
/// window's, and is for its host and no other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tunnel {
    pub window: String,
    pub host: String,
    pub port: u16,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Gate {
    /// Refused, and why.
    No(StatusCode, &'static str),
    /// No token, or not the token: 407.
    Unauthorized,
    /// `/hello`, with its nonce.
    Hello(String),
    /// One of the proxy's own pages, asked by this window.
    Own { window: String },
    /// A tunnel to open.
    Connect(Tunnel),
    /// A request to fetch for this window.
    Fetch { window: String, url: Url },
}

fn no(status: StatusCode, why: &'static str) -> Gate {
    Gate::No(status, why)
}

/// Whether a page in some browser could have sent these headers. A window
/// asking for itself sends neither `Origin` nor `Sec-Fetch-*`.
fn from_a_page(headers: &HeaderMap) -> bool {
    headers.contains_key(ORIGIN)
        || headers
            .keys()
            .any(|name| name.as_str().starts_with("sec-fetch-"))
}

fn shown(headers: &HeaderMap, token: &str) -> Option<String> {
    let mut all = headers.get_all(PROXY_AUTHORIZATION).iter();
    let (first, more) = (all.next()?, all.next());
    if more.is_some() {
        return None;
    }
    secret::window(first.to_str().ok(), token)
}

/// Whether `host:port` is where this proxy listens, as far as the name
/// alone says.
pub fn own_address(host: &str, port: u16, listen: SocketAddr) -> bool {
    if port != listen.port() {
        return false;
    }
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost") {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(ip) => {
            listen.ip().is_unspecified()
                || ip.is_loopback()
                || ip.is_unspecified()
                || ip == listen.ip()
        }
        Err(_) => false,
    }
}

pub fn gate(
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    tunnel: Option<&Tunnel>,
    token: &str,
    listen: SocketAddr,
) -> Gate {
    if let Some(tunnel) = tunnel {
        return inside(method, uri, tunnel);
    }
    if method == Method::CONNECT {
        let Some(authority) = uri.authority() else {
            return no(StatusCode::BAD_REQUEST, "no host\n");
        };
        let Some(window) = shown(headers, token) else {
            return Gate::Unauthorized;
        };
        let parsed = Url::parse(&format!("http://{authority}/")).ok();
        let host = parsed.as_ref().and_then(|u| u.host_str());
        let (Some(host), Some(port)) = (host, authority.port_u16()) else {
            return no(StatusCode::BAD_REQUEST, "no host and port\n");
        };
        if host == OWN_HOST || own_address(host, port, listen) {
            return no(StatusCode::FORBIDDEN, "not through a tunnel\n");
        }
        return Gate::Connect(Tunnel {
            window,
            host: host.to_owned(),
            port,
        });
    }
    // Outside a tunnel only the proxy form will do: the whole address in the
    // request line. A `Host` header says nothing here.
    if uri.scheme_str() != Some("http") || uri.authority().is_none() {
        return no(StatusCode::BAD_REQUEST, "ask in proxy form\n");
    }
    let Ok(url) = Url::parse(&uri.to_string()) else {
        return no(StatusCode::BAD_REQUEST, "not an address\n");
    };
    let Some(host) = url.host_str() else {
        return no(StatusCode::BAD_REQUEST, "no host\n");
    };
    if host == OWN_HOST {
        if url.port().is_some() {
            return no(StatusCode::NOT_FOUND, "not found\n");
        }
        if from_a_page(headers) {
            return no(StatusCode::FORBIDDEN, "not for pages\n");
        }
        if method == Method::GET && url.path() == "/hello" {
            let nonce = url.query_pairs().find(|(k, _)| k == "nonce");
            return match nonce {
                Some((_, n)) if secret::nonce_ok(&n) => Gate::Hello(n.into_owned()),
                _ => no(StatusCode::BAD_REQUEST, "no nonce\n"),
            };
        }
        let Some(window) = shown(headers, token) else {
            return Gate::Unauthorized;
        };
        let marked = headers.get(OWN_HEADER).is_some_and(|v| v == "1");
        if !marked {
            return no(StatusCode::FORBIDDEN, "not for pages\n");
        }
        return Gate::Own { window };
    }
    let Some(window) = shown(headers, token) else {
        return Gate::Unauthorized;
    };
    if own_address(host, url.port_or_known_default().unwrap_or(80), listen) {
        return no(StatusCode::FORBIDDEN, "not to the proxy itself\n");
    }
    Gate::Fetch { window, url }
}

/// A request inside a tunnel. It has no token of its own; the tunnel's
/// `CONNECT` showed it. HTTP/2 lets the client name any host, so the host is
/// held to the tunnel's.
fn inside(method: &Method, uri: &Uri, tunnel: &Tunnel) -> Gate {
    if method == Method::CONNECT {
        return no(StatusCode::BAD_REQUEST, "a tunnel in a tunnel\n");
    }
    let url = match Url::parse(&uri.to_string()) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => url,
        _ => return no(StatusCode::BAD_REQUEST, "not an address\n"),
    };
    let same = url.host_str() == Some(tunnel.host.as_str())
        && url.port_or_known_default() == Some(tunnel.port);
    if !same {
        return no(StatusCode::MISDIRECTED_REQUEST, "not this tunnel's host\n");
    }
    Gate::Fetch {
        window: tunnel.window.clone(),
        url,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hudsucker::hyper::header::{HeaderName, HeaderValue, HOST};

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn listen() -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], 7298))
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut out = HeaderMap::new();
        for (name, value) in pairs {
            out.append(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        out
    }

    fn ask(method: &str, uri: &str, pairs: &[(&str, &str)]) -> Gate {
        gate(
            &method.parse().unwrap(),
            &uri.parse().unwrap(),
            &headers(pairs),
            None,
            TOKEN,
            listen(),
        )
    }

    fn auth() -> String {
        secret::basic("w1", TOKEN)
    }

    fn own(method: &str, uri: &str, more: &[(&str, &str)]) -> Gate {
        let auth = auth();
        let mut pairs = vec![("proxy-authorization", auth.as_str()), ("x-webxy", "1")];
        pairs.extend_from_slice(more);
        ask(method, uri, &pairs)
    }

    #[test]
    fn nothing_passes_without_the_token() {
        let wrong = secret::basic("w1", &"f".repeat(64));
        for pairs in [vec![], vec![("proxy-authorization", wrong.as_str())]] {
            assert_eq!(
                ask("GET", "http://example.com/", &pairs),
                Gate::Unauthorized
            );
            assert_eq!(
                ask("CONNECT", "example.com:443", &pairs),
                Gate::Unauthorized
            );
            let mut marked = pairs.clone();
            marked.push(("x-webxy", "1"));
            for (method, uri) in [
                ("GET", "http://webxy.proxy/"),
                ("GET", "http://webxy.proxy/ca.pem"),
                ("POST", "http://webxy.proxy/storage/take?force=1"),
                ("PUT", "http://webxy.proxy/storage?base=0"),
            ] {
                assert_eq!(ask(method, uri, &marked), Gate::Unauthorized);
            }
        }
    }

    #[test]
    fn the_token_names_the_window_of_a_request_and_of_a_tunnel() {
        let auth = auth();
        let pairs = [("proxy-authorization", auth.as_str())];
        assert_eq!(
            ask("GET", "http://example.com/a?b", &pairs),
            Gate::Fetch {
                window: "w1".to_owned(),
                url: Url::parse("http://example.com/a?b").unwrap()
            }
        );
        assert_eq!(
            ask("CONNECT", "Example.com:443", &pairs),
            Gate::Connect(Tunnel {
                window: "w1".to_owned(),
                host: "example.com".to_owned(),
                port: 443
            })
        );
    }

    #[test]
    fn hello_needs_no_token_but_a_proper_nonce() {
        assert_eq!(
            ask(
                "GET",
                "http://webxy.proxy/hello?nonce=abcdefgh12345678",
                &[]
            ),
            Gate::Hello("abcdefgh12345678".to_owned())
        );
        for uri in [
            "http://webxy.proxy/hello",
            "http://webxy.proxy/hello?nonce=short",
            "http://webxy.proxy/hello?nonce=abcdefgh1234567%21",
        ] {
            assert_eq!(
                ask("GET", uri, &[]),
                Gate::No(StatusCode::BAD_REQUEST, "no nonce\n")
            );
        }
    }

    #[test]
    fn a_window_reaches_the_proxys_own_pages() {
        assert_eq!(
            own("POST", "http://webxy.proxy/storage/take?force=1", &[]),
            Gate::Own {
                window: "w1".to_owned()
            }
        );
    }

    #[test]
    fn no_page_reaches_the_proxys_own_pages() {
        let refused = Gate::No(StatusCode::FORBIDDEN, "not for pages\n");
        let take = "http://webxy.proxy/storage/take?force=1";
        // A page's request carries the browser's token, but not the mark.
        let auth = auth();
        assert_eq!(
            ask("POST", take, &[("proxy-authorization", auth.as_str())]),
            refused
        );
        // And what a page cannot keep its browser from adding gives it away.
        for given in [
            ("origin", "https://evil.example"),
            ("origin", "null"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-mode", "no-cors"),
            ("sec-fetch-dest", "empty"),
        ] {
            assert_eq!(own("POST", take, &[given]), refused);
            assert_eq!(
                ask(
                    "GET",
                    "http://webxy.proxy/hello?nonce=abcdefgh12345678",
                    &[given]
                ),
                refused
            );
        }
    }

    #[test]
    fn the_host_header_alone_reaches_nothing() {
        let refused = Gate::No(StatusCode::BAD_REQUEST, "ask in proxy form\n");
        assert_eq!(
            own("POST", "/storage/take?force=1", &[("host", "webxy.proxy")]),
            refused
        );
        assert_eq!(own("GET", "/", &[("host", "example.com")]), refused);
        let mut only_host = HeaderMap::new();
        only_host.insert(HOST, HeaderValue::from_static("webxy.proxy"));
        assert_eq!(
            gate(
                &Method::GET,
                &"/ca.pem".parse().unwrap(),
                &only_host,
                None,
                TOKEN,
                listen()
            ),
            refused
        );
    }

    #[test]
    fn the_proxys_own_pages_are_not_served_through_a_tunnel() {
        let refused = Gate::No(StatusCode::FORBIDDEN, "not through a tunnel\n");
        assert_eq!(own("CONNECT", "webxy.proxy:443", &[]), refused);
        assert_eq!(own("CONNECT", "WEBXY.proxy:80", &[]), refused);
        assert_eq!(
            own("GET", "https://webxy.proxy/", &[]),
            Gate::No(StatusCode::BAD_REQUEST, "ask in proxy form\n")
        );
        assert_eq!(
            own("GET", "http://webxy.proxy:8080/", &[]),
            Gate::No(StatusCode::NOT_FOUND, "not found\n")
        );
    }

    #[test]
    fn a_request_inside_a_tunnel_is_its_windows_and_for_its_host_only() {
        let tunnel = Tunnel {
            window: "w1".to_owned(),
            host: "example.com".to_owned(),
            port: 443,
        };
        let inside = |method: &str, uri: &str| {
            gate(
                &method.parse().unwrap(),
                &uri.parse().unwrap(),
                &headers(&[("x-webxy", "1")]),
                Some(&tunnel),
                TOKEN,
                listen(),
            )
        };
        assert_eq!(
            inside("GET", "https://example.com:443/a"),
            Gate::Fetch {
                window: "w1".to_owned(),
                url: Url::parse("https://example.com/a").unwrap()
            }
        );
        let elsewhere = Gate::No(StatusCode::MISDIRECTED_REQUEST, "not this tunnel's host\n");
        assert_eq!(
            inside("POST", "https://webxy.proxy/storage/take"),
            elsewhere
        );
        assert_eq!(inside("POST", "http://webxy.proxy/storage/take"), elsewhere);
        assert_eq!(inside("GET", "https://bank.example/"), elsewhere);
        assert_eq!(inside("GET", "https://example.com:8443/"), elsewhere);
        assert!(matches!(
            inside("GET", "/a"),
            Gate::No(StatusCode::BAD_REQUEST, _)
        ));
        assert!(matches!(
            inside("CONNECT", "example.com:443"),
            Gate::No(StatusCode::BAD_REQUEST, _)
        ));
    }

    #[test]
    fn the_proxy_does_not_fetch_from_its_own_door() {
        let auth = auth();
        let pairs = [("proxy-authorization", auth.as_str())];
        let refused = Gate::No(StatusCode::FORBIDDEN, "not to the proxy itself\n");
        assert_eq!(ask("GET", "http://127.0.0.1:7298/", &pairs), refused);
        assert_eq!(ask("GET", "http://localhost:7298/", &pairs), refused);
        assert_eq!(ask("GET", "http://[::1]:7298/", &pairs), refused);
        assert_eq!(
            ask("CONNECT", "127.0.0.1:7298", &pairs),
            Gate::No(StatusCode::FORBIDDEN, "not through a tunnel\n")
        );
        // A server of the user's own on another port is theirs to open.
        assert!(matches!(
            ask("GET", "http://127.0.0.1:8000/", &pairs),
            Gate::Fetch { .. }
        ));
        assert!(matches!(
            ask("CONNECT", "localhost:8443", &pairs),
            Gate::Connect(_)
        ));
        let anywhere = SocketAddr::from(([0, 0, 0, 0], 7298));
        assert!(own_address("192.168.1.5", 7298, anywhere));
        assert!(!own_address("192.168.1.5", 7298, listen()));
        assert!(!own_address("example.com", 7298, anywhere));
    }
}
