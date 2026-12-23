//! Requests through a started proxy, to a site this test runs itself. Both
//! listen on ports of their own before anything asks them, so nothing here
//! waits for either to be ready. What goes over the wire is written by hand,
//! inside a connection the proxy's certificate answered and a window
//! greeted; one `char` stands for one byte.

use super::*;
use base64::Engine as _;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use webxy_way::{Closed, Pin, Relay, Way};

/// A connection to the proxy that a window greeted.
type Wire = tokio_rustls::client::TlsStream<TcpStream>;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// Longer than anything here takes; a test that hangs fails instead.
const LONG: Duration = Duration::from_secs(30);

fn bytes(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap())
        .collect()
}

fn text(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

/// Reads up to the empty line that ends a request's or a response's head.
/// `None` if the other end closed first.
async fn head(stream: &mut (impl AsyncRead + Unpin)) -> Option<String> {
    let mut got = Vec::new();
    while !got.ends_with(b"\r\n\r\n") {
        got.push(stream.read_u8().await.ok()?);
    }
    Some(text(&got))
}

/// The values of a head's lines called `name`.
fn all<'a>(head: &'a str, name: &str) -> Vec<&'a str> {
    head.split("\r\n")
        .filter_map(|line| line.split_once(": "))
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, value)| value)
        .collect()
}

/// A frame of a WebSocket with a short text in it, as a client writes one.
fn masked(word: &str) -> Vec<u8> {
    let mask = [1, 2, 3, 4];
    let mut out = vec![0x81, 0x80 | word.len() as u8];
    out.extend(mask);
    out.extend(word.bytes().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    out
}

/// The text of the next frame, and whether it was masked.
async fn frame(stream: &mut (impl AsyncRead + Unpin)) -> (String, bool) {
    assert_eq!(stream.read_u8().await.unwrap(), 0x81);
    let length = stream.read_u8().await.unwrap();
    let is_masked = length & 0x80 != 0;
    let mut mask = [0; 4];
    if is_masked {
        stream.read_exact(&mut mask).await.unwrap();
    }
    let mut word = vec![0; usize::from(length & 0x7F)];
    stream.read_exact(&mut word).await.unwrap();
    for (b, m) in word.iter_mut().zip(mask.iter().cycle()) {
        *b ^= m;
    }
    (text(&word), is_masked)
}

/// What a WebSocket's server answers a handshake's key with (RFC 6455).
fn accept(key: &str) -> String {
    use ::aws_lc_rs::digest;
    let both = format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let hash = digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, both.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(hash)
}

const LOGIN: &str = "Set-Cookie: sid=abc; Path=/; HttpOnly\r\n\
                     Set-Cookie: theme=dark; Path=/\r\n\
                     Set-Cookie: city=voil\u{c3}\u{a0}; Path=/\r\n";

/// The site: `/login` sets three cookies, `/ws` is a WebSocket that says
/// each text back with `echo ` before it.
async fn site(mut stream: TcpStream, seen: Arc<Mutex<Vec<String>>>) {
    let Some(asked) = head(&mut stream).await else {
        return;
    };
    lock(&seen).push(asked.clone());
    let path = asked.split(' ').nth(1).unwrap();
    if path == "/ws" {
        let answer = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
            accept(all(&asked, "sec-websocket-key")[0])
        );
        stream.write_all(answer.as_bytes()).await.unwrap();
        let (word, is_masked) = frame(&mut stream).await;
        assert!(is_masked);
        let back = format!("echo {word}");
        let mut out = vec![0x81, back.len() as u8];
        out.extend(back.bytes());
        stream.write_all(&out).await.unwrap();
        // Open until the other end is done with it.
        let _ = stream.read_to_end(&mut Vec::new()).await;
        return;
    }
    let cookies = if path == "/login" { LOGIN } else { "" };
    let answer =
        format!("HTTP/1.1 200 OK\r\n{cookies}Content-Length: 5\r\nConnection: close\r\n\r\nhello");
    let _ = stream.write_all(&bytes(&answer)).await;
}

struct Running {
    proxy: SocketAddr,
    /// Where the door carries what it let in.
    inner: SocketAddr,
    site: SocketAddr,
    token: String,
    pin: Pin,
    /// The heads of the requests that reached the site.
    seen: Arc<Mutex<Vec<String>>>,
    dir: PathBuf,
    stop: oneshot::Sender<()>,
    ended: JoinHandle<Result<(), String>>,
}

