//! The server half of webxy: a proxy that does a browser's fetching
//! and keeps its cookies and, between windows, what sites store in it, so
//! the profile stays on this machine whichever machine draws the page.

#![forbid(unsafe_code)]

mod ca;
mod door;
mod gate;
mod jar;
mod secret;
mod shelf;
mod store;
mod wire;

use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{mpsc, Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hudsucker::certificate_authority::RcgenAuthority;
use hudsucker::hyper::body::Bytes;
use hudsucker::hyper::header::{
    HeaderValue, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, LOCATION,
    PROXY_AUTHORIZATION, SET_COOKIE, UPGRADE,
};
use hudsucker::hyper::{Method, Request, Response, StatusCode};
use hudsucker::rustls::crypto::aws_lc_rs;
use hudsucker::{Body, HttpContext, HttpHandler, Proxy, RequestOrResponse};
use tokio::net::TcpListener;
use url::Url;

use gate::{Gate, Tunnel};
use jar::{Carry, Fetch, Jar};
use shelf::{Engine, Refused, Shelf};
use store::Store;

/// The most a window may put back as its storage.
const LARGEST: u64 = 1 << 30;

/// How long the cookies settle before they are saved, so a page's burst of
/// changes is one write.
const SETTLE: Duration = Duration::from_millis(300);

struct Shared {
    jar: Mutex<Jar>,
    store: Mutex<Store>,
    shelf: Mutex<Shelf>,
    cert_pem: String,
    /// Who greeted on each connection, with the token.
    met: door::Met,
    listen: SocketAddr,
    changed: mpsc::Sender<()>,
}

/// A lock whatever a thread that panicked left behind: one bad request must
/// not end every later one.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// Says the cookies changed; they are saved shortly, off this thread.
    fn dirty(&self) {
        let _ = self.changed.send(());
    }

    fn save(&self) {
        // The store is locked first and throughout, so saves land in order;
        // the jar only while it is written out.
        let store = lock(&self.store);
        let cookies = {
            let mut jar = lock(&self.jar);
            if !jar.asked() {
                // Nothing has changed, and to date the cookies anew would
                // pass for use.
                return;
            }
            jar.end_if_silent(Instant::now());
            jar.prune();
            jar.save()
        };
        if let Err(err) = store.save(&cookies) {
            eprintln!("webxy-proxy: the cookies were not saved: {err}");
        }
    }
}

fn saver(shared: Arc<Shared>, changes: mpsc::Receiver<()>) {
    std::thread::spawn(move || {
        while changes.recv().is_ok() {
            std::thread::sleep(SETTLE);
            while changes.try_recv().is_ok() {}
            shared.save();
        }
    });
}

/// A request that went on to its site, kept for its response.
#[derive(Clone)]
struct Asked {
    window: String,
    url: Url,
    carry: Carry,
}

#[derive(Clone)]
struct Handler {
    shared: Arc<Shared>,
    /// Set by a `CONNECT` that was let through. hudsucker hands the handler
    /// as that request left it to every request inside the tunnel, and a
    /// fresh one to every request outside.
    tunnel: Option<Arc<Tunnel>>,
    asked: Option<Asked>,
}

