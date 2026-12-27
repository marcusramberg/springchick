//! Which Rex servers there are, asked side by side on a thread ([`search`]),
//! and the hosts in this machine's server's list.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use sc_omnibar::{Host, HostSource, Reach, Session};
use sc_rex::hosts::{self, Listed};
use sc_rex::probe::{self, Answer, Memory, Server};
use sc_rex::proto::Incoming;
use sc_rex::sessions::HERE;
use sc_rex::verbs::{self};
use sc_rex::Control;
use serde_json::Value;
use tracing::{debug, warn};

use crate::notices::Said;
use crate::rex::*;
use crate::state::State;

/// For each call to a server, on the search thread.
const TIMEOUT: Duration = Duration::from_secs(3);

/// How long a search waits for the servers it asked. One that answers later
/// is still kept as a server for the next.
pub(crate) const ANSWER: Duration = Duration::from_secs(5);

/// A search out this long has hung somewhere no timeout reaches, and the
/// next one stops waiting for it.
const GIVE_UP: Duration = Duration::from_secs(60);

/// How long before this machine's server is asked for its hosts again.
const HOSTS_RETRY: Duration = Duration::from_secs(5);

/// A session some server reported, and what attaching it takes.
#[derive(Clone)]
pub(crate) struct Found {
    pub(crate) session: Session,
    /// For [`sc_rex::connect`].
    pub(crate) endpoint: String,
    pub(crate) blocks: Vec<sc_rex::view::Block>,
}

/// A server a search asks every time, and how springchick knows it.
#[derive(Clone)]
pub(crate) struct Named {
    pub(crate) server: Server,
    source: HostSource,
    /// What it is known by: its id in the host list, or this machine's socket.
    pub(crate) key: String,
}

/// What the threads asking this machine's server about its hosts tell.
pub(crate) enum HostsTold {
    Listed(Vec<Listed>),
    /// The id of the host the omnibar added.
    Added(String),
    /// A call failed: what to say.
    Failed(String),
}

/// A server as the last search left it, and where it answered.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Reached {
    pub(crate) host: Host,
    pub(crate) endpoint: Option<String>,
}

/// What a search found: the sessions, and the servers to start one on.
#[derive(Default)]
pub(crate) struct Answers {
    pub(crate) sessions: Vec<Found>,
    pub(crate) hosts: Vec<Reached>,
}

/// The machine names a server answers at.
pub(crate) fn names(server: &Server) -> impl Iterator<Item = String> + '_ {
    let endpoints = server.endpoints.iter();
    endpoints.filter_map(|e| sc_rex::remote(e).map(|(name, _)| name))
}

/// The host `entry` names (by key, label or address) to remove from the
/// list, or why the omnibar can't: a declared host is its config's.
fn forgettable<'a>(hosts: &'a [Host], entry: &str) -> Result<&'a Host, String> {
    let named = |h: &&Host| h.key == entry || h.label == entry || h.is(entry);
    let listed = |h: &&Host| matches!(h.source, HostSource::Listed(_));
    match hosts.iter().filter(listed).find(named) {
        Some(Host {
            source: HostSource::Listed(Some(at)),
            label,
            ..
        }) => Err(format!("{label} is declared in the Rex server's {at}")),
        Some(host) => Ok(host),
        None => Err(format!("{entry} is not in the host list")),
    }
}

pub(crate) fn dial(endpoint: &str) -> Result<Control<sc_rex::Link>, sc_rex::Error> {
    let link = sc_rex::connect(endpoint).map_err(sc_rex::Error::Io)?;
    link.set_timeout(Some(TIMEOUT)).map_err(sc_rex::Error::Io)?;
    Control::open(link, "springchick", None)
}

/// A connection to `endpoint` that joins no session, and what it listed.
pub(crate) fn reader(endpoint: &str) -> Result<(Control<sc_rex::Link>, Value), sc_rex::Error> {
    let mut control = dial(endpoint)?;
    let (all, _) = verbs::attach_all(&mut control)?;
    Ok((control, all))
}

