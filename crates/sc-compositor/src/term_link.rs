//! Rex blocks shown by termxy, one process for all their windows. It
//! listens on `term.sock`, and is told the whole list of blocks to show
//! each time that changes. Its windows say which block they are by their
//! tag.
//!
//! It reports every window it closes on purpose. One that goes without a
//! word went with a crash, and stays on the list: connecting to the socket
//! starts termxy again, and the list brings its windows back.
//!
//! A termxy that can't be reached, or that goes or hangs without showing a
//! window, is left alone twice as long each time, and the user is told.
//! Until a window comes the terminal key opens a plain terminal.

use crate::provenance::Origin;
use std::collections::{HashMap, HashSet};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use sc_rex::place::Shown;
use sc_rex::term_sock::{Block, Call, Event};
use sc_rex::view::Kind;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::compositor::with_states;
use smithay::wayland::xdg_toplevel_tag::XdgToplevelTagSurfaceData;
use tracing::{info, warn};

use crate::notices::Said;
use crate::opening::{Asked, Opening};
use crate::state::State;
use crate::ui_state::ToplevelId;

/// What its Rex clients are called.
pub(crate) const NAME: &str = "termxy";
const TAG: &str = "rex:";

/// How long it is left alone the first time it isn't there, and at most.
const RETRY: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(60);
/// A window that takes longer isn't coming. It maps before its server
/// answers, so a slow machine is no reason.
const LATE: Duration = Duration::from_secs(10);

/// A block whose window is on its way.
pub(crate) struct Coming {
    /// Session and block.
    pub block: (String, String),
    pub kind: Kind,
    pub opening: Opening,
    /// When it was asked for, or termxy last connected to.
    since: Instant,
}

impl Coming {
    pub(crate) fn new(block: (String, String), kind: Kind, opening: Opening) -> Coming {
        Coming {
            block,
            kind,
            opening,
            since: Instant::now(),
        }
    }
}

#[derive(Default)]
pub(crate) struct TermLink {
    stream: Option<UnixStream>,
    unread: Vec<u8>,
    pid: Option<i32>,
    sent: Option<Vec<Block>>,
    pub coming: Vec<Coming>,
    windows: HashSet<ToplevelId>,
    /// Blocks it said it closed, whose windows are still here.
    closed: HashSet<String>,
    /// Placeholders in which the person pressed to have the app open again.
    reopen: Vec<String>,
    /// The blocks in which they pressed a path, and that.
    open: Vec<(String, String)>,
    /// Whether a window has come since it was connected to.
    shown: bool,
    /// When it last wasn't there, and how long it is left alone: nothing
    /// once a window has come.
    away: Option<Instant>,
    wait: Duration,
    /// What the user is to be told.
    news: Vec<String>,
}

fn socket() -> Option<PathBuf> {
    sc_rex::term_sock::socket()
}

impl TermLink {
    fn connect(&mut self, now: Instant) {
        self.connect_to(socket(), now);
    }

    fn connect_to(&mut self, socket: Option<PathBuf>, now: Instant) {
        let left = |at| now.saturating_duration_since(at) < self.wait;
        if self.away.is_some_and(left) {
            return;
        }
        let stream = socket
            .ok_or_else(|| ErrorKind::NotFound.into())
            .and_then(UnixStream::connect);
        if let Err(e) = stream.and_then(|stream| self.take(stream, now)) {
            self.fail(now, &e.to_string());
        }
    }

    fn take(&mut self, stream: UnixStream, now: Instant) -> std::io::Result<()> {
        stream.set_nonblocking(true)?;
        self.hang_up();
        self.shown = false;
        self.stream = Some(stream);
        self.coming.iter_mut().for_each(|c| c.since = now);
        Ok(())
    }

    /// It isn't there, or showed nothing: the user is told the first time.
    fn fail(&mut self, now: Instant, why: &str) {
        warn!(why, "termxy isn't there");
        if self.wait.is_zero() {
            let text = "termxy isn't answering · Rex terminals wait for it, new ones are plain";
            self.news.push(text.to_owned());
        }
        self.wait = (self.wait * 2).clamp(RETRY, RETRY_MAX);
        self.away = Some(now);
        self.hang_up();
    }

