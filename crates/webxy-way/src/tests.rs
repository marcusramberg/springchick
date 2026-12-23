//! The way against stand-ins: a proxy that answers with its certificate,
//! and listeners that are not the proxy.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::relay::{admitted, has_body};
use super::*;

const SOON: Duration = Duration::from_secs(10);
const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn way(address: SocketAddr, pin: Pin) -> Way {
    Way {
        address: address.to_string(),
        pin,
        window: "fox-7".to_owned(),
        token: TOKEN.to_owned(),
    }
}

fn has(bytes: &[u8], word: &str) -> bool {
    bytes.windows(word.len()).any(|w| w == word.as_bytes())
}

/// What `Proxy-Authorization` an engine sends for a name and a password.
fn shows(name: &str, password: &str) -> String {
    use base64::Engine;
    let both = base64::engine::general_purpose::STANDARD.encode(format!("{name}:{password}"));
    format!("Proxy-Authorization: Basic {both}\r\n")
}

/// A stand-in for the proxy: it answers with `identity`, and to each
/// connection that greets it says `hello` after the head of one request.
/// What each connection greeted with and asked comes out of the channel.
fn proxy(identity: &server::Identity) -> (SocketAddr, Receiver<(String, String)>) {
    let config = server::config(identity).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (heard, hears) = mpsc::channel();
    std::thread::spawn(move || {
        for tcp in listener.incoming().map_while(Result::ok) {
            let (config, heard) = (Arc::clone(&config), heard.clone());
            std::thread::spawn(move || {
                let Ok(mut stream) = server::accept_blocking(&config, tcp) else {
                    return;
                };
                let Some(greeting) = server::greeting_of_blocking(&mut stream) else {
                    return;
                };
                let mut asked = Vec::new();
                let mut byte = [0u8; 1];
                while !asked.ends_with(b"\r\n\r\n") {
                    if stream.read_exact(&mut byte).is_err() {
                        return;
                    }
                    asked.push(byte[0]);
                }
                let asked = String::from_utf8_lossy(&asked).into_owned();
                let _ = heard.send((greeting, asked));
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello");
                stream.conn.send_close_notify();
                let _ = stream.flush();
            });
        }
    });
    (address, hears)
}

/// A listener that is not the proxy. It answers every connection as
/// `answers` says, and keeps everything it was sent.
fn other(answers: fn(TcpStream, Arc<Mutex<Vec<u8>>>)) -> (SocketAddr, Arc<Mutex<Vec<u8>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let got = Arc::new(Mutex::new(Vec::new()));
    let gets = Arc::clone(&got);
    std::thread::spawn(move || {
        for tcp in listener.incoming().map_while(Result::ok) {
            let gets = Arc::clone(&gets);
            std::thread::spawn(move || answers(tcp, gets));
        }
    });
    (address, got)
}

/// Keeps what comes until the other end is done or says nothing more.
fn keep(mut from: impl Read, got: &Mutex<Vec<u8>>) {
    let mut part = [0u8; 4096];
    while let Ok(n) = from.read(&mut part) {
        if n == 0 {
            break;
        }
        got.lock().unwrap().extend_from_slice(&part[..n]);
    }
}

/// One request to a relay, and all of its answer.
fn through(relay: SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(relay).unwrap();
    stream.set_read_timeout(Some(SOON)).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = Vec::new();
    let mut part = [0u8; 4096];
    // To the end of the body, or of the connection.
    loop {
        match stream.read(&mut part) {
            Ok(0) | Err(_) => break,
            Ok(n) => answer.extend_from_slice(&part[..n]),
        }
        let text = String::from_utf8_lossy(&answer);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .split("\r\n")
                .filter_map(|line| line.split_once(": "))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, length)| length.parse::<usize>().ok());
            if length.is_some_and(|length| body.len() >= length) {
                break;
            }
        }
    }
    String::from_utf8_lossy(&answer).into_owned()
}

#[test]
fn a_pin_is_a_certificates_sha_256_in_64_lowercase_hex_digits() {
    // FIPS 180-2's own example.
    let pin = Pin::of(b"abc");
    let hex = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert_eq!(pin.hex(), hex);
    assert_eq!(Pin::parse(hex), Some(pin));
    assert_eq!(Pin::parse(&format!("{hex}\n")), Some(pin));
    assert_eq!(Pin::parse(&hex.to_uppercase()), None);
    assert_eq!(Pin::parse(&hex[1..]), None);
    assert_eq!(Pin::parse(""), None);
    assert_ne!(Pin::of(b"abd"), pin);
}

