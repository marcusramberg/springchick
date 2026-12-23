//! Talking to the profile's proxy itself, at the name it answers to. Every
//! connection is one the proxy's own certificate answered, and the token is
//! said inside it and nowhere else (`webxy-way`).

use std::io::{ErrorKind, Read, Write};
use std::time::Duration;

use webxy_way::{Pin, Way};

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
    webxy_way::hex64(text).then(|| text.to_owned())
}

/// A request to the proxy's own pages. `X-Webxy` is what a page's script
/// cannot send here. Who asks, and the token, were said when the
/// connection opened.
fn head(method: &str, path: &str, length: usize) -> String {
    format!(
        "{method} http://webxy.proxy{path} HTTP/1.1\r\nHost: webxy.proxy\r\n\
         X-Webxy: 1\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n"
    )
}

fn converse(mut stream: impl Read + Write, head: &str, body: &[u8]) -> Result<Answer, String> {
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(body))
        .and_then(|()| stream.flush())
        .map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    match stream.read_to_end(&mut raw) {
        Ok(_) => {}
        // An end without TLS's own goodbye: whether the answer is whole
        // is told from its length.
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => {}
        Err(e) => return Err(e.to_string()),
    }
    parse(&raw).map_err(str::to_owned)
}

/// The profile's proxy, how it is known, and who this window is to it.
#[derive(Clone)]
pub struct Proxy {
    pub address: String,
    /// Which certificate is the proxy's. It comes from where the token
    /// does, never from what listens at the address.
    pub pin: Pin,
    pub window: String,
    pub token: String,
}

impl Proxy {
    /// The way to the proxy, for whatever carries the engine's requests.
    pub fn way(&self) -> Way {
        Way {
            address: self.address.clone(),
            pin: self.pin,
            window: self.window.clone(),
            token: self.token.clone(),
        }
    }

    /// Finds the proxy at the address: what listens there answers with the
    /// proxy's certificate, and takes the token. Something else that has
    /// the port is told nothing.
    pub fn meet(&self) -> Result<(), String> {
        match self.ask("GET", "/", &[], Duration::from_secs(10)) {
            Ok(answer) if answer.status == 200 => Ok(()),
            Ok(answer) if answer.status == 407 => Err(format!(
                "the proxy at {} refused the token: it is another proxy's, or an old one",
                self.address
            )),
            Ok(answer) => Err(format!(
                "{} answered {} where a webxy proxy says what it keeps",
                self.address, answer.status
            )),
            Err(why) => Err(why),
        }
    }

    pub fn ask(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        patience: Duration,
    ) -> Result<Answer, String> {
        let stream = self
            .way()
            .connect(patience)
            .map_err(|why| why.to_string())?;
        let asked = head(method, path, body.len());
        converse(stream, &asked, body).map_err(|why| format!("{}: {why}", self.address))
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
    fn a_token_is_sixty_four_lowercase_hex_digits() {
        let good = "0123456789abcdef".repeat(4);
        assert_eq!(token(&format!("{good}\n")), Some(good.clone()));
        assert_eq!(token(&good.to_uppercase()), None);
        assert_eq!(token(&good[1..]), None);
        assert_eq!(token(&format!("{}g", &good[1..])), None);
        assert_eq!(token(""), None);
    }

    #[test]
    fn a_request_names_no_one_and_carries_no_token() {
        let asked = head("POST", "/storage/hold", 0);
        assert!(asked.starts_with("POST http://webxy.proxy/storage/hold HTTP/1.1\r\n"));
        assert!(!asked.to_ascii_lowercase().contains("authorization"));
        assert!(asked.contains("\r\nX-Webxy: 1\r\n"));
        assert!(asked.ends_with("\r\nContent-Length: 0\r\n\r\n"));
    }

    #[test]
    fn an_answer_that_ends_without_a_goodbye_is_whole_if_its_length_says_so() {
        /// Says `answer`, then ends as a connection cut under TLS does.
        struct Cut(std::io::Cursor<Vec<u8>>);
        impl Read for Cut {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                match self.0.read(buf)? {
                    0 => Err(ErrorKind::UnexpectedEof.into()),
                    n => Ok(n),
                }
            }
        }
        impl Write for Cut {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let cut = |answer: &str| Cut(std::io::Cursor::new(answer.as_bytes().to_vec()));
        let whole = converse(
            cut("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok"),
            "",
            &[],
        );
        assert_eq!(whole.unwrap().text(), "ok");
        let short = converse(
            cut("HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nok"),
            "",
            &[],
        );
        assert_eq!(short.unwrap_err(), "the answer was cut short");
    }
}