    /// Whether it takes another block: not while it has yet to show one
    /// it was asked for since it last failed.
    fn there(&mut self, now: Instant) -> bool {
        if self.stream.is_none() {
            self.connect(now);
        }
        self.stream.is_some() && (self.shown || self.wait.is_zero() || self.coming.is_empty())
    }

    pub(crate) fn came(&mut self, id: ToplevelId) {
        self.windows.insert(id);
        (self.shown, self.away, self.wait) = (true, None, Duration::ZERO);
    }

    /// Tells it what to show when that has changed, of the sessions
    /// `endpoint` knows. What the user is to be told.
    fn poll<'a>(
        &mut self,
        now: Instant,
        shown: &HashMap<ToplevelId, Shown>,
        endpoint: impl Fn(&str) -> Option<&'a str>,
    ) -> Vec<String> {
        self.read();
        self.coming.retain(|c| endpoint(&c.block.0).is_some());
        let late = |c: &Coming| now.saturating_duration_since(c.since) > LATE;
        if self.stream.is_some() && self.coming.iter().any(late) {
            self.fail(now, "a window it was asked for didn't come");
        }
        if self.stream.is_none() && !self.coming.is_empty() {
            self.connect(now);
        }
        let list = self.list(shown, endpoint);
        if self.sent.is_some() || !list.is_empty() {
            self.send(list);
        }
        std::mem::take(&mut self.news)
    }

    fn hang_up(&mut self) {
        (self.stream, self.pid, self.sent) = (None, None, None);
        self.unread.clear();
    }

    fn read(&mut self) {
        let Some(stream) = &mut self.stream else {
            return;
        };
        let mut buffer = [0; 4096];
        let up = loop {
            match stream.read(&mut buffer) {
                Ok(0) => break false,
                Ok(n) => self.unread.extend_from_slice(&buffer[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break true,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => break false,
            }
        };
        while let Some(end) = self.unread.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.unread.drain(..=end).collect();
            if let Some(said) = Event::parse(&line) {
                self.on_said(said);
            }
        }
        if !up && self.shown {
            warn!("termxy went away");
            self.hang_up();
        } else if !up {
            self.fail(Instant::now(), "it went before it showed a window");
        }
    }

    fn on_said(&mut self, said: Event) {
        match said {
            Event::Hello { pid } => self.pid = pid.try_into().ok(),
            Event::Reopen { block } => self.reopen.push(block),
            Event::Open { block, path } => self.open.push((block, path)),
            Event::Closed { block, .. } => {
                self.coming.retain(|c| c.block.1 != block);
                self.closed.insert(block);
            }
            Event::Failed { block, message, .. } => {
                warn!(block, why = ?message, "termxy can't show a Rex block");
                self.news
                    .push(format!("termxy can't show a terminal · {message}"));
                self.coming.retain(|c| c.block.1 != block);
                self.closed.insert(block);
            }
        }
    }

    fn send(&mut self, list: Vec<Block>) {
        if self.sent.as_ref() == Some(&list) {
            return;
        }
        let Some(stream) = &mut self.stream else {
            return;
        };
        let call = Call::Blocks { blocks: list };
        let line = format!("{}\n", call.line());
        let Call::Blocks { blocks: list } = call;
        match stream.write_all(line.as_bytes()) {
            Ok(()) => self.sent = Some(list),
            // Half a line may have gone out.
            Err(e) => {
                warn!(%e, "cannot write to termxy");
                self.hang_up();
            }
        }
    }

    /// Window `id`, which showed `block`, closed. When termxy didn't say so
    /// it is on its way again, to come `front` if it was, on a new
    /// connection, which is sent the list whatever the last one was sent.
    pub(crate) fn went(&mut self, id: ToplevelId, block: Option<Shown>, front: bool) {
        if !self.windows.remove(&id) {
            return;
        }
        let Some(Shown {
            session,
            block,
            kind,
        }) = block
        else {
            return;
        };
        self.read();
        if self.closed.remove(&block) {
            return;
        }
        info!(block, "a termxy window went unasked, asking for it again");
        self.hang_up();
        let again = Asked {
            there: front,
            ..Asked::default()
        };
        let coming = Coming::new((session, block), kind, Opening::Asked(again));
        self.coming.push(coming);
    }

    // Every block is sent as visible: a window that isn't drawn gets no
    // frame callbacks, and termxy draws nothing without them.
    fn list<'a>(
        &self,
        shown: &HashMap<ToplevelId, Shown>,
        endpoint: impl Fn(&str) -> Option<&'a str>,
    ) -> Vec<Block> {
        let mut windows: Vec<&ToplevelId> = self.windows.iter().collect();
        windows.sort();
        let open = windows.into_iter().filter_map(|w| shown.get(w));
        let open = open.filter(|s| !self.closed.contains(&s.block));
        let open = open.map(|s| (&s.session, &s.block, &s.kind));
        let coming = self.coming.iter();
        let coming = coming.map(|c| (&c.block.0, &c.block.1, &c.kind));
        open.chain(coming)
            .filter_map(|(session, block, kind)| {
                Some(Block {
                    id: block.clone(),
                    session: session.clone(),
                    server: endpoint(session)?.to_owned(),
                    creator: kind.creator().to_owned(),
                    visible: true,
                })
            })
            .collect()
    }

    /// Whether a window of its own tagged `tag` shows a block that isn't on
    /// its way: the block was closed, or its session let go, since the list
    /// that named it.
    fn stray(&self, tag: &str) -> bool {
        tagged(tag).is_some_and(|block| !self.coming.iter().any(|c| c.block.1 == block))
    }

    fn take_coming(&mut self, block: &str) -> Option<Coming> {
        let at = self.coming.iter().position(|c| c.block.1 == block)?;
        Some(self.coming.remove(at))
    }
}