/// Session `id` as its `view` shows it; `None` when nothing could be shown.
pub(crate) fn found(host: &str, endpoint: &str, id: &str, view: &Value) -> Option<Found> {
    let blocks = sc_rex::view::blocks(view);
    if blocks.is_empty() {
        return None;
    }
    Some(Found {
        session: Session {
            id: id.to_owned(),
            name: view["label"].as_str().unwrap_or_default().to_owned(),
            host: host.to_owned(),
            blocks: blocks.len(),
            attached: false,
            workspace: None,
        },
        endpoint: endpoint.to_owned(),
        blocks,
    })
}

pub(crate) fn sessions_on(host: &str, endpoint: &str) -> Result<Vec<Found>, sc_rex::Error> {
    let (mut control, all) = reader(endpoint)?;
    let mut found_here = Vec::new();
    for session in all["sessions"].as_array().into_iter().flatten() {
        let Some(id) = session["session_id"].as_str() else {
            continue;
        };
        let view = match verbs::view(&mut control, id) {
            Ok((view, _)) => view,
            // Gone since the server listed it.
            Err(e @ sc_rex::Error::Rpc(_)) => {
                debug!(%e, id, "no view of the Rex session");
                continue;
            }
            // The connection failed: what it gave so far still stands.
            Err(e) => {
                debug!(%e, host, "the Rex server stopped answering");
                break;
            }
        };
        found_here.extend(found(host, endpoint, id, &view));
    }
    control.close();
    Ok(found_here)
}

/// What `tailscale status --json` says; `None` without Tailscale.
fn tailnet_status() -> Option<Value> {
    let mut child = Command::new("tailscale")
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Read on a thread, so a tailscale that hangs can be given up on.
    let (tx, rx) = channel();
    if let Some(mut stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = stdout.read_to_end(&mut out);
            let _ = tx.send(out);
        });
    }
    let out = rx.recv_timeout(TIMEOUT).unwrap_or_default();
    let _ = child.kill();
    let _ = child.wait();
    serde_json::from_slice(&out).ok()
}

pub(crate) fn lock(memory: &Mutex<Memory>) -> MutexGuard<'_, Memory> {
    memory.lock().unwrap_or_else(|e| e.into_inner())
}

/// The sessions on `server`, from the first of `endpoints` that answers as a
/// Rex server, and that endpoint; else what the last one answered. What
/// each answered goes into `memory`.
pub(crate) fn ask(
    label: &str,
    endpoints: &[String],
    memory: &Mutex<Memory>,
) -> (Vec<Found>, Result<String, Answer>) {
    let mut last = Answer::Silent;
    for endpoint in endpoints {
        let sessions = sessions_on(label, endpoint);
        let answer = sessions
            .as_ref()
            .map_or_else(Answer::of, |_| Answer::Server);
        let refused = lock(memory).record(endpoint, answer.clone(), Instant::now());
        if let Some(why) = refused {
            warn!(why, endpoint, "a Rex server does not let springchick in");
        }
        match sessions {
            Ok(sessions) => return (sessions, Ok(endpoint.clone())),
            Err(e) => debug!(%e, label, endpoint, "no Rex sessions from"),
        }
        last = answer;
        // A server that refused on one port refuses on every other.
        if matches!(last, Answer::Refused(_)) {
            break;
        }
    }
    (Vec::new(), Err(last))
}

/// A server a search asks, and what it has answered so far.
pub(crate) struct Asked {
    named: Named,
    /// It answered as a Rex server lately.
    pub(crate) known: bool,
    pub(crate) reach: Reach,
    pub(crate) endpoint: Option<String>,
}

