//! The server half of a web block: a proxy that does a browser's fetching
//! and keeps its cookies and, between windows, what sites store in it, so
//! the profile stays on this machine whichever machine draws the page.

#![forbid(unsafe_code)]

mod ca;
mod jar;
mod shelf;
mod store;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use http_body_util::{BodyExt, Full};
use hudsucker::certificate_authority::RcgenAuthority;
use hudsucker::hyper::body::Bytes;
use hudsucker::hyper::header::{HeaderValue, CONTENT_TYPE, COOKIE, HOST, SET_COOKIE};
use hudsucker::hyper::{Method, Request, Response, StatusCode};
use hudsucker::rustls::crypto::aws_lc_rs;
use hudsucker::{Body, HttpContext, HttpHandler, Proxy, RequestOrResponse};
use url::Url;

use jar::Jar;
use shelf::{Refused, Shelf};
use store::Store;

/// A name no site has: the proxy itself answers here, in the clear.
const OWN_HOST: &str = "web-block.proxy";

struct Shared {
    jar: Mutex<Jar>,
    store: Mutex<Store>,
    shelf: Mutex<Shelf>,
    cert_pem: String,
}

impl Shared {
    fn save(&self, jar: &Jar) {
        if let Err(err) = self.store.lock().unwrap().save(jar) {
            eprintln!("sc-web-proxy: the cookies were not saved: {err}");
        }
    }
}

#[derive(Clone)]
struct Handler {
    shared: Arc<Shared>,
    asked: Option<(Url, Option<String>)>,
}

impl HttpHandler for Handler {
    async fn handle_request(
        &mut self,
        _ctx: &HttpContext,
        mut req: Request<Body>,
    ) -> RequestOrResponse {
        if req.method() == Method::CONNECT {
            return req.into();
        }
        let Some(url) = asked_url(&req) else {
            return req.into();
        };
        if url.host_str() == Some(OWN_HOST) {
            return own_page(&url, req, &self.shared).await.into();
        }
        let from_client = cookie_header(&req);
        req.headers_mut().remove(COOKIE);
        let header = {
            let mut jar = self.shared.jar.lock().unwrap();
            let out = jar.outgoing(&url, from_client.as_deref());
            if out.changed {
                self.shared.save(&jar);
            }
            out.header
        };
        if let Some(value) = header.and_then(|h| HeaderValue::from_str(&h).ok()) {
            req.headers_mut().insert(COOKIE, value);
        }
        self.asked = Some((url, from_client));
        req.into()
    }

    async fn handle_response(
        &mut self,
        _ctx: &HttpContext,
        mut res: Response<Body>,
    ) -> Response<Body> {
        let Some((url, from_client)) = self.asked.take() else {
            return res;
        };
        let set: Vec<String> = res
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok().map(str::to_owned))
            .collect();
        res.headers_mut().remove(SET_COOKIE);
        let to_client = {
            let mut jar = self.shared.jar.lock().unwrap();
            let got = jar.incoming(&url, &set, from_client.as_deref());
            if got.changed {
                self.shared.save(&jar);
            }
            got.to_client
        };
        for line in to_client {
            if let Ok(value) = HeaderValue::from_str(&line) {
                res.headers_mut().append(SET_COOKIE, value);
            }
        }
        res
    }
}

fn asked_url(req: &Request<Body>) -> Option<Url> {
    let uri = req.uri();
    if uri.authority().is_some() {
        return Url::parse(&uri.to_string()).ok();
    }
    let host = req.headers().get(HOST)?.to_str().ok()?;
    let path = uri.path_and_query().map_or("/", |p| p.as_str());
    Url::parse(&format!("https://{host}{path}")).ok()
}

fn cookie_header(req: &Request<Body>) -> Option<String> {
    let parts: Vec<&str> = req
        .headers()
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    (!parts.is_empty()).then(|| parts.join("; "))
}

const VERSION: &str = "x-storage-version";

fn answer(status: StatusCode, kind: &'static str, body: impl Into<Bytes>) -> Response<Body> {
    let mut res = Response::new(Body::from(Full::new(body.into())));
    *res.status_mut() = status;
    res.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(kind));
    res
}

fn plain(status: StatusCode, body: impl Into<String>) -> Response<Body> {
    answer(status, "text/plain; charset=utf-8", body.into())
}

fn refused(why: Refused) -> Response<Body> {
    match why {
        Refused::Held(holder) => plain(StatusCode::CONFLICT, format!("held {holder}\n")),
        Refused::Stale => plain(StatusCode::CONFLICT, "stale\n"),
    }
}