/// The block a tag names.
fn tagged(tag: &str) -> Option<&str> {
    tag.strip_prefix(TAG).filter(|block| !block.is_empty())
}

fn tag_of(surface: &WlSurface) -> Option<std::sync::Arc<str>> {
    with_states(surface, |states| {
        states.data_map.get::<XdgToplevelTagSurfaceData>()?.tag()
    })
}

impl State {
    /// Whether a window is one of termxy's, which is registered once its
    /// tag comes.
    pub(crate) fn is_from_term(&mut self, surface: &WlSurface) -> bool {
        self.rex.term.read();
        let pid = surface
            .client()
            .and_then(|c| c.get_credentials(&self.dh).ok())
            .map(|c| c.pid);
        pid.is_some() && pid == self.rex.term.pid
    }

    /// Whether a new window of termxy's is one to turn away
    /// ([`TermLink::stray`]): its block has, or will have, another window.
    pub(crate) fn is_stray_of_term(&self, surface: &WlSurface) -> bool {
        tag_of(surface).is_some_and(|tag| self.rex.term.stray(&tag))
    }

    /// The block a new window of termxy's shows.
    pub(crate) fn claim_coming(&mut self, surface: &WlSurface) -> Option<Coming> {
        if !self.is_from_term(surface) {
            return None;
        }
        let tag = tag_of(surface)?;
        let block = tagged(&tag)?;
        let coming = self.rex.term.take_coming(block)?;
        self.rex.term.closed.remove(block);
        Some(coming)
    }

    /// Whether termxy takes another block ([`TermLink::there`]).
    pub(crate) fn term_there(&mut self) -> bool {
        self.rex.term.there(Instant::now())
    }

