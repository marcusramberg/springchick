use super::*;
use base64::Engine as _;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use webxy_way::{Closed, Pin, Relay, Way};

type Wire = tokio_rustls::client::TlsStream<TcpStream>;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const LONG: Duration = Duration::from_secs(30);

fn bytes(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap())
        .collect()
}

fn text(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

async fn head(stream: &mut (impl AsyncRead + Unpin)) -> Option<String> {
    let mut got = Vec::new();
    while !got.ends_with(b"\r\n\r\n") {
        got.push(stream.read_u8().await.ok()?);
    }
    Some(text(&got))
}

fn all<'a>(head: &'a str, name: &str) -> Vec<&'a str> {
    head.split("\r\n")
        .filter_map(|line| line.split_once(": "))
        .filter(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, value)| value)
        .collect()
}

fn masked(word: &str) -> Vec<u8> {
    let mask = [1, 2, 3, 4];
    let mut out = vec![0x81, 0x80 | word.len() as u8];
    out.extend(mask);
    out.extend(word.bytes().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    out
}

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

fn accept(key: &str) -> String {
    use ::aws_lc_rs::digest;
    let both = format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    let hash = digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, both.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(hash)
}

const LOGIN: &str = "Set-Cookie: sid=abc; Path=/; HttpOnly\r\n\
                     Set-Cookie: theme=dark; Path=/\r\n\
                     Set-Cookie: city=voil\u{c3}\u{a0}; Path=/\r\n";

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
    inner: SocketAddr,
    site: SocketAddr,
    token: String,
    pin: Pin,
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

    async fn stop(self) -> PathBuf {
        self.stop.send(()).unwrap();
        let ended = tokio::time::timeout(LONG, self.ended).await;
        ended.expect("the proxy did not stop").unwrap().unwrap();
        self.dir
    }

    fn way(&self, window: &str) -> Way {
        Way {
            address: self.proxy.to_string(),
            pin: self.pin,
            window: window.to_owned(),
            token: self.token.clone(),
        }
    }

    async fn begin(&self, window: &str, request: &str) -> (String, Wire) {
        let answer = tokio::time::timeout(LONG, async {
            let mut stream = self.way(window).open().await.unwrap();
            stream.write_all(&bytes(request)).await.unwrap();
            (head(&mut stream).await.unwrap(), stream)
        });
        answer.await.expect("no answer")
    }

    async fn ask(&self, window: &str, line: &str, lines: &str, body: &str) -> (String, String) {
        let (answer, stream) = self.begin(window, &request(line, lines, body)).await;
        (answer, rest(stream).await)
    }

    async fn own(&self, window: &str, line: &str, body: &str) -> (String, String) {
        self.ask(window, line, "X-Webxy: 1\r\n", body).await
    }

    fn last_seen(&self) -> String {
        lock(&self.seen).last().unwrap().clone()
    }

    async fn log_in(&self) -> (String, String) {
        let line = format!("GET http://{}/login", self.site);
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

fn request(line: &str, lines: &str, body: &str) -> String {
    format!(
        "{line} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\
         Content-Length: {}\r\n{lines}\r\n{body}",
        body.len()
    )
}

/// rustls reads an end without `close_notify` as an error.
async fn rest(mut stream: impl AsyncRead + AsyncWrite + Unpin) -> String {
    let mut out = Vec::new();
    let read = tokio::time::timeout(LONG, stream.read_to_end(&mut out));
    let _ = read.await.expect("the answer did not end");
    text(&out)
}

const SHOWN: &str = "Proxy-Authorization: Basic ZW5naW5lOnNlY3JldA==\r\n";

/// The thread that saves cookies may be at its last save still.
fn tidy(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

const TYPED: &str = "Sec-Fetch-Mode: navigate\r\nSec-Fetch-Site: none\r\n\
                     Sec-Fetch-Dest: document\r\n";

fn status(answer: &str) -> &str {
    answer.split(' ').nth(1).unwrap()
}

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
    let mut stream = TcpStream::connect(run.inner).await.unwrap();
    stream
        .write_all(&bytes(&request(&page, &token, "")))
        .await
        .unwrap();
    let answer = rest(stream).await;
    assert_eq!(status(&answer), "403", "{answer}");
    assert!(answer.ends_with(gate::UNMET), "{answer}");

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
    let mut stream = run.way("w1").open().await.unwrap();
    let hello = "GET http://webxy.proxy/hello?nonce=abcdefgh12345678";
    stream
        .write_all(&bytes(&request(hello, "", "")))
        .await
        .unwrap();
    assert_eq!(status(&rest(stream).await), "403");
    assert!(lock(&run.seen).is_empty());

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

impl Running {
    fn device(&self, words: &[&str]) -> String {
        devices::command(&self.dir, words, SystemTime::now()).unwrap()
    }

    fn add(&self, name: &str) -> Way {
        let said = self.device(&["add", name]);
        let token = said.lines().next().unwrap();
        Way {
            token: token.strip_prefix("WEBXY_TOKEN=").unwrap().to_owned(),
            ..self.way(name)
        }
    }
}

async fn asks_the_proxy(way: &Way) -> String {
    let mut stream = way.open().await.unwrap();
    let line = request("GET http://webxy.proxy/", "X-Webxy: 1\r\n", "");
    stream.write_all(&bytes(&line)).await.unwrap();
    head(&mut stream).await.unwrap()
}

#[tokio::test]
async fn a_device_comes_in_by_its_own_token_until_it_is_removed_and_no_other_is_shut_out() {
    let run = Running::start("devices").await;
    let (phone, laptop) = (run.add("phone"), run.add("laptop"));
    for way in [&phone, &laptop] {
        assert_eq!(status(&asks_the_proxy(way).await), "200");
    }
    run.device(&["remove", "phone"]);
    assert_eq!(status(&asks_the_proxy(&phone).await), "407");
    assert_eq!(status(&asks_the_proxy(&laptop).await), "200");
    assert_eq!(status(&asks_the_proxy(&run.way("w1")).await), "200");
    tidy(&run.stop().await);
}

#[tokio::test]
async fn what_a_removed_device_has_open_is_cut_off_and_nothing_else_is() {
    let run = Running::start("cut").await;
    let mut phone = run.add("phone").open().await.unwrap();
    let mut laptop = run.add("laptop").open().await.unwrap();
    // Past one look of the door's, so an open connection outlives those.
    let mut byte = [0u8; 1];
    let quiet = tokio::time::timeout(Duration::from_millis(1500), phone.read(&mut byte)).await;
    assert!(quiet.is_err(), "cut off before it was removed");
    run.device(&["remove", "phone"]);
    let cut = tokio::time::timeout(Duration::from_secs(5), phone.read(&mut byte)).await;
    assert!(!matches!(cut, Ok(Ok(1..)) | Err(_)), "{cut:?}");
    let line = request("GET http://webxy.proxy/", "X-Webxy: 1\r\n", "");
    laptop.write_all(&bytes(&line)).await.unwrap();
    assert_eq!(status(&head(&mut laptop).await.unwrap()), "200");
    tidy(&run.stop().await);
}

#[test]
fn the_token_other_machines_were_given_is_replaced_once() {
    let dir = new_dir("renewed");
    let shared = "ab".repeat(32);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(secret::TOKEN), &shared).unwrap();
    let first = open(&dir, "default").unwrap().token;
    assert_ne!(first, shared);
    assert_eq!(open(&dir, "default").unwrap().token, first);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_device_command_is_not_a_proxy_to_run() {
    let said = |line: &str| {
        let words: Vec<String> = line.split(' ').map(str::to_owned).collect();
        device(&words)
    };
    assert!(said("--listen 127.0.0.1:1").is_none());
    assert_eq!(
        said("device ls --state /nowhere"),
        Some(Ok("no devices\n".to_owned()))
    );
    for wrong in ["device", "device rename a", "device add"] {
        let why = said(wrong).unwrap().unwrap_err();
        assert_eq!(why, "device takes ls, add NAME or remove NAME", "{wrong}");
    }
    let why = said("device ls --state").unwrap().unwrap_err();
    assert_eq!(why, "--state needs a value");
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

    let dir = run.stop().await;
    assert_eq!(open(&dir, "default").unwrap().jar.len(), 3);
    tidy(&dir);
}

#[tokio::test]
async fn proxy_authorization_and_proxy_connection_never_reach_a_site() {
    let run = Running::start("proxy-headers").await;
    let to = run.site;
    let own = format!("{SHOWN}Proxy-Connection: keep-alive\r\n");
    let page = format!("GET http://{to}/in");
    let (answer, _) = run.ask("w1", &page, &format!("{own}{TYPED}"), "").await;
    assert_eq!(status(&answer), "200");
    let seen = run.last_seen();
    assert!(!seen.to_lowercase().contains("proxy-"), "{seen}");

    let connect = format!("CONNECT {to} HTTP/1.1\r\nHost: {to}\r\n{own}\r\n");
    let (answer, mut stream) = run.begin("w1", &connect).await;
    assert_eq!(status(&answer), "200");
    let inside =
        format!("GET /tunnelled HTTP/1.1\r\nHost: {to}\r\nConnection: close\r\n{own}{TYPED}\r\n");
    stream.write_all(&bytes(&inside)).await.unwrap();
    let answer = rest(stream).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let seen = run.last_seen();
    assert!(seen.starts_with("GET /tunnelled HTTP/1.1\r\n"), "{seen}");
    assert!(!seen.to_lowercase().contains("proxy-"), "{seen}");
    tidy(&run.stop().await);
}

#[tokio::test]
async fn a_tunnel_carries_its_window_and_reaches_nothing_of_the_proxys_own() {
    let run = Running::start("tunnel").await;
    let (_, cookies) = run.log_in().await;
    let to = run.site;
    let connect =
        |to: &str, lines: &str| format!("CONNECT {to} HTTP/1.1\r\nHost: {to}\r\n{lines}\r\n");
    for own in ["webxy.proxy:80".to_owned(), run.proxy.to_string()] {
        let (answer, _) = run.begin("w1", &connect(&own, "")).await;
        assert_eq!(status(&answer), "403", "{own}");
    }
    assert_eq!(lock(&run.seen).len(), 1);

    let (answer, mut stream) = run.begin("w1", &connect(&to.to_string(), SHOWN)).await;
    assert_eq!(status(&answer), "200");
    let inside =
        format!("GET /in HTTP/1.1\r\nHost: {to}\r\nConnection: close\r\n{TYPED}{cookies}\r\n");
    stream.write_all(&bytes(&inside)).await.unwrap();
    let answer = rest(stream).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.ends_with("\r\n\r\nhello"), "{answer}");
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
    let accepted = all(&answer, "sec-websocket-accept");
    assert_eq!(accepted, ["s3pPLMBiTxaQ9kYGzzhZRbK+xOo="]);

    stream.write_all(&masked("hi")).await.unwrap();
    let back = tokio::time::timeout(LONG, frame(&mut stream)).await;
    assert_eq!(back.expect("no echo"), ("echo hi".to_owned(), false));

    let seen = run.last_seen();
    assert!(seen.starts_with("GET /ws HTTP/1.1\r\n"), "{seen}");
    assert!(all(&seen, "proxy-authorization").is_empty(), "{seen}");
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

#[tokio::test(flavor = "multi_thread")]
async fn the_shared_vault_is_fetched_put_and_refused_over_the_wire() {
    const GET: &str = "GET http://webxy.proxy/vault?copy=";
    const PUT: &str = "PUT http://webxy.proxy/vault?copy=";
    let run = Running::start("vault").await;
    let own = |line: String, body: &'static str| {
        let run = &run;
        async move { run.own("vault", &line, body).await }
    };
    let (answer, _) = own(format!("{GET}none"), "").await;
    assert_eq!(status(&answer), "204");
    let (answer, first) = own(format!("{PUT}none"), "one").await;
    assert_eq!(status(&answer), "200");
    let first = first.trim();
    let (answer, body) = own(format!("{PUT}none"), "other").await;
    assert_eq!((status(&answer), body.as_str()), ("409", "stale\n"));
    let (answer, body) = own(format!("{GET}none"), "").await;
    assert_eq!((status(&answer), body.as_str()), ("200", "one"));
    assert_eq!(all(&answer, "x-vault-copy"), [first]);
    let (answer, _) = own(format!("{GET}{first}"), "").await;
    assert_eq!(status(&answer), "204");

    for (line, body) in [
        ("GET http://webxy.proxy/vault".to_owned(), ""),
        (format!("{PUT}{first}"), ""),
    ] {
        assert_eq!(status(&own(line, body).await.0), "400");
    }
    let page = "X-Webxy: 1\r\nOrigin: https://evil.example\r\n";
    let (answer, _) = run.ask("w1", &format!("{GET}none"), page, "").await;
    assert_eq!(status(&answer), "403");
    let (answer, _) = run.ask("w1", &format!("{GET}none"), "", "").await;
    assert_eq!(status(&answer), "403");
    for line in [format!("{GET}none"), format!("{PUT}{first}")] {
        let (answer, _) = run.own("fox-7", &line, "two").await;
        assert_eq!(status(&answer), "404", "a window of webxy: {line}");
    }
    tidy(&run.stop().await);
}

#[test]
fn a_lock_is_still_given_after_a_thread_panicked_with_it() {
    let mutex = Arc::new(Mutex::new(1));
    let held = Arc::clone(&mutex);
    let panicked = std::thread::spawn(move || {
        let _held = held.lock().unwrap();
        panic!("with the lock held");
    });
    assert!(panicked.join().is_err());
    assert!(mutex.is_poisoned());
    assert_eq!(*lock(&mutex), 1);
}

fn new_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("webxy-open-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    store::private_dir(&dir).unwrap();
    dir
}

#[test]
fn a_jar_no_window_has_asked_is_not_saved_anew() {
    let dir = new_dir("unasked");
    let opened = open(&dir, "default").unwrap();
    let shared = Shared {
        jar: Mutex::new(opened.jar),
        store: Mutex::new(opened.store),
        shelf: Mutex::new(opened.shelf),
        vault: Mutex::new(Vault::open(&dir, "default").unwrap()),
        cert_pem: String::new(),
        met: door::Met::default(),
        listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        changed: mpsc::channel().0,
    };
    let saved = Store::open(&dir, "default").unwrap();
    saved.save(b"{ not a jar").unwrap();
    shared.save();
    assert!(saved.jar().is_err());
    let url = Url::parse("https://example.com/").unwrap();
    lock(&shared.jar).outgoing("w", &url, None, &Fetch::default(), Instant::now());
    shared.save();
    assert!(saved.jar().is_ok());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_profile_in_use_is_refused_before_anything_of_it_is_read() {
    let dir = new_dir("in-use");
    let claim = store::claim(&dir, "default").unwrap().unwrap();
    let saved = Store::open(&dir, "default").unwrap();
    saved.save(b"{ not a jar").unwrap();
    let why = open(&dir, "default").err().unwrap();
    assert!(why.contains("in use"), "{why}");
    drop(claim);
    let why = open(&dir, "default").err().unwrap();
    assert!(why.contains("cannot be read"), "{why}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn proxies_of_several_profiles_started_at_once_make_one_token() {
    let dir = new_dir("one-token");
    Store::open(&dir, "default").unwrap();
    let opened: Vec<_> = (0..8)
        .map(|n| {
            let dir = dir.clone();
            std::thread::spawn(move || open(&dir, &format!("p{n}")).map(|o| o.token))
        })
        .collect();
    let tokens: Vec<String> = opened
        .into_iter()
        .map(|t| t.join().unwrap().unwrap())
        .collect();
    assert!(tokens.iter().all(|t| *t == tokens[0]));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_profile_is_claimed_for_as_long_as_its_proxy_runs() {
    let run = Running::start("claimed").await;
    let why = open(&run.dir, "default").err().unwrap();
    assert!(why.contains("in use"), "{why}");
    let dir = run.stop().await;
    assert!(open(&dir, "default").is_ok());
    tidy(&dir);
}

fn flags(usage: &str) -> Vec<&str> {
    let mut flags: Vec<&str> = usage
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .filter(|word| word.starts_with("--") && word.len() > 2)
        .collect();
    flags.sort_unstable();
    flags.dedup();
    flags
}

#[test]
fn the_usage_names_every_argument_the_proxy_takes_and_no_other() {
    assert_eq!(flags(USAGE), ["--listen", "--profile", "--state"]);
    assert!(USAGE.contains(webxy_state::LISTEN));
    assert!(USAGE.contains(webxy_state::PROFILE_NAME));
    for flag in flags(USAGE) {
        let why = parse([flag.to_owned()].into_iter()).err().unwrap();
        assert_eq!(why, format!("{flag} needs a value"));
    }
    let why = parse(["--port".to_owned()].into_iter()).err().unwrap();
    assert_eq!(why, "unknown argument --port");
    assert_eq!(parse(["--help".to_owned()].into_iter()).err().unwrap(), "");
}

#[test]
fn an_argument_that_cannot_be_used_is_said_with_its_name() {
    let said = |line: &str| parse(line.split(' ').map(str::to_owned)).err().unwrap();
    assert!(said("--listen here").starts_with("--listen: "));
    assert_eq!(
        said("--profile a/b"),
        "--profile: a/b is not letters, digits, - and _"
    );
}

#[test]
fn a_request_does_not_name_its_schemes_own_port() {
    let plain = |uri: &str| without_default_port(&uri.parse().unwrap()).map(|u| u.to_string());
    assert_eq!(
        plain("https://lichess.org:443/player-count?a=1").as_deref(),
        Some("https://lichess.org/player-count?a=1")
    );
    assert_eq!(plain("http://box:80/").as_deref(), Some("http://box/"));
    assert_eq!(
        plain("https://[::1]:443/").as_deref(),
        Some("https://[::1]/")
    );
    assert_eq!(plain("https://lichess.org:8443/"), None);
    assert_eq!(plain("http://box:443/"), None);
    assert_eq!(plain("https://lichess.org/"), None);
}