impl Running {
    async fn start(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("webxy-run-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let opened = open(&dir, "default").unwrap();
        let (token, pin) = (opened.token.clone(), opened.door.pin);
        let here = SocketAddr::from(([127, 0, 0, 1], 0));
        let listener = TcpListener::bind(here).await.unwrap();
        let proxy = listener.local_addr().unwrap();
        let inward = inward().await.unwrap();
        let inner = inward.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel();
        let ended = tokio::spawn(serve(opened, listener, inward, async {
            let _ = stopped.await;
        }));

        let origin = TcpListener::bind(here).await.unwrap();
        let site_at = origin.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sees = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((stream, _)) = origin.accept().await {
                tokio::spawn(site(stream, Arc::clone(&sees)));
            }
        });
        Self {
            proxy,
            inner,
            site: site_at,
            token,
            pin,
            seen,
            dir,
            stop,
            ended,
        }
    }

    /// Stops the proxy as a signal does, and gives back its folder.
    async fn stop(self) -> PathBuf {
        self.stop.send(()).unwrap();
        let ended = tokio::time::timeout(LONG, self.ended).await;
        ended.expect("the proxy did not stop").unwrap().unwrap();
        self.dir
    }

    /// How `window` reaches the proxy, as its host knows it.
    fn way(&self, window: &str) -> Way {
        Way {
            address: self.proxy.to_string(),
            pin: self.pin,
            window: window.to_owned(),
            token: self.token.clone(),
        }
    }

    /// Greets as `window`, writes a request and reads the head of the
    /// answer.
    async fn begin(&self, window: &str, request: &str) -> (String, Wire) {
        let answer = tokio::time::timeout(LONG, async {
            let mut stream = self.way(window).open().await.unwrap();
            stream.write_all(&bytes(request)).await.unwrap();
            (head(&mut stream).await.unwrap(), stream)
        });
        answer.await.expect("no answer")
    }

    /// One request on a connection of its own: `lines` are its headers,
    /// each with its line end. The answer's head and body.
    async fn ask(&self, window: &str, line: &str, lines: &str, body: &str) -> (String, String) {
        let (answer, stream) = self.begin(window, &request(line, lines, body)).await;
        (answer, rest(stream).await)
    }

    /// One of the proxy's own pages, asked as `webxy` does.
    async fn own(&self, window: &str, line: &str, body: &str) -> (String, String) {
        self.ask(window, line, "X-Webxy: 1\r\n", body).await
    }

    fn last_seen(&self) -> String {
        lock(&self.seen).last().unwrap().clone()
    }

    /// Window `w1` opens `/login`. What its engine sends from then on: the
    /// cookies it was given.
    async fn log_in(&self) -> (String, String) {
        let line = format!("GET http://{}/login", self.site);
        // What the engine shows the relay on its machine comes along.
        let lines = format!("{SHOWN}{TYPED}");
        let (answer, body) = self.ask("w1", &line, &lines, "").await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert_eq!(body, "hello");
        let given: Vec<&str> = all(&answer, "set-cookie")
            .into_iter()
            .map(|line| line.split(';').next().unwrap())
            .collect();
        let cookies = format!("Cookie: {}\r\n", given.join("; "));
        (answer, cookies)
    }
}

/// A request with a body of `body`, to be the only one on its connection.
fn request(line: &str, lines: &str, body: &str) -> String {
    format!(
        "{line} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\
         Content-Length: {}\r\n{lines}\r\n{body}",
        body.len()
    )
}

/// What is left of an answer, to the end of its connection. One that ends
/// without TLS's own goodbye has still ended.
async fn rest(mut stream: impl AsyncRead + AsyncWrite + Unpin) -> String {
    let mut out = Vec::new();
    let read = tokio::time::timeout(LONG, stream.read_to_end(&mut out));
    let _ = read.await.expect("the answer did not end");
    text(&out)
}

/// What an engine shows the relay on its machine: `engine:secret`.
const SHOWN: &str = "Proxy-Authorization: Basic ZW5naW5lOnNlY3JldA==\r\n";