impl Asked {
    /// As the omnibar lists it: a machine on the tailnet only once it has
    /// answered as a Rex server.
    pub(crate) fn reached(&self) -> Option<Reached> {
        let answered = matches!(self.reach, Reach::Answering | Reach::Refused(_));
        if self.named.source == HostSource::Tailnet && !self.known && !answered {
            return None;
        }
        Some(Reached {
            host: Host {
                key: self.named.key.clone(),
                label: self.named.server.label.clone(),
                names: names(&self.named.server).collect(),
                source: self.named.source.clone(),
                reach: self.reach.clone(),
            },
            endpoint: self.endpoint.clone(),
        })
    }
}

fn reach_of(answer: Result<String, Answer>) -> (Reach, Option<String>) {
    match answer {
        Ok(endpoint) => (Reach::Answering, Some(endpoint)),
        Err(Answer::Server) => (Reach::Answering, None),
        Err(Answer::Refused(why)) => (Reach::Refused(why), None),
        Err(Answer::Other) => (Reach::NoServer, None),
        Err(Answer::Silent) => (Reach::Silent, None),
    }
}

/// The sessions the servers answered with, in the order asked, each once.
fn merge(answers: &[(usize, Vec<Found>)]) -> Vec<Found> {
    let mut answers: Vec<&(usize, Vec<Found>)> = answers.iter().collect();
    answers.sort_by_key(|(i, _)| *i);
    let mut found: Vec<Found> = Vec::new();
    for s in answers.into_iter().flat_map(|(_, sessions)| sessions) {
        if !found.iter().any(|f| f.session.id == s.session.id) {
            found.push(s.clone());
        }
    }
    found
}

/// Asks every server side by side, for up to [`ANSWER`], and sends what
/// they answered: as soon as this machine's has, again as each server known
/// to be there does, and once more at the end. This machine's comes first,
/// so a session it also serves over the tailnet is listed once, as `here`.
pub(crate) fn search(hosts: Vec<Named>, memory: &Arc<Mutex<Memory>>, out: &dyn Fn(Answers)) {
    let start = Instant::now();
    let mut always = Vec::new();
    let local = sc_rex::local_socket();
    if let Some(socket) = &local {
        let endpoint = socket.to_string_lossy().into_owned();
        always.push(Named {
            server: Server {
                label: HERE.to_owned(),
                endpoints: vec![endpoint.clone()],
                always: true,
            },
            source: HostSource::Here,
            key: endpoint,
        });
    }
    always.extend(hosts);
    let status = tailnet_status();
    let tailnet = status.as_ref().map(sc_rex::tailnet::servers);
    let servers = probe::servers(
        always.iter().map(|n| n.server.clone()).collect(),
        tailnet.clone().unwrap_or_default(),
    );
    // Without a word from Tailscale, what is known of its devices stays.
    if tailnet.is_some() {
        let endpoints = servers.iter().flat_map(|s| &s.endpoints);
        lock(memory).retain(endpoints.map(String::as_str));
    }

    let (tx, rx) = channel();
    let mut asked: Vec<Asked> = Vec::new();
    let mut out_on: Vec<(usize, Vec<String>, bool)> = Vec::new();
    for server in servers {
        let i = asked.len();
        let named = always.iter().find(|n| n.server == server).cloned();
        let named = named.unwrap_or_else(|| Named {
            key: server.endpoints.first().cloned().unwrap_or_default(),
            source: HostSource::Tailnet,
            server: server.clone(),
        });
        let (endpoints, known, last) = {
            let memory = lock(memory);
            let now = Instant::now();
            let endpoints = memory.endpoints(&server, now);
            let known = server.endpoints.iter().any(|e| memory.is_server(e, now));
            let other = server
                .endpoints
                .iter()
                .any(|e| memory.last(e) == Some(&Answer::Other));
            (endpoints, known, other)
        };
        let mut entry = Asked {
            named,
            known,
            reach: Reach::Asking,
            endpoint: None,
        };
        if endpoints.is_empty() {
            entry.reach = if last { Reach::NoServer } else { Reach::Silent };
            asked.push(entry);
            continue;
        }
        let first = server.always || known;
        let (tx, memory, ask_at) = (tx.clone(), memory.clone(), endpoints.clone());
        let spawned = std::thread::Builder::new()
            .name("rex-ask".into())
            .spawn(move || {
                let _ = tx.send((i, ask(&server.label, &ask_at, &memory)));
            });
        match spawned {
            Ok(_) => out_on.push((i, endpoints, first)),
            Err(e) => {
                warn!(%e, "cannot ask a Rex server");
                entry.reach = Reach::Silent;
            }
        }
        asked.push(entry);
    }
    drop(tx);

    let send = |answers: &[(usize, Vec<Found>)], asked: &[Asked]| {
        out(Answers {
            sessions: merge(answers),
            hosts: asked.iter().filter_map(Asked::reached).collect(),
        });
    };
    let deadline = Instant::now() + ANSWER;
    let mut answers: Vec<(usize, Vec<Found>)> = Vec::new();
    let mut here_pending = local.is_some() && out_on.iter().any(|(i, _, _)| *i == 0);
    while answers.len() < out_on.len() {
        let wait = deadline.saturating_duration_since(Instant::now());
        let Ok((i, (sessions, answer))) = rx.recv_timeout(wait) else {
            break;
        };
        let first = out_on.iter().any(|(at, _, first)| *at == i && *first);
        here_pending &= !(local.is_some() && i == 0);
        (asked[i].reach, asked[i].endpoint) = reach_of(answer);
        answers.push((i, sessions));
        if first && !here_pending && answers.len() < out_on.len() {
            send(&answers, &asked);
        }
    }
    let mut memory = lock(memory);
    for (i, endpoints, _) in &out_on {
        if !answers.iter().any(|(answered, _)| answered == i) {
            asked[*i].reach = Reach::Silent;
            for endpoint in endpoints {
                memory.silent(endpoint, start, Instant::now());
            }
        }
    }
    drop(memory);
    send(&answers, &asked);
}