async fn own_page(url: &Url, req: Request<Body>, shared: &Shared) -> Response<Body> {
    let ask = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    let holder = ask("holder").unwrap_or_default();
    let now = Instant::now();
    match (req.method().as_str(), url.path()) {
        ("GET", "/ca.pem") => answer(
            StatusCode::OK,
            "application/x-pem-file",
            shared.cert_pem.clone(),
        ),
        ("GET", "/") => plain(
            StatusCode::OK,
            format!(
                "springchick web proxy\ncookies kept: {}\nstorage version: {}\n",
                shared.jar.lock().unwrap().len(),
                shared.shelf.lock().unwrap().version()
            ),
        ),
        (_, path) if path.starts_with("/storage") && holder.is_empty() => {
            plain(StatusCode::BAD_REQUEST, "no holder\n")
        }
        ("POST", "/storage/take") => {
            let force = ask("force").is_some();
            match shared.shelf.lock().unwrap().take(&holder, force, now) {
                Ok((version, bytes)) => {
                    let mut res = answer(StatusCode::OK, "application/x-tar", bytes);
                    res.headers_mut()
                        .insert(VERSION, HeaderValue::from(version));
                    res
                }
                Err(why) => refused(why),
            }
        }
        ("POST", "/storage/hold") => match shared.shelf.lock().unwrap().hold(&holder, now) {
            Ok(()) => plain(StatusCode::OK, "ok\n"),
            Err(why) => refused(why),
        },
        ("POST", "/storage/release") => {
            shared.shelf.lock().unwrap().release(&holder);
            plain(StatusCode::OK, "ok\n")
        }
        ("PUT", "/storage") => {
            let Some(base) = ask("base").and_then(|b| b.parse().ok()) else {
                return plain(StatusCode::BAD_REQUEST, "no base\n");
            };
            let bytes = match req.into_body().collect().await {
                Ok(body) => body.to_bytes(),
                Err(err) => return plain(StatusCode::BAD_REQUEST, format!("{err}\n")),
            };
            match shared.shelf.lock().unwrap().put(&holder, base, &bytes, now) {
                Ok(Ok(version)) => plain(StatusCode::OK, format!("{version}\n")),
                Ok(Err(why)) => refused(why),
                Err(err) => plain(StatusCode::INTERNAL_SERVER_ERROR, format!("{err}\n")),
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
usage: sc-web-proxy [--listen ADDR:PORT] [--profile NAME] [--state DIR]

The server half of a web block. A browser that sends its traffic here keeps
no cookies of its own: they stay in this machine's profile, and so does
what sites store in the browser while no window has it out.

  --listen   where to listen (default 127.0.0.1:7298). Anyone who reaches it
             is logged in as you on every site, so keep it off open networks.
  --profile  which profile's cookies to use (default: default)
  --state    where the profiles and the certificate authority are kept
             (default: ~/.local/state/springchick/web-proxy)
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
            "--profile" => out.profile = value("--profile")?,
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
            eprintln!("sc-web-proxy: {why}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("sc-web-proxy: {why}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> Result<(), String> {
    store::private_dir(&args.state).map_err(|e| format!("{}: {e}", args.state.display()))?;
    let authority = ca::load_or_make(&args.state).map_err(|e| format!("the authority: {e}"))?;
    let store = Store::open(&args.state, &args.profile).map_err(|e| format!("the profile: {e}"))?;
    let jar = store.jar().map_err(|e| format!("the cookies: {e}"))?;
    let kept = jar.len();
    let shelf = Shelf::open(&args.state, &args.profile).map_err(|e| format!("the storage: {e}"))?;
    let shared = Arc::new(Shared {
        jar: Mutex::new(jar),
        store: Mutex::new(store),
        shelf: Mutex::new(shelf),
        cert_pem: authority.cert_pem,
    });

    let proxy = Proxy::builder()
        .with_addr(args.listen)
        .with_ca(RcgenAuthority::new(
            authority.issuer,
            1_000,
            aws_lc_rs::default_provider(),
        ))
        .with_rustls_connector(aws_lc_rs::default_provider())
        .with_http_handler(Handler {
            shared,
            asked: None,
        })
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .build()
        .map_err(|e| format!("the proxy: {e}"))?;

    println!(
        "listening on {} · profile {} · {kept} cookies · authority {}",
        args.listen,
        args.profile,
        args.state.join(ca::CERT).display()
    );
    proxy.start().await.map_err(|e| e.to_string())
}