impl HttpHandler for Handler {
    async fn handle_request(
        &mut self,
        ctx: &HttpContext,
        mut req: Request<Body>,
    ) -> RequestOrResponse {
        let window = self.shared.met.window(ctx.client_addr);
        let gate = gate::gate(
            req.method(),
            req.uri(),
            req.headers(),
            self.tunnel.as_deref(),
            window.as_deref(),
            self.shared.listen,
        );
        // What the engine showed the relay on its machine is nothing to a
        // site.
        req.headers_mut().remove(PROXY_AUTHORIZATION);
        req.headers_mut().remove("proxy-connection");
        let (window, url) = match gate {
            Gate::No(status, why) => return plain(status, why).into(),
            Gate::Own { window } => return own_page(&window, req, &self.shared).await.into(),
            Gate::Connect(tunnel) => {
                self.tunnel = Some(Arc::new(tunnel));
                return req.into();
            }
            Gate::Fetch { window, url } => (window, url),
        };
        let from_client = cookie_header(&req);
        req.headers_mut().remove(COOKIE);
        let out = lock(&self.shared.jar).outgoing(
            &window,
            &url,
            from_client.as_deref(),
            &fetch_of(&req),
            Instant::now(),
        );
        if out.changed {
            self.shared.dirty();
        }
        if let Some(lines) = out.bounce {
            return bounce(&url, &lines).into();
        }
        let header = out.header.and_then(|all| {
            if !to_websocket(&req) {
                return Some(all);
            }
            let (kept, fewer) = wire::ascii_only(&all);
            if fewer {
                eprintln!(
                    "webxy-proxy: a WebSocket of {} goes without its cookies that are not ASCII",
                    url.host_str().unwrap_or_default()
                );
            }
            kept
        });
        if let Some(value) = header.and_then(|h| cookie_value(&h, &url)) {
            req.headers_mut().insert(COOKIE, value);
        }
        self.asked = Some(Asked {
            window,
            url,
            carry: out.carry,
        });
        req.into()
    }

    // A WebSocket handshake's response does not come this way (hudsucker
    // answers it itself), so a `Set-Cookie` on one is not kept.
    async fn handle_response(
        &mut self,
        _ctx: &HttpContext,
        mut res: Response<Body>,
    ) -> Response<Body> {
        let Some(asked) = self.asked.take() else {
            return res;
        };
        let set: Vec<String> = res
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .map(wire::read)
            .collect();
        res.headers_mut().remove(SET_COOKIE);
        let got = lock(&self.shared.jar).incoming(
            &asked.window,
            &asked.url,
            &set,
            &asked.carry,
            Instant::now(),
        );
        if got.changed {
            self.shared.dirty();
        }
        for line in got.to_client {
            if let Some(value) = cookie_value(&line, &asked.url) {
                res.headers_mut().append(SET_COOKIE, value);
            }
        }
        res
    }
}

fn cookie_header(req: &Request<Body>) -> Option<String> {
    let all = req.headers().get_all(COOKIE);
    let parts: Vec<String> = all.iter().map(wire::read).collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// A line of cookies as a header. One no header can hold is said, without
/// what is in it.
fn cookie_value(line: &str, url: &Url) -> Option<HeaderValue> {
    let value = wire::write(line);
    if value.is_none() {
        eprintln!(
            "webxy-proxy: cookies of {} do not fit in a header and are left out",
            url.host_str().unwrap_or_default()
        );
    }
    value
}

fn to_websocket(req: &Request<Body>) -> bool {
    let to = req.headers().get(UPGRADE).and_then(|v| v.to_str().ok());
    to.is_some_and(|to| to.trim().eq_ignore_ascii_case("websocket"))
}

/// What the engine said of a request besides its cookies.
fn fetch_of(req: &Request<Body>) -> Fetch {
    let said = |name: &str| {
        let value = req.headers().get(name)?.to_str().ok()?;
        Some(value.trim().to_ascii_lowercase())
    };
    Fetch {
        safe: matches!(*req.method(), Method::GET | Method::HEAD),
        get: req.method() == Method::GET,
        mode: said("sec-fetch-mode"),
        site: said("sec-fetch-site"),
        dest: said("sec-fetch-dest"),
        navigating: req.headers().contains_key("upgrade-insecure-requests"),
    }
}

const VERSION: &str = "x-storage-version";
/// Which engine wrote the copy, when the window that put it back said.
const ENGINE: &str = "x-storage-engine";

fn answer(status: StatusCode, kind: &'static str, body: impl Into<Bytes>) -> Response<Body> {
    let body: Bytes = body.into();
    let length = HeaderValue::from(body.len());
    let mut res = Response::new(Body::from(Full::new(body)));
    *res.status_mut() = status;
    res.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(kind));
    res.headers_mut().insert(CONTENT_LENGTH, length);
    res
}

fn plain(status: StatusCode, body: impl Into<String>) -> Response<Body> {
    answer(status, "text/plain; charset=utf-8", body.into())
}