/// Tells the host list of the server at `endpoint`, and again each time the
/// server says it changed, until the connection fails.
fn follow_hosts(
    endpoint: &str,
    told: &calloop::channel::Sender<RexNews>,
) -> Result<(), sc_rex::Error> {
    let mut control = dial(endpoint)?;
    let mut hash = None;
    loop {
        if hash.is_none() {
            let (listed, new) = hosts::list(&mut control)?;
            hash = Some(new);
            let _ = told.send(RexNews::Hosts(HostsTold::Listed(listed)));
            control
                .get_ref()
                .set_timeout(None)
                .map_err(sc_rex::Error::Io)?;
        }
        if let Some(Incoming::Event { payload, .. }) = control.poll()? {
            if hosts::changed(&payload).is_some_and(|new| Some(new) != hash.as_deref()) {
                hash = None;
                let link = control.get_ref();
                link.set_timeout(Some(TIMEOUT)).map_err(sc_rex::Error::Io)?;
            }
        }
    }
}

impl Rex {
    /// Takes the server's list: a host no longer in it is not known any more,
    /// nor is a tailnet machine that is now a listed host.
    fn set_listed(&mut self, listed: &[Listed]) {
        let named = listed.iter().map(|host| Named {
            server: host.server(),
            source: HostSource::Listed(host.source.clone()),
            key: host.id.clone(),
        });
        self.hosts = named.collect();
        let listed = |r: &Reached| self.hosts.iter().any(|n| n.key == r.host.key);
        let at = |r: &Reached| {
            self.hosts
                .iter()
                .any(|n| names(&n.server).any(|name| r.host.names.contains(&name)))
        };
        self.reached.retain(|r| match r.host.source {
            HostSource::Here => true,
            HostSource::Tailnet => !at(r),
            HostSource::Listed(_) => listed(r),
        });
    }
}