/// Removes a stopped proxy's folder. The thread that saves cookies may be
/// at its last save still, so what it leaves is not an error.
fn tidy(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

/// What an engine says of an address typed into its window.
const TYPED: &str = "Sec-Fetch-Mode: navigate\r\nSec-Fetch-Site: none\r\n\
                     Sec-Fetch-Dest: document\r\n";

fn status(answer: &str) -> &str {
    answer.split(' ').nth(1).unwrap()
}

/// The cookies a request carried, in order of name.
fn carried(request: &str) -> Vec<&str> {
    let mut out: Vec<&str> = all(request, "cookie")
        .into_iter()
        .flat_map(|line| line.split("; "))
        .collect();
    out.sort();
    out
}

#[tokio::test]
async fn nothing_is_answered_in_the_clear_or_without_the_token() {
    let run = Running::start("token").await;
    let page = format!("GET http://{}/", run.site);
    let asked = request(&page, SHOWN, "");

    // In the clear the door answers nothing a request could use, whatever
    // the request shows.
    let token = format!("Proxy-Authorization: Basic {}\r\n", {
        let both = format!("w1:{}", run.token);
        base64::engine::general_purpose::STANDARD.encode(both)
    });
    for lines in [SHOWN, token.as_str()] {
        let mut stream = TcpStream::connect(run.proxy).await.unwrap();
        stream
            .write_all(&bytes(&request(&page, lines, "")))
            .await
            .unwrap();
        let answer = rest(stream).await;
        assert!(!answer.contains("HTTP/1."), "{answer}");
    }
    // Nor does what is behind the door, reached around it.
    let mut stream = TcpStream::connect(run.inner).await.unwrap();
    stream
        .write_all(&bytes(&request(&page, &token, "")))
        .await
        .unwrap();
    let answer = rest(stream).await;
    assert_eq!(status(&answer), "403", "{answer}");
    assert!(answer.ends_with(gate::UNMET), "{answer}");

    // Inside TLS, a greeting without the token is told so and no more.
    for token in ["f".repeat(64), String::new()] {
        let way = Way {
            token,
            ..run.way("w1")
        };
        let mut stream = way.open().await.unwrap();
        stream.write_all(&bytes(&asked)).await.unwrap();
        let answer = rest(stream).await;
        assert_eq!(status(&answer), "407", "{answer}");
        assert!(answer.ends_with("not the token\n"), "{answer}");
    }
    // And one that is no greeting at all.
    let mut stream = run.way("w1").open().await.unwrap();
    let hello = "GET http://webxy.proxy/hello?nonce=abcdefgh12345678";
    stream
        .write_all(&bytes(&request(hello, "", "")))
        .await
        .unwrap();
    // (The greeting was said first, so this is a request like any other.)
    assert_eq!(status(&rest(stream).await), "403");
    assert!(lock(&run.seen).is_empty());

    // A window that knows the proxy by another pin says nothing to it.
    let other = Way {
        pin: Pin::of(b"another certificate"),
        ..run.way("w1")
    };
    assert!(matches!(other.open().await, Err(Closed::Other(_))));

    let (answer, body) = run.ask("w1", &page, SHOWN, "").await;
    assert_eq!(status(&answer), "200");
    assert_eq!(body, "hello");
    tidy(&run.stop().await);
}

#[tokio::test]
async fn the_engine_reaches_a_site_through_its_hosts_relay_and_never_has_the_token() {
    let run = Running::start("relay").await;
    let relay = Relay::start(run.way("host-1"), |_| {}).unwrap();
    let shown = format!("Proxy-Authorization: Basic {}\r\n", {
        let both = format!("engine:{}", relay.secret);
        base64::engine::general_purpose::STANDARD.encode(both)
    });
    let ask = async |request: String| {
        let mut stream = TcpStream::connect(relay.address).await.unwrap();
        stream.write_all(&bytes(&request)).await.unwrap();
        let answer = tokio::time::timeout(LONG, head(&mut stream));
        (answer.await.expect("no answer").unwrap(), stream)
    };

    // The relay asks for its own secret, and the proxy hears nothing.
    let page = format!("GET http://{}/login", run.site);
    let (answer, _) = ask(request(&page, TYPED, "")).await;
    assert_eq!(status(&answer), "407");
    assert!(lock(&run.seen).is_empty());

    let (answer, stream) = ask(request(&page, &format!("{shown}{TYPED}"), "")).await;
    assert_eq!(status(&answer), "200", "{answer}");
    assert_eq!(rest(stream).await, "hello");
    assert!(!answer.contains(&run.token));
    let seen = run.last_seen();
    assert!(seen.starts_with("GET /login HTTP/1.1\r\n"), "{seen}");
    assert!(!seen.to_lowercase().contains("proxy-"), "{seen}");

    // A tunnel is the relay's host's window's, as a request is.
    let to = run.site;
    let connect = format!("CONNECT {to} HTTP/1.1\r\nHost: {to}\r\n{shown}\r\n");
    let (answer, mut stream) = ask(connect).await;
    assert_eq!(status(&answer), "200", "{answer}");
    let inside = format!("GET /in HTTP/1.1\r\nHost: {to}\r\nConnection: close\r\n{TYPED}\r\n");
    stream.write_all(&bytes(&inside)).await.unwrap();
    let answer = rest(stream).await;
    assert!(answer.ends_with("\r\n\r\nhello"), "{answer}");
    assert!(run.last_seen().starts_with("GET /in HTTP/1.1\r\n"));
    drop(relay);
    tidy(&run.stop().await);
}

#[tokio::test]
async fn a_request_goes_on_without_the_token_and_with_the_kept_cookies() {
    let run = Running::start("fetch").await;
    let (answer, cookies) = run.log_in().await;
    let first = run.last_seen();
    assert!(first.starts_with("GET /login HTTP/1.1\r\n"), "{first}");
    assert!(all(&first, "proxy-authorization").is_empty());

    // The hidden cookie stays with the proxy; the others go to the window
    // as the site wrote them, beside the proxy's own two.
    let given = all(&answer, "set-cookie");
    assert!(given.contains(&"theme=dark; Path=/"), "{given:?}");
    assert!(
        given.contains(&"city=voil\u{c3}\u{a0}; Path=/"),
        "{given:?}"
    );
    assert!(!answer.contains("sid"), "{answer}");
    assert_eq!(given.len(), 4);

    let page = format!("GET http://{}/in", run.site);
    let lines = format!("{SHOWN}{TYPED}{cookies}");
    let (answer, _) = run.ask("w1", &page, &lines, "").await;
    assert_eq!(status(&answer), "200");
    assert!(all(&answer, "set-cookie").is_empty(), "{answer}");
    let second = run.last_seen();
    assert!(!second.to_lowercase().contains("proxy-"), "{second}");
    let sent = ["city=voil\u{c3}\u{a0}", "sid=abc", "theme=dark"];
    assert_eq!(carried(&second), sent);

    // They are saved when the proxy stops, and the profile is let go.
    let dir = run.stop().await;
    assert_eq!(open(&dir, "default").unwrap().jar.len(), 3);
    tidy(&dir);
}

#[tokio::test]
async fn a_tunnel_carries_its_window_and_reaches_nothing_of_the_proxys_own() {
    let run = Running::start("tunnel").await;
    let (_, cookies) = run.log_in().await;
    let to = run.site;
    let connect =
        |to: &str, lines: &str| format!("CONNECT {to} HTTP/1.1\r\nHost: {to}\r\n{lines}\r\n");
    // Neither its own pages nor its own door are reached through one.
    for own in ["webxy.proxy:80".to_owned(), run.proxy.to_string()] {
        let (answer, _) = run.begin("w1", &connect(&own, "")).await;
        assert_eq!(status(&answer), "403", "{own}");
    }
    assert_eq!(lock(&run.seen).len(), 1);

    let (answer, mut stream) = run.begin("w1", &connect(&to.to_string(), SHOWN)).await;
    assert_eq!(status(&answer), "200");
    // The tunnel's window is the request's.
    let inside =
        format!("GET /in HTTP/1.1\r\nHost: {to}\r\nConnection: close\r\n{TYPED}{cookies}\r\n");
    stream.write_all(&bytes(&inside)).await.unwrap();
    let answer = rest(stream).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.ends_with("\r\n\r\nhello"), "{answer}");
    // Any other window would be given the proxy's own cookies here.
    assert!(!answer.contains("__webxy_"), "{answer}");
    let seen = run.last_seen();
    assert!(seen.starts_with("GET /in HTTP/1.1\r\n"), "{seen}");
    assert!(carried(&seen).contains(&"sid=abc"), "{seen}");
    tidy(&run.stop().await);
}

