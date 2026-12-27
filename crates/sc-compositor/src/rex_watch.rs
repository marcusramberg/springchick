//! A thread per attached server ([`watch_server`]) reads its sessions once
//! and then takes the server's events, and ends a session.

use std::collections::VecDeque;
use std::error::Error;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{channel, Receiver, SendError, Sender, TryRecvError};
use std::time::{Duration, Instant};

use sc_rex::link;
use sc_rex::proto::Incoming;
use sc_rex::sessions::{self, Arrange};
use sc_rex::verbs::{self, Went};
use sc_rex::watch::{Effect as Call, Input, Seen};
use sc_rex::Control;
use serde_json::Value;
use tracing::{debug, info, warn};

use crate::rex::*;
use crate::rex_blocks::*;

/// For each call a watch makes.
const WATCH_TIMEOUT: Duration = Duration::from_secs(2);

/// What the compositor sends its watch thread.
pub(crate) enum Ask {
    /// What the sessions ask of their server.
    Session(sessions::Ask),
    /// A new shell block in the session: made on the watch's connection,
    /// which is already attached and spared the dial-and-handshake a fresh
    /// one costs. With an app, the block runs it.
    NewBlock(String, Option<App>),
    /// None is made after `until`: its asker was told then that there is none.
    NewPage {
        ask: u64,
        session: String,
        url: String,
        until: Instant,
    },
}

/// What a watch tells. A failure comes as the words to say.
pub(crate) enum Told {
    /// The server answered a beat, this fast.
    Heard(Duration),
    /// The followed sessions: on each beat, and when an event changed them.
    Seen(Seen),
    /// The session asked to end.
    Ended(String, Result<(), String>),
    /// The session had no window left, and the watch ended it.
    Emptied(String),
    /// The label asked for the session went to its server, or failed to.
    Labelled(String),
    /// Where the block asked to move went, or why it stayed.
    Moved(String, Result<Went, String>),
    /// The blocks asked for in a session, or why none came.
    /// With the id of the app the block was for.
    Made(Made, Option<String>),
    Paged {
        ask: u64,
        made: Made,
    },
}

/// A watch's end of the channel.
struct Teller {
    pub(crate) news: calloop::channel::Sender<RexNews>,
    pub(crate) endpoint: String,
    pub(crate) watch: u64,
}

impl Teller {
    pub(crate) fn tell(&self, told: Told) {
        let _ = self.news.send(RexNews::Watch {
            endpoint: self.endpoint.clone(),
            watch: self.watch,
            told,
        });
    }
}

/// What a watch thread is asked. A byte on `wake` has it look.
pub(crate) struct Asks {
    pub(crate) asks: Sender<Ask>,
    wake: UnixStream,
}

impl Asks {
    pub(crate) fn send(&self, ask: Ask) -> Result<(), SendError<Ask>> {
        self.asks.send(ask)?;
        let _ = (&self.wake).write(&[0]);
        Ok(())
    }
}

/// The thread following one server's sessions attached from here.
pub(crate) struct Watch {
    /// The sessions to follow, and anything else. Dropped, the thread ends.
    pub(crate) ask: Asks,
    /// What it tells is marked with; a watch before it may still be telling.
    pub(crate) id: u64,
}

/// What making a block came to: the session and the new blocks' ids.
pub(crate) type Made = Result<(String, Vec<String>), String>;

type Failure = Box<dyn Error + Send + Sync>;

/// A connection that can ask about every session and is sent their events,
/// and the sessions there with the `seq` they were listed at. `token`
/// continues the client of a connection that dropped.
pub(crate) fn join(
    endpoint: &str,
    token: Option<&str>,
) -> Result<(Control<sc_rex::Link>, Value, u64), Failure> {
    let link = sc_rex::connect(endpoint)?;
    link.set_timeout(Some(WATCH_TIMEOUT))?;
    let mut control = Control::open(link, "springchick", token)?;
    let (list, seq) = verbs::watch_all(&mut control)?;
    Ok((control, list, seq))
}

/// A server a watch has joined, and what it knows of the sessions there.
struct Joined {
    pub(crate) control: Control<sc_rex::Link>,
    /// The connection's socket, to wait on.
    pub(crate) socket: OwnedFd,
    /// How the server knows us, as the last beat told.
    me: Value,
    pub(crate) sessions: sc_rex::watch::Server,
    /// The calls the sessions asked for, not yet made.
    calls: VecDeque<Call>,
    pub(crate) told: Option<Seen>,
}

impl Joined {
    pub(crate) fn take(&mut self, input: Input, now: Instant) {
        for effect in self.sessions.transition(input, now) {
            if !self.calls.contains(&effect) {
                self.calls.push_back(effect);
            }
        }
    }