/// Sends a navigation round to the same address with the proxy's cookies
/// planted, so it comes back showing which cookies it may carry.
fn bounce(url: &Url, lines: &[String]) -> Response<Body> {
    let mut res = plain(StatusCode::TEMPORARY_REDIRECT, "");
    if let Ok(to) = HeaderValue::from_str(url.as_str()) {
        res.headers_mut().insert(LOCATION, to);
    }
    res.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    for line in lines {
        if let Some(value) = cookie_value(line, url) {
            res.headers_mut().append(SET_COOKIE, value);
        }
    }
    res
}

fn refused(why: Refused) -> Response<Body> {
    match why {
        Refused::Held(holder) => plain(StatusCode::CONFLICT, format!("held {holder}\n")),
        Refused::Stale => plain(StatusCode::CONFLICT, "stale\n"),
    }
}

fn failed(err: impl std::fmt::Display) -> Response<Body> {
    plain(StatusCode::INTERNAL_SERVER_ERROR, format!("{err}\n"))
}

/// The files of the shelf are read and written off the threads that serve.
async fn on_shelf<T: Send + 'static>(
    shared: &Arc<Shared>,
    work: impl FnOnce(&mut Shelf) -> T + Send + 'static,
) -> Result<T, tokio::task::JoinError> {
    let shared = Arc::clone(shared);
    tokio::task::spawn_blocking(move || work(&mut lock(&shared.shelf))).await
}