#[test]
fn a_greeting_names_its_window_only_with_the_token() {
    let line = greeting("fox-7", TOKEN);
    assert_eq!(line, format!("webxy fox-7 {TOKEN}\n"));
    assert!(line.len() <= GREETING_MOST);
    assert!(greeting(&"w".repeat(64), TOKEN).len() <= GREETING_MOST);
    let said = line.trim_end();
    assert_eq!(greeted(said, TOKEN).as_deref(), Some("fox-7"));
    assert_eq!(greeted(said, &"f".repeat(64)), None);
    assert_eq!(
        greeted(&format!("webxy fox-7 {}", &TOKEN[1..]), TOKEN),
        None
    );
    assert_eq!(greeted(&format!("webxy a/b {TOKEN}"), TOKEN), None);
    assert_eq!(greeted(&format!("webxy  {TOKEN}"), TOKEN), None);
    assert_eq!(
        greeted(&format!("webxy {} {TOKEN}", "w".repeat(65)), TOKEN),
        None
    );
    assert_eq!(greeted(&format!("webxy fox-7 {TOKEN} more"), TOKEN), None);
    assert_eq!(greeted(&format!("hello fox-7 {TOKEN}"), TOKEN), None);
    assert_eq!(greeted("GET http://example.org/ HTTP/1.1", TOKEN), None);
    assert_eq!(greeted("", TOKEN), None);
}

#[test]
fn the_relay_admits_a_head_that_shows_its_secret_once() {
    let head = |lines: &str| format!("GET http://example.org/ HTTP/1.1\r\nHost: x\r\n{lines}\r\n");
    let right = shows("fox-7", "secret");
    assert!(admitted(head(&right).as_bytes(), "secret"));
    let lower = right.replace("Proxy-Authorization", "proxy-authorization");
    assert!(admitted(head(&lower).as_bytes(), "secret"));
    assert!(!admitted(head("").as_bytes(), "secret"));
    assert!(!admitted(
        head(&shows("fox-7", "other")).as_bytes(),
        "secret"
    ));
    assert!(!admitted(head(&shows("fox-7", "")).as_bytes(), "secret"));
    assert!(!admitted(
        head(&format!("{right}{right}")).as_bytes(),
        "secret"
    ));
    assert!(!admitted(
        head("Proxy-Authorization: Bearer secret\r\n").as_bytes(),
        "secret"
    ));
    // A header of the page's own is not the engine's to the proxy.
    assert!(!admitted(
        head(&right.replace("Proxy-", "")).as_bytes(),
        "secret"
    ));
    assert_eq!(
        basic("Basic Zm94LTc6c2VjcmV0", "secret").as_deref(),
        Some("fox-7")
    );

    assert!(!has_body(head("").as_bytes()));
    assert!(!has_body(head("Content-Length: 0\r\n").as_bytes()));
    assert!(has_body(head("Content-Length: 12\r\n").as_bytes()));
    assert!(has_body(head("Transfer-Encoding: chunked\r\n").as_bytes()));
}

#[test]
fn the_proxy_is_greeted_inside_a_connection_its_certificate_answered() {
    let identity = server::make().unwrap();
    let (address, hears) = proxy(&identity);
    let way = way(address, server::pin(&identity).unwrap());
    let mut stream = way.connect(SOON).unwrap();
    stream
        .write_all(b"GET http://webxy.proxy/ HTTP/1.1\r\n\r\n")
        .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.ends_with("\r\n\r\nhello"), "{answer}");
    let (greeting, asked) = hears.recv_timeout(SOON).unwrap();
    assert_eq!(greeting, format!("webxy fox-7 {TOKEN}"));
    assert!(asked.starts_with("GET http://webxy.proxy/ "), "{asked}");
    assert!(!has(asked.as_bytes(), TOKEN));
}