    /// The beat: whether the server answers, and how fast.
    fn ping(&mut self) -> Result<Duration, sc_rex::Error> {
        let start = Instant::now();
        self.me = verbs::whoami(&mut self.control)?;
        Ok(start.elapsed())
    }

    /// Takes the events that have come, without waiting for more.
    fn drain(&mut self) -> Result<(), sc_rex::Error> {
        let link = self.control.get_ref();
        link.set_nonblocking(true).map_err(sc_rex::Error::Io)?;
        let now = Instant::now();
        let end = loop {
            match self.control.poll() {
                Ok(Some(Incoming::Event { seq, payload })) => {
                    let event = &payload;
                    self.take(Input::Event { seq, event }, now);
                }
                Ok(Some(_)) => {}
                Ok(None) => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        let link = self.control.get_ref();
        link.set_nonblocking(false).map_err(sc_rex::Error::Io)?;
        end
    }

    pub(crate) fn make(&mut self, call: Call, told: &Teller) -> Result<bool, sc_rex::Error> {
        let now = Instant::now();
        match call {
            Call::List => {
                let (list, seq) = verbs::list(&mut self.control)?;
                self.take(Input::Listed { list: &list, seq }, now);
            }
            Call::View(id) => {
                let id = id.as_str();
                match verbs::view(&mut self.control, id) {
                    Ok((view, seq)) => {
                        let view = &view;
                        self.take(Input::Viewed { id, view, seq }, now);
                    }
                    Err(e) if verbs::gone(&e) => self.take(Input::Gone(id), now),
                    Err(sc_rex::Error::Rpc(_)) => self.take(Input::Unread(id), now),
                    Err(e) => return Err(e),
                }
            }
            Call::Clients(id) => {
                let id = id.as_str();
                let ours = [crate::term_link::NAME, sc_rex::page::PROGRAM];
                let (others, seq) = match verbs::clients(&mut self.control, id) {
                    Ok((clients, seq)) => (link::others(&clients, &self.me, &ours), seq),
                    Err(e) if verbs::gone(&e) => {
                        self.take(Input::Gone(id), now);
                        return Ok(true);
                    }
                    // The server answered, and the session is there.
                    Err(sc_rex::Error::Rpc(_)) => (Vec::new(), 0),
                    Err(e) => return Err(e),
                };
                self.take(Input::Clients { id, others, seq }, now);
            }
            Call::Ports { session, block } => {
                let Some(ports) = verbs::ports(&mut self.control, &session, &block)? else {
                    debug!(block, "the Rex server did not list a block's ports in time");
                    return Ok(false);
                };
                let block = block.as_str();
                self.take(Input::Ports { block, ports }, now);
            }
            Call::End(id) => match verbs::end(&mut self.control, &id) {
                Ok(()) => {
                    info!(id, "ended a Rex session with no window left");
                    self.take(Input::Ended(&id), now);
                    told.tell(Told::Emptied(id));
                }
                Err(e @ sc_rex::Error::Rpc(_)) => {
                    if verbs::gone(&e) {
                        self.take(Input::Gone(&id), now);
                    }
                    if let sc_rex::Error::Rpc(e) = e {
                        debug!(%e.message, id, "an empty Rex session did not end");
                    }
                }
                Err(e) => return Err(e),
            },
        }
        Ok(true)
    }

    /// Stops once the server let a call's time run out: the beat is due by then,
    /// and its ping tells a slow server from one that is gone.
    fn settle(&mut self, told: &Teller) -> Result<(), sc_rex::Error> {
        loop {
            self.drain()?;
            let Some(call) = Call::next(&mut self.calls) else {
                return Ok(());
            };
            if !self.make(call, told)? {
                return Ok(());
            }
        }
    }

    /// Tells the sessions when they changed, or `again`.
    pub(crate) fn tell(&mut self, told: &Teller, again: bool) {
        let seen = self.sessions.seen();
        if again || self.told.as_ref() != Some(&seen) {
            self.told = Some(seen.clone());
            told.tell(Told::Seen(seen));
        }
    }
}

/// Sleeps until `until`, or until the server or the compositor says something.
pub(crate) fn wait(socket: Option<&OwnedFd>, wake: Option<&UnixStream>, until: Instant) {
    use rustix::event::{poll, PollFd, PollFlags, Timespec};
    let mut fds: Vec<PollFd> = Vec::new();
    fds.extend(socket.map(|fd| PollFd::new(fd, PollFlags::IN)));
    fds.extend(wake.map(|fd| PollFd::new(fd, PollFlags::IN)));
    let left = until.saturating_duration_since(Instant::now());
    let timeout = Timespec {
        tv_sec: left.as_secs() as i64,
        tv_nsec: left.subsec_nanos().into(),
    };
    let _ = poll(&mut fds, Some(&timeout));
}

/// Why a watch could not do what it was asked, as it is said.
pub(crate) fn why(e: sc_rex::Error) -> String {
    match e {
        sc_rex::Error::Rpc(e) if e.code == "not_found" => "Rex no longer holds it".to_owned(),
        sc_rex::Error::Rpc(e) => e.message,
        _ => "its machine is not answering".to_owned(),
    }
}

/// Follows `asked`'s latest sessions on `endpoint`: reads them on joining,
/// then takes the server's events as they come, and every [`link::BEAT`]
/// asks whether it still answers. Ends a session with no window for a beat
/// ([`sc_rex::watch`]), and runs what else is asked. Lasts until `asked` is
/// dropped and the sessions it followed last have a window, or ended. A
/// silent server is rejoined on the next beat. What it tells goes out in the
/// order it came about.
fn watch_server(endpoint: &str, asked: Receiver<Ask>, wake: UnixStream, told: Teller) {
    use sessions::Ask as Asked;
    let mut sessions: Vec<String> = Vec::new();
    let mut server: Option<Joined> = None;
    let mut token: Option<String> = None;
    let mut beat = Instant::now();
    let mut closing = false;
    loop {
        let mut woken = [0; 64];
        while matches!((&wake).read(&mut woken), Ok(n) if n > 0) {}
        loop {
            let ask = match asked.try_recv() {
                Ok(ask) => ask,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // Their last window may have just gone.
                    if !closing {
                        closing = true;
                        sessions.clear();
                        if let Some(joined) = &mut server {
                            joined.take(Input::Watch(&[]), Instant::now());
                        }
                    }
                    break;
                }
            };
            let now = Instant::now();
            let away = || sc_rex::Error::Io(std::io::ErrorKind::NotConnected.into());
            // An RPC error is the server answering; anything else is the
            // connection, which the next beat rejoins.
            let mut dead = false;
            let answer = match ask {
                Ask::Session(Asked::Follow(latest)) => {
                    sessions = latest;
                    if let Some(joined) = &mut server {
                        joined.take(Input::Watch(&sessions), now);
                    }
                    None
                }
                Ask::NewBlock(session, app) => {
                    let id = app.as_ref().map(|app| app.id.clone());
                    let made = match &mut server {
                        None => Err("the server is not answering".to_string()),
                        Some(joined) => {
                            let block = shell_block(endpoint, app.as_ref());
                            verbs::new_window(&mut joined.control, &session, block).map_err(|e| {
                                dead = !matches!(e, sc_rex::Error::Rpc(_));
                                e.to_string()
                            })
                        }
                    };
                    Some(Told::Made(made.map(|blocks| (session, blocks)), id))
                }
                Ask::NewPage {
                    ask,
                    session,
                    url,
                    until,
                } => {
                    let made = match server.as_mut().filter(|_| now < until) {
                        None => Err("the Rex server is not answering".to_string()),
                        Some(joined) => {
                            let block = sc_rex::page::block(&url);
                            let made = verbs::new_window(&mut joined.control, &session, block);
                            let made = made.map_err(|e| {
                                dead = !matches!(e, sc_rex::Error::Rpc(_));
                                sc_rex::page::refused(&e)
                            });
                            let none = || "the Rex server made no block".to_string();
                            made.and_then(|blocks| match blocks.is_empty() {
                                true => Err(none()),
                                false => Ok(blocks),
                            })
                        }
                    };
                    let made = made.map(|blocks| (session, blocks));
                    Some(Told::Paged { ask, made })
                }
                Ask::Session(Asked::Label { session, label }) => {
                    if let Some(joined) = &mut server {
                        if let Err(e) = verbs::set_label(&mut joined.control, &session, &label) {
                            debug!(%e, session, "the Rex server would not take the label");
                        }
                    }
                    Some(Told::Labelled(session))
                }
                Ask::Session(Asked::Move { session, block, to }) => {
                    let went = match &mut server {
                        Some(joined) => {
                            verbs::move_block(&mut joined.control, &session, &block, to.as_deref())
                        }
                        None => Err(away()),
                    };
                    if let Ok(Went { left: Some(e), .. }) = &went {
                        debug!(%e, session, "the Rex session a block left was not read or ended");
                    }
                    match (&went, &mut server) {
                        (Ok(went), Some(joined)) if went.ended => {
                            sessions.retain(|s| *s != session);
                            joined.take(Input::Ended(&session), now);
                        }
                        (Err(sc_rex::Error::Rpc(_) | sc_rex::Error::Protocol(_)), _) => {}
                        (Err(_), _) => dead = true,
                        _ => {}
                    }
                    Some(Told::Moved(block, went.map_err(|e| e.to_string())))
                }
                Ask::Session(Asked::Arrange { session, how }) => {
                    if let Some(joined) = &mut server {
                        let control = &mut joined.control;
                        let done = match &how {
                            Arrange::Under { block, above } => {
                                verbs::stack_under(control, &session, block, above)
                            }
                            Arrange::Out(block) => verbs::own_window(control, &session, block),
                            Arrange::Swap { block, other } => {
                                verbs::swap_blocks(control, &session, block, other)
                            }
                            Arrange::Order(blocks) => {
                                verbs::order_windows(control, &session, blocks)
                            }
                        };
                        // The arrangement here stands; the server's is what
                        // comes back on the next start.
                        if let Err(e) = done {
                            dead = !matches!(e, sc_rex::Error::Rpc(_) | sc_rex::Error::Protocol(_));
                            debug!(%e, session, ?how, "the Rex server would not arrange the block");
                        }
                    }
                    None
                }
                Ask::Session(Asked::End(id)) => {
                    let ended = match &mut server {
                        Some(joined) => verbs::end(&mut joined.control, &id),
                        None => Err(away()),
                    };
                    if let (Ok(()), Some(joined)) = (&ended, &mut server) {
                        sessions.retain(|s| *s != id);
                        joined.take(Input::Ended(&id), now);
                    }
                    Some(Told::Ended(id, ended.map_err(why)))
                }
            };
            if let Some(answer) = answer {
                told.tell(answer);
            }
            if dead && server.take().is_some() {
                debug!(endpoint, "the Rex server stopped answering");
            }
        }
        if closing && server.is_none() {
            break;
        }
        let now = Instant::now();
        let due = now >= beat;
        if due {
            beat = now + link::BEAT;
        }
        if due && server.is_none() {
            let joined = join(endpoint, token.as_deref())
                .map_err(|e| debug!(%e, endpoint, "the Rex server is not answering"));
            server = joined.ok().and_then(|(control, list, seq)| {
                let socket = control.get_ref().fd().ok()?;
                let fresh = control.welcome["client"]["reconnect_token"].as_str();
                token = fresh.map(str::to_owned).or(token.take());
                let mut joined = Joined {
                    control,
                    socket,
                    me: Value::Null,
                    sessions: Default::default(),
                    calls: VecDeque::new(),
                    told: None,
                };
                joined.take(Input::Watch(&sessions), now);
                joined.take(Input::Listed { list: &list, seq }, now);
                Some(joined)
            });
        }
        if let Some(joined) = &mut server {
            let heard = if due {
                joined.ping().map(Some)
            } else {
                Ok(None)
            };
            let settled = heard.and_then(|rtt| {
                if let Some(rtt) = rtt {
                    told.tell(Told::Heard(rtt));
                }
                joined.take(Input::Tick, Instant::now());
                joined.settle(&told)
            });
            match settled {
                Ok(()) => joined.tell(&told, due),
                Err(e) => {
                    debug!(%e, endpoint, "the Rex server stopped answering");
                    server = None;
                }
            }
        }
        let next = server.as_ref().and_then(|joined| joined.sessions.next());
        if closing && next.is_none() {
            break;
        }
        let socket = server.as_ref().map(|joined| &joined.socket);
        let until = next.map_or(beat, |next| next.min(beat));
        wait(socket, (!closing).then_some(&wake), until);
    }
    if let Some(joined) = server {
        joined.control.close();
    }
}

pub(crate) fn watch(
    endpoint: &str,
    id: u64,
    news: calloop::channel::Sender<RexNews>,
) -> Option<Watch> {
    let (asks, asked) = channel();
    let told = Teller {
        news,
        endpoint: endpoint.to_owned(),
        watch: id,
    };
    let server = endpoint.to_owned();
    let wake = UnixStream::pair().and_then(|(ours, theirs)| {
        ours.set_nonblocking(true)?;
        theirs.set_nonblocking(true)?;
        Ok((ours, theirs))
    });
    let (wake, woken) = wake
        .map_err(|e| warn!(%e, endpoint, "cannot start the Rex watch"))
        .ok()?;
    std::thread::Builder::new()
        .name("rex-watch".into())
        .spawn(move || watch_server(&server, asked, woken, told))
        .map_err(|e| warn!(%e, endpoint, "cannot start the Rex watch"))
        .ok()?;
    Some(Watch {
        ask: Asks { asks, wake },
        id,
    })
}

pub(crate) fn clock() -> String {
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&now, &mut tm) };
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}