impl State {
    /// Asks every server again, unless a search is already out.
    pub(crate) fn rex_search(&mut self) {
        let out = |(_, since): &(_, Instant)| since.elapsed() < GIVE_UP;
        if self.rex.search.as_ref().is_some_and(out) {
            return;
        }
        self.rex.search_again = false;
        let (id, tx) = (self.rex.number(), self.rex.news.tell.clone());
        let (hosts, memory) = (self.rex.hosts.clone(), self.rex.memory.clone());
        let spawned = std::thread::Builder::new()
            .name("rex-search".into())
            .spawn(move || {
                let tell = |answers| {
                    drop(tx.send(RexNews::Answers {
                        search: id,
                        answers,
                    }))
                };
                search(hosts, &memory, &tell);
                let _ = tx.send(RexNews::Searched(id));
            });
        match spawned {
            Ok(_) => self.rex.search = Some((id, Instant::now())),
            Err(e) => warn!(%e, "cannot start the Rex search"),
        }
    }

    /// Follows this machine's server's hosts, from the first turn on.
    pub(crate) fn rex_follow_hosts(&mut self) {
        if std::mem::replace(&mut self.rex.hosts_followed, true) {
            return;
        }
        let tell = self.rex.news.tell.clone();
        if let Some(socket) = sc_rex::local_socket() {
            let endpoint = socket.to_string_lossy().into_owned();
            let follow = move || loop {
                let e = follow_hosts(&endpoint, &tell);
                debug!(?e, "no host list from this machine's Rex server");
                std::thread::sleep(HOSTS_RETRY);
            };
            if let Err(e) = std::thread::Builder::new()
                .name("rex-hosts".into())
                .spawn(follow)
            {
                warn!(%e, "cannot follow the Rex hosts");
            }
        }
    }

    /// Takes what the threads following or changing the host list told.
    pub(crate) fn rex_hosts_told(&mut self, told: HostsTold) {
        match told {
            HostsTold::Listed(listed) => {
                self.rex.set_listed(&listed);
                if self.omnibar.open || self.rex.search.is_some() {
                    self.rex.search_again = true;
                    self.rex_search();
                }
            }
            HostsTold::Added(id) => self.rex.added = Some(id),
            HostsTold::Failed(why) => {
                warn!(why, "this machine's Rex server did not change its hosts");
                self.say("rex", Said::News(why));
            }
        }
        let hosts = self.rex_hosts();
        let added = self
            .rex
            .added
            .take_if(|id| hosts.iter().any(|h| h.key == *id));
        if let Some(id) = added.filter(|_| self.omnibar.open) {
            self.omnibar.model.set_hosts(hosts);
            self.omnibar.model.added(&id);
        }
        self.needs_render = true;
    }

    /// Runs `ask` on a thread, with a connection to this machine's server.
    /// `Err` when there is none to ask; what `ask` fails with is said.
    fn rex_ask_hosts(
        &mut self,
        what: String,
        ask: impl FnOnce(&mut Control<sc_rex::Link>) -> Result<Option<HostsTold>, sc_rex::Error>
            + Send
            + 'static,
    ) -> Result<(), String> {
        let none = "no Rex server on this machine keeps hosts";
        if !self.rex.hosts_followed {
            return Err(none.into());
        }
        let endpoint = sc_rex::local_socket().ok_or(none)?;
        let tell = self.rex.news.tell.clone();
        let asked = move || {
            let told = dial(&endpoint.to_string_lossy()).and_then(|mut control| {
                let told = ask(&mut control);
                control.close();
                told
            });
            let told = told.unwrap_or_else(|e| Some(HostsTold::Failed(format!("{what} · {e}"))));
            if let Some(told) = told {
                let _ = tell.send(RexNews::Hosts(told));
            }
        };
        let spawned = std::thread::Builder::new()
            .name("rex-hosts-ask".into())
            .spawn(asked);
        spawned.map(|_| ()).map_err(|e| e.to_string())
    }