/// The proxy's own pages. The gate has seen that the connection said the
/// token and that no page sent this; `holder` is the window it greeted as.
async fn own_page(holder: &str, req: Request<Body>, shared: &Arc<Shared>) -> Response<Body> {
    let query = req.uri().query().unwrap_or_default().to_owned();
    let ask = |name: &str| {
        url::form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    let holder = holder.to_owned();
    let now = Instant::now();
    match (req.method().as_str(), req.uri().path()) {
        ("GET", "/ca.pem") => answer(
            StatusCode::OK,
            "application/x-pem-file",
            shared.cert_pem.clone(),
        ),
        ("GET", "/") => plain(
            StatusCode::OK,
            format!(
                "webxy proxy\ncookies kept: {}\nstorage version: {}\n",
                lock(&shared.jar).len(),
                lock(&shared.shelf).version()
            ),
        ),
        ("POST", "/storage/take") => {
            let force = ask("force").is_some();
            match on_shelf(shared, move |shelf| shelf.take(&holder, force, now)).await {
                Ok(Ok(Ok(copy))) => {
                    let mut res = answer(StatusCode::OK, "application/x-tar", copy.bytes);
                    res.headers_mut()
                        .insert(VERSION, HeaderValue::from(copy.version));
                    let engine = copy.engine.as_ref().map(|e| e.as_str().parse());
                    if let Some(Ok(engine)) = engine {
                        res.headers_mut().insert(ENGINE, engine);
                    }
                    res
                }
                Ok(Ok(Err(why))) => refused(why),
                Ok(Err(err)) => failed(format!("the stored copy cannot be read: {err}")),
                Err(err) => failed(err),
            }
        }
        ("POST", "/storage/hold") => {
            // The version the holder took: one that was overtaken while it
            // said nothing is answered `stale`.
            let base = match ask("base").map(|b| b.parse::<u64>()) {
                None => None,
                Some(Ok(base)) => Some(base),
                Some(Err(_)) => return plain(StatusCode::BAD_REQUEST, "base is not a version\n"),
            };
            match lock(&shared.shelf).hold(&holder, base, now) {
                Ok(()) => plain(StatusCode::OK, "ok\n"),
                Err(why) => refused(why),
            }
        }
        ("POST", "/storage/release") => {
            lock(&shared.shelf).release(&holder);
            plain(StatusCode::OK, "ok\n")
        }
        ("PUT", "/storage") => {
            let Some(base) = ask("base").and_then(|b| b.parse().ok()) else {
                return plain(StatusCode::BAD_REQUEST, "no base\n");
            };
            let engine = match ask("engine").map(|name| Engine::new(&name)) {
                None => None,
                Some(Some(engine)) => Some(engine),
                Some(None) => {
                    return plain(StatusCode::BAD_REQUEST, "engine is not a plain name\n")
                }
            };
            let too_large = || plain(StatusCode::PAYLOAD_TOO_LARGE, "too large\n");
            let said = req.headers().get(CONTENT_LENGTH);
            let said = said.and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
            if said.is_some_and(|n| n > LARGEST) {
                return too_large();
            }
            let bytes = match Limited::new(req.into_body(), LARGEST as usize)
                .collect()
                .await
            {
                Ok(body) => body.to_bytes(),
                Err(err) if err.downcast_ref::<LengthLimitError>().is_some() => return too_large(),
                Err(err) => return plain(StatusCode::BAD_REQUEST, format!("{err}\n")),
            };
            let put =
                move |shelf: &mut Shelf| shelf.put(&holder, base, &bytes, engine.as_ref(), now);
            match on_shelf(shared, put).await {
                Ok(Ok(Ok(version))) => plain(StatusCode::OK, format!("{version}\n")),
                Ok(Ok(Err(why))) => refused(why),
                Ok(Err(err)) => failed(err),
                Err(err) => failed(err),
            }
        }
        _ => plain(StatusCode::NOT_FOUND, "not found\n"),
    }
}

struct Args {
    listen: SocketAddr,
    profile: String,
    state: PathBuf,
}

const USAGE: &str = "\
usage: webxy-proxy [--listen ADDR:PORT] [--profile NAME] [--state DIR]

The server half of webxy. A browser that sends its traffic here keeps
no cookies of its own: they stay in this machine's profile, and so does
what sites store in the browser while no window has it out.

  --listen   where to listen (default 127.0.0.1:7298), with TLS under a
             certificate of this proxy's own. Whoever reaches it and has
             the token is logged in as you on every site.
  --profile  which profile's cookies to use (default: default); letters,
             digits, - and _
  --state    where the profiles, the certificate authority, the token a
             window must say and the pin it knows this proxy by are kept
             (default: ~/.local/state/webxy)
";

fn args() -> Result<Args, String> {
    let mut out = Args {
        listen: SocketAddr::from(([127, 0, 0, 1], 7298)),
        profile: "default".to_owned(),
        state: store::state_dir(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "--listen" => {
                out.listen = value("--listen")?
                    .parse()
                    .map_err(|e| format!("--listen: {e}"))?
            }
            "--profile" => {
                out.profile = value("--profile")?;
                if !store::profile_ok(&out.profile) {
                    return Err(format!(
                        "--profile: {} is not letters, digits, - and _",
                        out.profile
                    ));
                }
            }
            "--state" => out.state = PathBuf::from(value("--state")?),
            "-h" | "--help" => return Err(String::new()),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(out)
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = match args() {
        Ok(args) => args,
        Err(why) if why.is_empty() => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(why) => {
            eprintln!("webxy-proxy: {why}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("webxy-proxy: {why}");
            ExitCode::FAILURE
        }
    }
}

/// A profile that is this process's, read and ready to serve.
struct Opened {
    /// Kept until the proxy has ended.
    _claim: store::Claim,
    authority: ca::Authority,
    door: door::Door,
    token: String,
    jar: Jar,
    store: Store,
    shelf: Shelf,
}

fn open(state: &Path, profile: &str) -> Result<Opened, String> {
    store::private_dir(state).map_err(|e| format!("{}: {e}", state.display()))?;
    // Before anything of the profile is read.
    let claim = match store::claim(state, profile) {
        Ok(Ok(claim)) => claim,
        Ok(Err(who)) => {
            return Err(format!(
                "profile {profile} is in use by another webxy-proxy (pid {who}) on {}; \
                 one proxy serves a profile, so use that one or another --profile",
                state.display()
            ))
        }
        Err(e) => return Err(format!("the profile's lock: {e}")),
    };
    let authority = ca::load_or_make(state).map_err(|e| format!("the authority: {e}"))?;
    let door =
        door::load_or_make(state).map_err(|e| format!("the proxy's own certificate: {e}"))?;
    let store = Store::open(state, profile).map_err(|e| format!("the profile: {e}"))?;
    let token = {
        // Made once, as the authority is: a proxy of another profile may be
        // starting on the same new folder.
        let lock = store::exclusive(&state.join("token.lock"));
        let _one_at_a_time = lock.map_err(|e| format!("the token: {e}"))?;
        secret::load_or_make(state).map_err(|e| format!("the token: {e}"))?
    };
    let jar = store.jar()?;
    let shelf = Shelf::open(state, profile).map_err(|e| format!("the storage: {e}"))?;
    Ok(Opened {
        _claim: claim,
        authority,
        door,
        token,
        jar,
        store,
        shelf,
    })
}

async fn run(args: Args) -> Result<(), String> {
    let opened = open(&args.state, &args.profile)?;
    let listener = TcpListener::bind(args.listen)
        .await
        .map_err(|e| format!("{}: {e}", args.listen))?;
    println!(
        "listening on {} · profile {} · {} cookies · authority {} · token {} · pin {} ({})",
        args.listen,
        args.profile,
        opened.jar.len(),
        args.state.join(ca::CERT).display(),
        args.state.join(secret::TOKEN).display(),
        opened.door.pin.hex(),
        args.state.join(door::PIN).display()
    );
    serve(opened, listener, inward().await?, told_to_stop()).await
}

/// The port requests are read on: one of loopback that only the door's
/// connections are believed on. A connection made to it from anywhere else
/// greeted nobody, and is refused everything.
async fn inward() -> Result<TcpListener, String> {
    let any = SocketAddr::from(([127, 0, 0, 1], 0));
    let bound = TcpListener::bind(any).await;
    bound.map_err(|e| format!("the proxy: {e}"))
}

async fn told_to_stop() {
    use tokio::signal::unix::{signal, SignalKind};
    match signal(SignalKind::terminate()) {
        Ok(mut ended) => tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = ended.recv() => {}
        },
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

/// Serves the profile on `listener` until `stop`, then saves its cookies.
/// `inward` is where the door carries what it let in.
async fn serve(
    opened: Opened,
    listener: TcpListener,
    inward: TcpListener,
    stop: impl Future<Output = ()> + Send + 'static,
) -> Result<(), String> {
    let Opened {
        _claim,
        authority,
        door,
        token,
        jar,
        store,
        shelf,
    } = opened;
    let (changed, changes) = mpsc::channel();
    let shared = Arc::new(Shared {
        jar: Mutex::new(jar),
        store: Mutex::new(store),
        shelf: Mutex::new(shelf),
        cert_pem: authority.cert_pem,
        met: door::Met::default(),
        listen: listener
            .local_addr()
            .map_err(|e| format!("the proxy: {e}"))?,
        changed,
    });
    saver(Arc::clone(&shared), changes);

    let inner = inward.local_addr().map_err(|e| format!("the proxy: {e}"))?;
    let (stops, stopped) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        stop.await;
        let _ = stops.send(true);
    });
    let met = shared.met.clone();
    tokio::spawn(door::answer(
        listener,
        inner,
        door.config,
        token,
        met,
        stopped.clone(),
    ));
    let stop = async move {
        let mut stopped = stopped;
        let _ = stopped.changed().await;
    };

    let proxy = Proxy::builder()
        .with_listener(inward)
        .with_ca(RcgenAuthority::new(
            authority.issuer,
            1_000,
            aws_lc_rs::default_provider(),
        ))
        .with_rustls_connector(aws_lc_rs::default_provider())
        .with_http_handler(Handler {
            shared: Arc::clone(&shared),
            tunnel: None,
            asked: None,
        })
        .with_graceful_shutdown(stop)
        .build()
        .map_err(|e| format!("the proxy: {e}"))?;
    let ended = proxy.start().await.map_err(|e| e.to_string());
    shared.save();
    ended
}

#[cfg(test)]
mod tests;