#[test]
fn an_identity_is_made_anew_each_time_and_its_key_must_be_its_own() {
    let (one, two) = (server::make().unwrap(), server::make().unwrap());
    assert_ne!(server::pin(&one).unwrap(), server::pin(&two).unwrap());
    assert_eq!(server::pin(&one).unwrap(), server::pin(&one).unwrap());
    let mixed = server::Identity {
        cert_pem: one.cert_pem.clone(),
        key_pem: two.key_pem,
    };
    assert!(server::config(&mixed).is_err());
    assert!(server::config(&one).is_ok());
}

#[test]
fn a_listener_that_is_not_the_proxy_is_never_told_the_token() {
    let pin = server::pin(&server::make().unwrap()).unwrap();

    // One that answers in the clear, as the old proxy did and as anything
    // that took the port might.
    let (plain, got_plain) = other(|mut tcp, got| {
        let _ = tcp.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n");
        keep(tcp, &got);
    });
    // One that takes everything and says nothing.
    let (silent, got_silent) = other(|tcp, got| keep(tcp, &got));
    // One that closes at once: a forward whose far end is gone.
    let (closing, got_closing) = other(|tcp, got| {
        let _ = tcp.shutdown(Shutdown::Both);
        keep(tcp, &got);
    });
    for (address, got, patience) in [
        (plain, &got_plain, SOON),
        (silent, &got_silent, Duration::from_millis(300)),
        (closing, &got_closing, SOON),
    ] {
        let why = way(address, pin).connect(patience).err().unwrap();
        assert!(matches!(why, Closed::Other(_)), "{why}");
        assert!(why.to_string().contains("was told nothing"), "{why}");
        let got = got.lock().unwrap();
        assert!(!has(&got, TOKEN), "the token was sent to {address}");
        assert!(!has(&got, "webxy fox-7"));
    }
    // It was sent a greeting of TLS, which says nothing of the token.
    assert_eq!(got_plain.lock().unwrap().first(), Some(&0x16));

    // Nothing listening at all is said as that.
    let gone = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let why = way(gone, pin).connect(SOON).err().unwrap();
    assert!(matches!(why, Closed::Unreachable(_)), "{why}");
}

#[test]
fn another_certificate_is_not_the_proxys_however_it_answers() {
    // What listens has a certificate and a key of its own, and would read
    // the greeting if it were given one.
    let theirs = server::make().unwrap();
    let (address, hears) = proxy(&theirs);
    let ours = server::pin(&server::make().unwrap()).unwrap();
    let why = way(address, ours).connect(SOON).err().unwrap();
    assert!(matches!(why, Closed::Other(_)), "{why}");
    assert!(hears.recv_timeout(Duration::from_millis(300)).is_err());

    // Nor is the proxy's certificate shown by one without its key.
    let real = server::make().unwrap();
    let stolen = server::Identity {
        cert_pem: real.cert_pem.clone(),
        key_pem: theirs.key_pem.clone(),
    };
    assert!(server::config(&stolen).is_err());
}

#[test]
fn passing_the_handshake_on_to_the_proxy_shows_nothing_of_the_token() {
    // Something in between that hands every byte on to the real proxy, as
    // it could hand on the old `/hello`, sees only what TLS lets it see.
    let identity = server::make().unwrap();
    let (real, hears) = proxy(&identity);
    static REAL: Mutex<Option<SocketAddr>> = Mutex::new(None);
    *REAL.lock().unwrap() = Some(real);
    let (between, got) = other(|tcp, got| {
        let real = REAL.lock().unwrap().unwrap();
        let onward = TcpStream::connect(real).unwrap();
        let (mut back, mut on) = (tcp.try_clone().unwrap(), onward.try_clone().unwrap());
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut on, &mut back);
            let _ = back.shutdown(Shutdown::Write);
        });
        let mut part = [0u8; 4096];
        let (mut tcp, mut onward) = (tcp, onward);
        while let Ok(n) = tcp.read(&mut part) {
            if n == 0 {
                break;
            }
            got.lock().unwrap().extend_from_slice(&part[..n]);
            if onward.write_all(&part[..n]).is_err() {
                break;
            }
        }
    });
    let way = way(between, server::pin(&identity).unwrap());
    let mut stream = way.connect(SOON).unwrap();
    stream
        .write_all(b"GET http://webxy.proxy/ HTTP/1.1\r\n\r\n")
        .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.ends_with("hello"), "{answer}");
    // The proxy heard the token; what was in between did not.
    assert_eq!(
        hears.recv_timeout(SOON).unwrap().0,
        format!("webxy fox-7 {TOKEN}")
    );
    let got = got.lock().unwrap();
    assert!(got.len() > 200);
    assert!(!has(&got, TOKEN));
    assert!(!has(&got, "webxy fox-7"));
}