    /// The sessions the last search found, and the ones attached here
    /// whatever it found: a machine that went away since is still in the
    /// stack. Each attached one with its workspace.
    pub(crate) fn rex_sessions(&self) -> Vec<Session> {
        let places = self.rex_rows();
        let found = self.rex.found.iter().map(|f| f.session.clone());
        let unfound = self.rex.attached.iter().filter(|(id, _)| {
            let known = |f: &Found| f.session.id == **id;
            !self.rex.found.iter().any(known)
        });
        let unfound = unfound.map(|(id, session)| Session {
            id: id.clone(),
            name: session.name.clone(),
            host: session.host.clone(),
            blocks: session.blocks.len(),
            attached: true,
            workspace: None,
        });
        let mut sessions: Vec<Session> = found.chain(unfound).collect();
        for s in &mut sessions {
            s.attached = self.rex_open().any(|(session, _)| *session == s.id);
            if self.rex.attached.contains_key(&s.id) {
                s.workspace = places.get(s.id.as_str()).copied();
            }
        }
        sessions
    }

    /// The Rex servers to start a session on: those the last search reached
    /// or knew of, and the listed ones it has not asked yet.
    pub(crate) fn rex_hosts(&self) -> Vec<Host> {
        let mut hosts: Vec<Host> = self.rex.reached.iter().map(|r| r.host.clone()).collect();
        for named in &self.rex.hosts {
            if hosts.iter().any(|h| h.key == named.key) {
                continue;
            }
            hosts.push(Host {
                key: named.key.clone(),
                label: named.server.label.clone(),
                names: names(&named.server).collect(),
                source: named.source.clone(),
                reach: Reach::Asking,
            });
        }
        hosts
    }

    /// Adds the server `entry` names to this machine's server's host list.
    pub(crate) fn rex_add_host(&mut self, entry: &str) -> Result<(), String> {
        let entry = entry.trim().to_owned();
        if probe::configured(&entry).is_none() {
            return Err(format!("{entry} is not a Rex server's address"));
        }
        if let Some(h) = self.rex_hosts().iter().find(|h| h.is(&entry)) {
            return Err(format!("{} is known already", h.machine()));
        }
        self.rex_ask_hosts(format!("{entry} was not added"), move |control| {
            Ok(Some(HostsTold::Added(hosts::put(control, &entry)?.id)))
        })
    }

