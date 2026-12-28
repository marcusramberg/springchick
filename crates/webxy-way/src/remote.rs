use std::io::{ErrorKind, Read, Write};
use std::time::{Duration, Instant};

use crate::{Pin, Way};

pub const PATIENT: Duration = Duration::from_secs(60);
const PIECE: usize = 1 << 16;

/// For a server that may say anything, for ever.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// With nothing heard.
    pub patience: Duration,
    /// From the first word to the last.
    pub time: Duration,
    pub bytes: u64,
}

impl From<Duration> for Limits {
    fn from(patience: Duration) -> Self {
        Self {
            patience,
            time: Duration::MAX,
            bytes: u64::MAX,
        }
    }
}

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

pub const REFUSED: &str = "the proxy refused the token";
pub const NOT_A_PROXY: &str = "is not a webxy proxy";

pub fn token(text: &str) -> Option<String> {
    let text = text.trim();
    webxy_state::hex64(text).then(|| text.to_owned())
}

/// `X-Webxy` is what a page's script cannot send here.
fn head(method: &str, path: &str, length: usize) -> String {
    format!(
        "{method} http://webxy.proxy{path} HTTP/1.1\r\nHost: webxy.proxy\r\n\
         X-Webxy: 1\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n"
    )
}

fn converse(
    mut stream: impl Read + Write,
    head: &str,
    body: &[u8],
    limits: Limits,
) -> Result<Answer, String> {
    let began = Instant::now();
    let in_time = || match began.elapsed() < limits.time {
        true => Ok(()),
        false => Err("the answer takes too long".to_owned()),
    };
    for piece in [head.as_bytes()].into_iter().chain(body.chunks(PIECE)) {
        stream.write_all(piece).map_err(|e| e.to_string())?;
        in_time()?;
    }
    stream.flush().map_err(|e| e.to_string())?;
    let (mut raw, mut piece) = (Vec::new(), vec![0; PIECE]);
    loop {
        match stream.read(&mut piece) {
            Ok(0) => break,
            Ok(read) => raw.extend_from_slice(&piece[..read]),
            // An end without TLS's own goodbye.
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e.to_string()),
        }
        if raw.len() as u64 > limits.bytes {
            return Err("the answer is too long".to_owned());
        }
        in_time()?;
    }
    parse(&raw).map_err(str::to_owned)
}

#[derive(Clone)]
pub struct Proxy {
    pub address: String,
    pub pin: Pin,
    pub window: String,
    pub token: String,
}

impl Proxy {
    pub fn way(&self) -> Way {
        Way {
            address: self.address.clone(),
            pin: self.pin,
            window: self.window.clone(),
            token: self.token.clone(),
        }
    }

    pub fn meet(&self) -> Result<(), String> {
        match self.ask("GET", "/", &[], Duration::from_secs(10)) {
            Ok(answer) if answer.status == 200 => Ok(()),
            Ok(answer) if answer.status == 407 => Err(format!(
                "{}: {REFUSED}: it is another proxy's, or an old one",
                self.address
            )),
            Ok(answer) => Err(format!(
                "{} {NOT_A_PROXY}: it answered {}",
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
        limits: impl Into<Limits>,
    ) -> Result<Answer, String> {
        let limits = limits.into();
        let stream = self
            .way()
            .connect(limits.patience)
            .map_err(|why| why.to_string())?;
        let asked = head(method, path, body.len());
        converse(stream, &asked, body, limits).map_err(|why| format!("{}: {why}", self.address))
    }
}

fn parse(raw: &[u8]) -> Result<Answer, &'static str> {
    const NOT: &str = NOT_A_PROXY;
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
    } else if status == 204 && rest.is_empty() {
        // RFC 9110, 8.6: such an answer says no length.
        Vec::new()
    } else {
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
    fn an_answer_with_nothing_in_it_needs_no_length() {
        let nothing = parse(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        assert_eq!((nothing.status, nothing.body), (204, Vec::new()));
        assert!(parse(b"HTTP/1.1 204 No Content\r\n\r\nabc").is_err());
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
        let said = |answer: &str| {
            let cut = Cut(std::io::Cursor::new(answer.as_bytes().to_vec()));
            converse(cut, "", &[], PATIENT.into())
        };
        let whole = said("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
        assert_eq!(whole.unwrap().text(), "ok");
        let short = said("HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nok");
        assert_eq!(short.unwrap_err(), "the answer was cut short");
    }

    #[test]
    fn a_server_that_never_ends_is_given_up() {
        /// Takes and gives a byte at a time.
        struct Endless(Duration);
        impl Read for Endless {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                std::thread::sleep(self.0);
                buf[0] = b' ';
                Ok(1)
            }
        }
        impl Write for Endless {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                std::thread::sleep(self.0);
                Ok(1)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let limits = Limits {
            patience: PATIENT,
            time: Duration::from_millis(50),
            bytes: 1000,
        };
        let long = converse(Endless(Duration::ZERO), "", &[], limits);
        assert_eq!(long.unwrap_err(), "the answer is too long");
        for head in ["", "GET /"] {
            let slow = converse(Endless(Duration::from_millis(10)), head, &[], limits);
            assert_eq!(slow.unwrap_err(), "the answer takes too long");
        }
    }
}
