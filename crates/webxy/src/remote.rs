//! Talking to the profile's proxy itself, in the clear, at the name it
//! answers to.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use gtk::glib;

/// How long an answer may take; a call made from the main loop gives less.
pub const PATIENT: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).trim().to_owned()
    }
}

/// A secret as the proxy keeps it: 64 lowercase hex digits.
pub fn token(text: &str) -> Option<String> {
    let text = text.trim();
    let hex = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c);
    (text.len() == 64 && text.chars().all(hex)).then(|| text.to_owned())
}

/// What only a holder of the token can say of a nonce.
pub fn proof(token: &str, nonce: &str) -> String {
    glib::compute_hmac_for_bytes(
        glib::ChecksumType::Sha256,
        &glib::Bytes::from(token.as_bytes()),
        &glib::Bytes::from(nonce.as_bytes()),
    )
    .to_string()
}

/// The `Proxy-Authorization` a window sends: its name and the token.
pub fn authorization(window: &str, token: &str) -> String {
    format!(
        "Basic {}",
        glib::base64_encode(format!("{window}:{token}").as_bytes())
    )
}

/// Letters and digits made from random bytes.
fn nonce_from(random: &[u8]) -> String {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    random
        .iter()
        .map(|byte| LETTERS[usize::from(*byte) % LETTERS.len()] as char)
        .collect()
}

fn nonce() -> Result<String, String> {
    let mut random = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut random))
        .map_err(|e| format!("/dev/urandom: {e}"))?;
    Ok(nonce_from(&random))
}

/// A request to the proxy's own pages. `X-Webxy` is what a page's script
/// cannot send here.
fn head(method: &str, path: &str, length: usize, authorization: Option<&str>) -> String {
    let authorization = authorization
        .map(|a| format!("Proxy-Authorization: {a}\r\n"))
        .unwrap_or_default();
    format!(
        "{method} http://webxy.proxy{path} HTTP/1.1\r\nHost: webxy.proxy\r\n\
         X-Webxy: 1\r\n{authorization}Connection: close\r\nContent-Length: {length}\r\n\r\n"
    )
}

fn connect(address: &str, patience: Duration) -> Result<TcpStream, String> {
    let fail = |e: std::io::Error| format!("{address}: {e}");
    let mut last = None;
    for to in address.to_socket_addrs().map_err(fail)? {
        match TcpStream::connect_timeout(&to, patience) {
            Ok(stream) => return Ok(stream),
            Err(err) => last = Some(err),
        }
    }
    Err(match last {
        Some(err) => fail(err),
        None => format!("{address}: no such address"),
    })
}

fn converse(
    mut stream: TcpStream,
    head: &str,
    body: &[u8],
    patience: Duration,
) -> Result<Answer, String> {
    let _ = stream.set_read_timeout(Some(patience));
    let _ = stream.set_write_timeout(Some(patience));
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(body))
        .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    parse(&raw).map_err(str::to_owned)
}

/// The profile's proxy, and who this window is to it.
#[derive(Clone)]
pub struct Proxy {
    pub address: String,
    pub window: String,
    pub token: String,
}

impl Proxy {
    /// Has whatever listens at the address show that it knows the token.
    /// Nothing secret is sent, so this comes before anything else is.
    pub fn hello(&self) -> Result<(), String> {
        let patience = Duration::from_secs(10);
        let nonce = nonce()?;
        let stream = connect(&self.address, patience)?;
        let asked = head("GET", &format!("/hello?nonce={nonce}"), 0, None);
        match converse(stream, &asked, &[], patience) {
            Ok(answer) if answer.status == 200 && answer.text() == proof(&self.token, &nonce) => {
                Ok(())
            }
            _ => Err(format!(
                "something else is listening on {}: it does not know the proxy's token",
                self.address
            )),
        }
    }

    pub fn ask(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        patience: Duration,
    ) -> Result<Answer, String> {
        let authorization = authorization(&self.window, &self.token);
        let asked = head(method, path, body.len(), Some(&authorization));
        let stream = connect(&self.address, patience)?;
        converse(stream, &asked, body, patience).map_err(|why| format!("{}: {why}", self.address))
    }
}