#[tokio::test]
async fn a_websocket_goes_through_with_the_kept_cookies() {
    let run = Running::start("websocket").await;
    let (_, cookies) = run.log_in().await;
    let key = "dGhlIHNhbXBsZSBub25jZQ==";
    let request = format!(
        "GET http://{to}/ws HTTP/1.1\r\nHost: {to}\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Version: 13\r\n\
         Sec-WebSocket-Key: {key}\r\n{SHOWN}{cookies}\r\n",
        to = run.site,
    );
    let (answer, mut stream) = run.begin("w1", &request).await;
    assert_eq!(status(&answer), "101", "{answer}");
    // RFC 6455's own example of a key and its answer.
    let accepted = all(&answer, "sec-websocket-accept");
    assert_eq!(accepted, ["s3pPLMBiTxaQ9kYGzzhZRbK+xOo="]);

    stream.write_all(&masked("hi")).await.unwrap();
    let back = tokio::time::timeout(LONG, frame(&mut stream)).await;
    assert_eq!(back.expect("no echo"), ("echo hi".to_owned(), false));

    let seen = run.last_seen();
    assert!(seen.starts_with("GET /ws HTTP/1.1\r\n"), "{seen}");
    assert!(all(&seen, "proxy-authorization").is_empty(), "{seen}");
    // One cookie is not ASCII, and the handshake would fail with it.
    assert_eq!(carried(&seen), ["sid=abc", "theme=dark"]);
    drop(stream);
    tidy(&run.stop().await);
}