    /// Removes the host `entry` names from this machine's server's host list.
    pub(crate) fn rex_forget_host(&mut self, entry: &str) -> Result<(), String> {
        let hosts = self.rex_hosts();
        let host = forgettable(&hosts, entry.trim())?;
        let id = host.key.clone();
        self.rex_ask_hosts(
            format!("{} was not forgotten", host.label),
            move |control| hosts::remove(control, &id).map(|()| None),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_rex::view::Kind;
    use serde_json::json;

    #[test]
    fn a_session_s_view_is_found_only_with_a_terminal() {
        let view = json!({"label": "work", "windows": []});
        assert!(found(HERE, "/run/rex.sock", "session:a", &view).is_none());
    }

    #[test]
    fn a_session_of_one_page_is_found() {
        let page = json!({"block_id": "block:p", "label": "page",
            "creator_name": "com.fjordxy.web", "flavor": "com.fjordxy.web.page"});
        let files = json!({"block_id": "block:f", "creator_name": "com.superlogical.fs"});
        let layer = json!({"layout": {"block_id": "block:p"}, "blocks": [page, files]});
        let view = json!({"label": "read", "windows": [{"layers": [layer]}]});
        let found = found(HERE, "/run/rex.sock", "session:a", &view).unwrap();
        assert_eq!(found.session.blocks, 1);
        assert_eq!(found.blocks[0].kind, Kind::Web);
    }

    #[test]
    fn a_tailnet_machine_is_listed_only_once_it_answered_as_a_server() {
        let asked = |source: HostSource, known, answer: Option<Result<String, Answer>>| {
            let server = probe::configured("fox.x.ts.net:7297").unwrap();
            let (reach, endpoint) = answer.map_or((Reach::Asking, None), reach_of);
            Asked {
                named: Named {
                    key: "fox.x.ts.net:7297".into(),
                    source,
                    server,
                },
                known,
                reach,
                endpoint,
            }
            .reached()
            .map(|r| (r.host.reach, r.endpoint))
        };
        let tailnet = || HostSource::Tailnet;
        let silent = || Some(Err(Answer::Silent));
        assert_eq!(asked(tailnet(), false, None), None);
        assert_eq!(asked(tailnet(), false, silent()), None);
        assert_eq!(asked(tailnet(), false, Some(Err(Answer::Other))), None);
        assert_eq!(
            asked(tailnet(), true, silent()),
            Some((Reach::Silent, None))
        );
        let fox = "https://fox.x.ts.net:7297".to_string();
        assert_eq!(
            asked(tailnet(), false, Some(Ok(fox.clone()))),
            Some((Reach::Answering, Some(fox)))
        );
        let no = Some(Err(Answer::Refused("no account".into())));
        assert_eq!(
            asked(tailnet(), false, no),
            Some((Reach::Refused("no account".into()), None))
        );
        assert_eq!(
            asked(HostSource::Listed(None), false, silent()),
            Some((Reach::Silent, None))
        );
    }

    pub(crate) fn host(label: &str, source: HostSource) -> Reached {
        let name = format!("{label}.x.ts.net");
        Reached {
            host: Host {
                key: format!("host:{label}"),
                label: label.into(),
                names: vec![name.clone()],
                source,
                reach: Reach::Answering,
            },
            endpoint: Some(format!("https://{name}")),
        }
    }

    #[test]
    fn the_server_s_list_replaces_the_hosts_known_from_it() {
        let listed = |label: &str, source: Option<&str>| Listed {
            id: format!("host:{label}"),
            label: label.into(),
            endpoints: vec![format!("{label}.x.ts.net")],
            source: source.map(str::to_owned),
        };
        let mut rex = Rex {
            reached: vec![
                host("here", HostSource::Here),
                host("fox", HostSource::Listed(None)),
                host("gone", HostSource::Listed(None)),
                host("mtop", HostSource::Tailnet),
                host("box", HostSource::Tailnet),
            ],
            ..Default::default()
        };
        rex.set_listed(&[listed("fox", None), listed("mtop", Some("init.lua:4"))]);
        let keys: Vec<&str> = rex.hosts.iter().map(|n| n.key.as_str()).collect();
        assert_eq!(keys, ["host:fox", "host:mtop"]);
        assert_eq!(
            rex.hosts[1].source,
            HostSource::Listed(Some("init.lua:4".into()))
        );
        assert_eq!(
            rex.hosts[1].server.endpoints,
            ["https://mtop.x.ts.net", "https://mtop.x.ts.net:7297"]
        );
        let left: Vec<&str> = rex.reached.iter().map(|r| r.host.label.as_str()).collect();
        assert_eq!(left, ["here", "fox", "box"]);
    }

    #[test]
    fn only_a_host_a_client_put_in_the_list_is_forgotten() {
        let declared = HostSource::Listed(Some("init.lua:4".into()));
        let hosts = [
            host("fox", HostSource::Listed(None)).host,
            host("mtop", declared).host,
            host("box", HostSource::Tailnet).host,
        ];
        let key = |entry: &str| forgettable(&hosts, entry).map(|h| h.key.as_str());
        assert_eq!(key("host:fox"), Ok("host:fox"));
        assert_eq!(key("fox"), Ok("host:fox"));
        assert_eq!(key("fox.x.ts.net:7297"), Ok("host:fox"));
        assert_eq!(
            key("mtop"),
            Err("mtop is declared in the Rex server's init.lua:4".into())
        );
        assert_eq!(key("box"), Err("box is not in the host list".into()));
    }
}