fn parse(raw: &[u8]) -> Result<Answer, &'static str> {
    const NOT: &str = "is not a webxy proxy";
    const CUT: &str = "the answer was cut short";
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or(NOT)?;
    let head = std::str::from_utf8(&raw[..end]).map_err(|_| NOT)?;
    let mut lines = head.split("\r\n");
    let line = lines.next().ok_or(NOT)?;
    if !line.starts_with("HTTP/1.") {
        return Err(NOT);
    }
    let status = line
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or(NOT)?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();
    let named = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    };
    let rest = &raw[end + 4..];
    let body = if named("transfer-encoding").is_some_and(|v| v.contains("chunked")) {
        unchunk(rest).ok_or(CUT)?
    } else {
        // Without a length there is no telling a whole answer from one the
        // connection dropped in the middle of.
        let length: usize = named("content-length")
            .ok_or("the answer does not say how long it is")?
            .parse()
            .map_err(|_| NOT)?;
        if rest.len() != length {
            return Err(CUT);
        }
        rest.to_vec()
    };
    Ok(Answer {
        status,
        headers,
        body,
    })
}

fn unchunk(mut rest: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let end = rest.windows(2).position(|w| w == b"\r\n")?;
        let size = std::str::from_utf8(&rest[..end]).ok()?;
        let size = usize::from_str_radix(size.split(';').next()?.trim(), 16).ok()?;
        rest = &rest[end + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(rest.get(..size)?);
        rest = rest.get(size.checked_add(2)?..)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_is_read_whole_or_in_chunks() {
        let whole =
            parse(b"HTTP/1.1 200 OK\r\nX-Storage-Version: 7\r\nContent-Length: 6\r\n\r\nab\r\ncd")
                .unwrap();
        assert_eq!(whole.status, 200);
        assert_eq!(whole.header("x-storage-version"), Some("7"));
        assert_eq!(whole.body, b"ab\r\ncd");

        let chunks = parse(
            b"HTTP/1.1 409 Conflict\r\ntransfer-encoding: chunked\r\n\r\n5\r\nheld \r\n3\r\nfox\r\n0\r\n\r\n",
        )
        .unwrap();
        assert_eq!(chunks.status, 409);
        assert_eq!(chunks.text(), "held fox");

        assert!(parse(b"SSH-2.0-OpenSSH").is_err());
        assert!(parse(b"SSH-2.0-OpenSSH\r\n\r\n").is_err());
    }

    #[test]
    fn an_answer_cut_short_is_not_an_answer() {
        let short = parse(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc");
        assert_eq!(short.unwrap_err(), "the answer was cut short");
        let long = parse(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nabc");
        assert!(long.is_err());
        let unsaid = parse(b"HTTP/1.1 200 OK\r\n\r\nabc");
        assert!(unsaid.is_err());
        let chunk = parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel");
        assert_eq!(chunk.unwrap_err(), "the answer was cut short");
        let unended = parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n");
        assert!(unended.is_err());
    }

    #[test]
    fn the_proof_of_a_token_is_its_hmac_of_the_nonce() {
        // RFC 4231, test case 2.
        assert_eq!(
            proof("Jefe", "what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_ne!(proof("Jefe", "a"), proof("Jefe", "b"));
        assert_ne!(proof("Jefe", "a"), proof("Jeff", "a"));
    }

    #[test]
    fn a_token_is_sixty_four_lowercase_hex_digits() {
        let good = "0123456789abcdef".repeat(4);
        assert_eq!(token(&format!("{good}\n")), Some(good.clone()));
        assert_eq!(token(&good.to_uppercase()), None);
        assert_eq!(token(&good[1..]), None);
        assert_eq!(token(&format!("{}g", &good[1..])), None);
        assert_eq!(token(""), None);
    }

    #[test]
    fn a_window_names_itself_and_the_token_to_the_proxy() {
        // "fox-7:secret" in base64.
        assert_eq!(authorization("fox-7", "secret"), "Basic Zm94LTc6c2VjcmV0");
        let asked = head("POST", "/storage/hold", 0, Some("Basic eA=="));
        assert!(asked.starts_with("POST http://webxy.proxy/storage/hold HTTP/1.1\r\n"));
        assert!(asked.contains("\r\nProxy-Authorization: Basic eA==\r\n"));
        assert!(asked.contains("\r\nX-Webxy: 1\r\n"));
        assert!(asked.ends_with("\r\nContent-Length: 0\r\n\r\n"));
    }

    #[test]
    fn hello_carries_no_authorization_and_a_nonce_of_letters_and_digits() {
        let asked = head("GET", "/hello?nonce=abc", 0, None);
        assert!(!asked.to_ascii_lowercase().contains("authorization"));
        let nonce = nonce_from(&(0..=255).collect::<Vec<u8>>()[..64]);
        assert_eq!(nonce.len(), 64);
        assert!(nonce.chars().all(|c| c.is_ascii_alphanumeric()));
        let random = super::nonce().unwrap();
        assert!((16..=128).contains(&random.len()));
        assert_ne!(random, super::nonce().unwrap());
    }
}