    /// Tells termxy what to show when that has changed.
    pub(crate) fn poll_term(&mut self, now: Instant) {
        let mut term = std::mem::take(&mut self.rex.term);
        let news = term.poll(now, &self.rex_windows, |s| self.rex_endpoint(s));
        let reopen = std::mem::take(&mut term.reopen);
        let open = std::mem::take(&mut term.open);
        self.rex.term = term;
        for text in news {
            self.say("rex", Said::News(text));
        }
        for block in reopen {
            let mut shown = self.rex_windows.iter();
            let id = shown.find(|(_, s)| s.block == block).map(|(id, _)| *id);
            if let Some(id) = id.filter(|id| !self.reopen_app(*id)) {
                self.shake(id);
            }
        }
        for (block, path) in open {
            let mut shown = self.rex_windows.values();
            let session = shown.find(|s| s.block == block).map(|s| &s.session);
            let row = session.and_then(|s| self.workspaces.row_of_session(s));
            if row.is_some() {
                let opening = self.opening_by(Origin::Block(block), true);
                self.rex_file_or_say(&path, row, opening);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link() -> (TermLink, UnixStream) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        ours.set_nonblocking(true).unwrap();
        let term = TermLink {
            stream: Some(ours),
            ..TermLink::default()
        };
        (term, theirs)
    }

    /// A child that another test starts holds the socket too, for a moment.
    fn hang_up(theirs: UnixStream) {
        theirs.shutdown(std::net::Shutdown::Both).unwrap();
    }

    fn shows(id: &str) -> Shown {
        Shown {
            session: "session:1".to_owned(),
            block: id.to_owned(),
            kind: Kind::Terminal,
        }
    }

    fn coming(id: &str) -> Coming {
        let block = ("session:1".to_owned(), id.to_owned());
        Coming::new(block, Kind::Terminal, Opening::WithSession)
    }

    /// The blocks on their way, and how each is to open.
    fn on_their_way(term: &TermLink) -> Vec<(&str, Opening)> {
        let coming = term.coming.iter();
        let coming = coming.map(|c| (c.block.1.as_str(), c.opening.clone()));
        coming.collect()
    }

    fn again(there: bool) -> Opening {
        Opening::Asked(Asked {
            there,
            ..Asked::default()
        })
    }

    fn listed(id: &str) -> Block {
        Block {
            id: id.to_owned(),
            session: "session:1".to_owned(),
            server: "/s".to_owned(),
            creator: "com.superlogical.terminal".to_owned(),
            visible: true,
        }
    }

    #[test]
    fn it_says_who_it_is_and_what_it_closed() {
        let (mut term, mut theirs) = link();
        term.coming.push(coming("block:1"));
        theirs
            .write_all(b"{\"event\":\"hello\",\"pid\":42}\n{\"event\":\"closed\",\"block\":\"block:1\",\"why\":\"gone\"}\n{\"event\":\"fai")
            .unwrap();
        term.read();
        assert_eq!(term.pid, Some(42));
        assert!(term.closed.contains("block:1") && term.coming.is_empty());
        theirs
            .write_all(b"led\",\"block\":\"block:2\",\"why\":\"snapshot\"}\n")
            .unwrap();
        term.read();
        assert!(term.closed.contains("block:2"));
        hang_up(theirs);
        term.read();
        assert!(term.stream.is_none() && term.pid.is_none());
    }

    #[test]
    fn a_list_is_sent_once() {
        let (mut term, mut theirs) = link();
        term.send(vec![]);
        term.send(vec![]);
        term.send(vec![listed("block:1")]);
        drop(term);
        let mut all = String::new();
        theirs.read_to_string(&mut all).unwrap();
        assert_eq!(
            all,
            concat!(
                "{\"call\":\"blocks\",\"blocks\":[]}\n",
                "{\"call\":\"blocks\",\"blocks\":[{\"id\":\"block:1\",\"session\":\"session:1\",\"server\":\"/s\",\"creator\":\"com.superlogical.terminal\",\"visible\":true}]}\n"
            )
        );
    }

    #[test]
    fn a_block_it_cannot_show_is_no_longer_on_its_way() {
        let (mut term, mut theirs) = link();
        term.coming.push(coming("block:1"));
        term.coming.push(coming("block:2"));
        theirs
            .write_all(b"{\"event\":\"failed\",\"block\":\"block:1\",\"why\":\"snapshot\"}\n")
            .unwrap();
        term.read();
        let shown = HashMap::new();
        assert_eq!(term.list(&shown, |_| Some("/s")), [listed("block:2")]);
        assert_eq!(term.news.len(), 1);
    }

    #[test]
    fn a_placeholder_is_a_block_of_the_plugin_s_and_comes_back_as_one() {
        let (mut term, _theirs) = link();
        term.windows.insert(3);
        let place = Shown {
            kind: Kind::Placeholder,
            ..shows("block:1")
        };
        let creators = |term: &TermLink, shown: &HashMap<_, _>| -> Vec<String> {
            let list = term.list(shown, |_| Some("/s"));
            list.into_iter().map(|b| b.creator).collect()
        };
        let shown = HashMap::from([(3, place.clone())]);
        assert_eq!(creators(&term, &shown), ["org.fjordxy.wayland"]);
        term.went(3, Some(place), true);
        assert_eq!(term.coming[0].kind, Kind::Placeholder);
        assert_eq!(creators(&term, &HashMap::new()), ["org.fjordxy.wayland"]);
    }

    #[test]
    fn it_says_in_which_block_the_person_pressed_and_on_what_path() {
        let (mut term, mut theirs) = link();
        let (block, path) = ("block:1".to_owned(), "/a b".to_owned());
        let reopen = Event::Reopen {
            block: block.clone(),
        };
        for pressed in [reopen, Event::Open { block, path }] {
            let line = format!("{}\n", pressed.line());
            theirs.write_all(line.as_bytes()).unwrap();
        }
        term.read();
        assert_eq!(term.reopen, ["block:1"]);
        assert_eq!(term.open, [("block:1".to_owned(), "/a b".to_owned())]);
    }

    #[test]
    fn a_window_it_said_it_closed_does_not_come_back() {
        let (mut term, mut theirs) = link();
        term.windows.insert(3);
        theirs
            .write_all(
                b"{\"event\":\"closed\",\"block\":\"block:1\",\"why\":\"exited\",\"code\":0}\n",
            )
            .unwrap();
        term.went(3, Some(shows("block:1")), true);
        assert!(term.coming.is_empty() && term.closed.is_empty());
        assert!(term.stream.is_some());
        term.went(3, Some(shows("block:1")), true);
        assert!(term.coming.is_empty(), "it was no window of its by then");
    }

    #[test]
    fn windows_that_went_with_a_crash_are_asked_for_again_on_a_new_connection() {
        let (mut term, theirs) = link();
        let shown = HashMap::from([(3, shows("block:1")), (5, shows("block:2"))]);
        term.windows.extend([3, 5]);
        let both = vec![listed("block:1"), listed("block:2")];
        assert_eq!(term.list(&shown, |_| Some("/s")), both);
        term.send(both.clone());

        hang_up(theirs);
        term.went(5, Some(shows("block:2")), true);
        term.went(3, Some(shows("block:1")), false);
        assert_eq!(
            on_their_way(&term),
            [("block:2", again(true)), ("block:1", again(false))],
            "only the one that was in front comes back there"
        );
        assert!(term.stream.is_none() && term.pid.is_none());
        let shown = HashMap::new();
        let list = term.list(&shown, |_| Some("/s"));
        assert_eq!(list, [listed("block:2"), listed("block:1")]);

        let (ours, mut theirs) = UnixStream::pair().unwrap();
        term.take(ours, Instant::now()).unwrap();
        term.send(list.clone());
        theirs
            .write_all(b"{\"event\":\"hello\",\"pid\":43}\n")
            .unwrap();
        term.read();
        assert_eq!(term.pid, Some(43));
        assert!(!term.stray("rex:block:1"));
        assert!(term.take_coming("block:1").is_some());
        assert!(term.take_coming("block:2").is_some());
        drop(term);
        let mut all = String::new();
        theirs.read_to_string(&mut all).unwrap();
        let call = Call::Blocks { blocks: list };
        assert_eq!(all, format!("{}\n", call.line()));
    }

    #[test]
    fn a_window_that_goes_while_it_still_answers_is_asked_for_on_a_new_connection() {
        let (mut term, _theirs) = link();
        term.windows.insert(3);
        term.send(vec![listed("block:1")]);
        term.went(3, Some(shows("block:1")), false);
        assert_eq!(term.coming.len(), 1);
        assert!(term.stream.is_none() && term.sent.is_none());
    }

    #[test]
    fn a_block_of_a_session_no_longer_attached_is_no_longer_on_its_way() {
        let (mut term, _theirs) = link();
        term.coming.push(coming("block:1"));
        let shown = HashMap::new();
        term.poll(Instant::now(), &shown, |_| None);
        assert!(term.coming.is_empty() && term.stream.is_some());
    }

    #[test]
    fn a_socket_that_is_not_there_is_left_alone_for_a_while_and_then_tried() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("term.sock");
        let mut term = TermLink::default();
        let start = Instant::now();
        term.connect_to(Some(path.clone()), start);
        assert_eq!((term.away, term.wait), (Some(start), RETRY));
        assert_eq!(term.news.len(), 1);

        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        term.connect_to(Some(path.clone()), start + RETRY / 2);
        assert!(term.stream.is_none());
        term.connect_to(Some(path), start + RETRY);
        assert!(term.stream.is_some());
        assert_eq!(term.news.len(), 1);
    }

    #[test]
    fn one_that_goes_before_it_shows_a_window_is_left_alone_twice_as_long_each_time() {
        let mut term = TermLink::default();
        for wait in [RETRY, RETRY * 2, RETRY * 4] {
            let (ours, theirs) = UnixStream::pair().unwrap();
            term.take(ours, Instant::now()).unwrap();
            hang_up(theirs);
            term.read();
            assert!(term.stream.is_none() && term.away.is_some());
            assert_eq!(term.wait, wait);
        }
        assert_eq!(term.news.len(), 1);
        term.wait = RETRY_MAX;
        term.fail(Instant::now(), "again");
        assert_eq!(term.wait, RETRY_MAX);

        let (ours, theirs) = UnixStream::pair().unwrap();
        term.take(ours, Instant::now()).unwrap();
        term.came(3);
        assert_eq!((term.away, term.wait), (None, Duration::ZERO));
        hang_up(theirs);
        term.read();
        assert!(term.stream.is_none() && term.away.is_none());
    }

    #[test]
    fn it_takes_no_new_block_until_it_has_shown_one_it_failed_to() {
        let (mut term, _theirs) = link();
        let now = Instant::now();
        assert!(term.there(now));
        term.coming.push(coming("block:1"));
        assert!(term.there(now));

        term.fail(now, "gone");
        assert!(!term.there(now));
        let (ours, _theirs) = UnixStream::pair().unwrap();
        term.take(ours, now).unwrap();
        assert!(!term.there(now));
        term.came(3);
        assert!(term.there(now));
    }

    #[test]
    fn a_window_that_does_not_come_in_time_counts_as_termxy_not_being_there() {
        let (mut term, _theirs) = link();
        let start = Instant::now();
        term.coming.push(coming("block:1"));
        let shown = HashMap::new();
        assert!(term.poll(start + LATE, &shown, |_| Some("/s")).is_empty());
        assert!(term.stream.is_some());

        let news = term.poll(start + LATE * 2, &shown, |_| Some("/s"));
        assert_eq!(news.len(), 1);
        assert!(term.stream.is_none() && term.wait == RETRY);
        assert_eq!(term.coming.len(), 1);

        let (ours, _theirs) = UnixStream::pair().unwrap();
        term.take(ours, start + LATE * 3).unwrap();
        assert!(term
            .poll(start + LATE * 4, &shown, |_| Some("/s"))
            .is_empty());
        assert!(term.stream.is_some());
    }

    #[test]
    fn a_block_taken_off_the_way_opens_as_it_was_to() {
        let mut term = TermLink::default();
        let behind = Coming {
            opening: again(true),
            ..coming("block:2")
        };
        term.coming.extend([coming("block:1"), behind]);
        let taken = term.take_coming("block:2").map(|c| c.opening);
        assert_eq!(taken, Some(again(true)));
        assert!(term.take_coming("block:2").is_none());
        assert_eq!(term.coming.len(), 1);
    }

    #[test]
    fn a_window_for_a_block_that_is_not_on_its_way_is_a_stray() {
        let mut term = TermLink::default();
        term.coming.push(coming("block:1"));
        assert!(!term.stray("rex:block:1"));
        assert!(term.stray("rex:block:2"));
        assert!(!term.stray("main"));
        term.take_coming("block:1");
        assert!(term.stray("rex:block:1"));
    }

    #[test]
    fn a_tag_names_a_block() {
        assert_eq!(tagged("rex:block:1"), Some("block:1"));
        assert_eq!(tagged("rex:"), None);
        assert_eq!(tagged("main"), None);
    }
}