#[test]
fn the_relay_carries_what_shows_its_secret_and_keeps_the_token_from_the_engine() {
    let identity = server::make().unwrap();
    let (address, hears) = proxy(&identity);
    let said = Arc::new(Mutex::new(Vec::new()));
    let says = Arc::clone(&said);
    let relay = Relay::start(way(address, server::pin(&identity).unwrap()), move |why| {
        says.lock().unwrap().push(why.to_owned());
    })
    .unwrap();
    assert!(relay.address.ip().is_loopback());
    assert!(hex64(&relay.secret));
    assert_ne!(relay.secret, TOKEN);

    // Without the secret, or with the proxy's own token for it, the relay
    // asks for it and opens nothing.
    let page = "GET http://example.org/a HTTP/1.1\r\nHost: example.org\r\n";
    for lines in [String::new(), shows("engine", TOKEN)] {
        let answer = through(relay.address, &format!("{page}{lines}\r\n"));
        assert!(answer.starts_with("HTTP/1.1 407 "), "{answer}");
        assert!(answer.contains("Proxy-Authenticate: Basic realm=\"webxy\"\r\n"));
    }
    assert!(hears.recv_timeout(Duration::from_millis(300)).is_err());

    // With it, the request goes on as it came, behind the host's greeting.
    let shown = shows("engine", &relay.secret);
    let answer = through(relay.address, &format!("{page}{shown}\r\n"));
    assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
    assert!(answer.ends_with("hello"), "{answer}");
    assert!(!has(answer.as_bytes(), TOKEN));
    let (greeting, asked) = hears.recv_timeout(SOON).unwrap();
    assert_eq!(greeting, format!("webxy fox-7 {TOKEN}"));
    assert!(
        asked.starts_with("GET http://example.org/a HTTP/1.1\r\n"),
        "{asked}"
    );

    // Asked for the secret, the engine may show it on the same connection.
    let mut stream = TcpStream::connect(relay.address).unwrap();
    stream.set_read_timeout(Some(SOON)).unwrap();
    stream.write_all(format!("{page}\r\n").as_bytes()).unwrap();
    let mut first = [0u8; 12];
    stream.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"HTTP/1.1 407");
    stream
        .write_all(format!("{page}{shown}\r\n").as_bytes())
        .unwrap();
    let mut rest = Vec::new();
    let mut part = [0u8; 4096];
    while !rest.ends_with(b"hello") {
        let n = stream.read(&mut part).unwrap();
        assert_ne!(n, 0);
        rest.extend_from_slice(&part[..n]);
    }
    assert!(has(&rest, "HTTP/1.1 200 OK"));
    assert_eq!(said.lock().unwrap().as_slice(), [""; 0]);
    drop(relay);
}

#[test]
fn the_relay_says_when_what_listens_is_not_the_proxy_and_tells_it_nothing() {
    let pin = server::pin(&server::make().unwrap()).unwrap();
    let (address, got) = other(|mut tcp, got| {
        let _ = tcp.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n");
        keep(tcp, &got);
    });
    let said = Arc::new(Mutex::new(Vec::new()));
    let says = Arc::clone(&said);
    let relay = Relay::start(way(address, pin), move |why| {
        says.lock().unwrap().push(why.to_owned());
    })
    .unwrap();
    let request = format!(
        "CONNECT example.org:443 HTTP/1.1\r\nHost: example.org:443\r\n{}\r\n",
        shows("engine", &relay.secret)
    );
    for _ in 0..2 {
        let answer = through(relay.address, &request);
        assert!(answer.starts_with("HTTP/1.1 502 "), "{answer}");
        assert!(answer.contains("was told nothing"), "{answer}");
    }
    // Said once, however often it happens.
    let said = said.lock().unwrap();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(&address.to_string()), "{said:?}");
    let got = got.lock().unwrap();
    assert!(!has(&got, TOKEN));
    assert!(!has(&got, &relay.secret));
    assert!(!has(&got, "example.org"));
}