#[tokio::test]
async fn the_storage_is_taken_put_back_and_refused_over_the_wire() {
    const TAKE: &str = "POST http://webxy.proxy/storage/take";
    const PUT: &str = "PUT http://webxy.proxy/storage";
    const HOLD: &str = "POST http://webxy.proxy/storage/hold";
    let run = Running::start("storage").await;
    let own = async |window: &str, line: String, body: &str| {
        let (answer, said) = run.own(window, &line, body).await;
        let of = |name: &str| all(&answer, name).join(",");
        let marks = (of(VERSION), of(ENGINE));
        (status(&answer).to_owned(), said, marks)
    };
    let took = |body: &str, version: &str, engine: &str| {
        let marks = (version.to_owned(), engine.to_owned());
        ("200".to_owned(), body.to_owned(), marks)
    };
    let said = |status: &str, body: &str| {
        let marks = (String::new(), String::new());
        (status.to_owned(), body.to_owned(), marks)
    };

    // A window's connection alone is not enough: a page's requests come
    // on it too.
    let (answer, _) = run.ask("a", TAKE, "", "").await;
    assert_eq!(status(&answer), "403");

    assert_eq!(own("a", TAKE.to_owned(), "").await, took("", "0", ""));
    let bad = format!("{PUT}?base=0&engine=a%20b");
    assert_eq!(own("a", bad, "bad").await.0, "400");
    let put = format!("{PUT}?base=0&engine=webkitgtk-2.50.1");
    assert_eq!(own("a", put, "one").await, said("200", "1\n"));
    assert_eq!(
        own("a", format!("{HOLD}?base=1"), "").await,
        said("200", "ok\n")
    );
    assert_eq!(own("b", TAKE.to_owned(), "").await, said("409", "held a\n"));

    // Taken from it, and put back by the other, which says no engine.
    assert_eq!(
        own("b", format!("{TAKE}?force=1"), "").await,
        took("one", "1", "webkitgtk-2.50.1")
    );
    assert_eq!(
        own("b", format!("{PUT}?base=1"), "two").await,
        said("200", "2\n")
    );
    let release = "POST http://webxy.proxy/storage/release".to_owned();
    assert_eq!(own("b", release, "").await, said("200", "ok\n"));
    assert_eq!(
        own("a", format!("{HOLD}?base=1"), "").await,
        said("409", "stale\n")
    );
    assert_eq!(
        own("a", format!("{PUT}?base=1"), "old").await,
        said("409", "stale\n")
    );
    assert_eq!(own("a", TAKE.to_owned(), "").await, took("two", "2", ""));
    tidy(&run.stop().await);
}
