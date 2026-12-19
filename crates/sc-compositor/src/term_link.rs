//! Rex blocks shown by termxy, one process for all their windows. It
//! listens on `term.sock`, and is told the whole list of blocks to show
//! each time that changes. Its windows say which block they are by their
//! tag.
//!
//! It reports every window it closes on purpose. One that goes without a
//! word went with a crash, and stays on the list: connecting to the socket
//! starts termxy again, and the list brings its windows back.

use std::collections::{HashMap, HashSet};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use sc_rex::term_sock::{Block, Call, Event};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::compositor::with_states;
use smithay::wayland::xdg_toplevel_tag::XdgToplevelTagSurfaceData;
use tracing::{info, warn};

use crate::state::State;
use crate::ui_state::ToplevelId;

/// What its Rex clients are called.
pub(crate) const NAME: &str = "termxy";
const TAG: &str = "rex:";

/// How often a socket that isn't there is tried again.
const RETRY: Duration = Duration::from_secs(1);

/// A block whose window is on its way.
pub(crate) struct Coming {
    /// Session and block.
    pub block: (String, String),
    pub beside: bool,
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
    /// When its socket last wasn't there.
    away: Option<Instant>,
}

fn socket() -> Option<PathBuf> {
    sc_rex::term_sock::socket()
}

impl TermLink {
    fn connect(&mut self, now: Instant) {
        if self
            .away
            .is_some_and(|at| now.saturating_duration_since(at) < RETRY)
        {
            return;
        }
        let stream = socket()
            .ok_or_else(|| ErrorKind::NotFound.into())
            .and_then(UnixStream::connect);
        match stream.and_then(|stream| self.take(stream)) {
            Ok(()) => {}
            Err(e) => {
                if self.away.is_none() {
                    warn!(%e, "termxy isn't there, is termxy.socket on? Rex blocks wait for it");
                }
                self.away = Some(now);
            }
        }
    }

    fn take(&mut self, stream: UnixStream) -> std::io::Result<()> {
        stream.set_nonblocking(true)?;
        self.hang_up();
        self.away = None;
        self.stream = Some(stream);
        Ok(())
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
        if !up {
            warn!("termxy went away");
            self.hang_up();
        }
    }

    fn on_said(&mut self, said: Event) {
        match said {
            Event::Hello { pid } => self.pid = pid.try_into().ok(),
            Event::Closed { block, .. } => {
                self.coming.retain(|c| c.block.1 != block);
                self.closed.insert(block);
            }
            Event::Failed { block, message, .. } => {
                warn!(block, why = ?message, "termxy can't show a Rex block");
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

    /// Window `id`, which showed `block`, closed. The block when termxy
    /// didn't say so: it is on its way again, on a new connection, which
    /// is sent the list whatever the last one was sent.
    fn went(
        &mut self,
        id: ToplevelId,
        block: Option<(String, String)>,
    ) -> Option<(String, String)> {
        if !self.windows.remove(&id) {
            return None;
        }
        let block = block?;
        self.read();
        if self.closed.remove(&block.1) {
            return None;
        }
        info!(
            block = block.1,
            "a termxy window went unasked, asking for it again"
        );
        self.hang_up();
        self.coming.push(Coming {
            block: block.clone(),
            beside: false,
        });
        Some(block)
    }

    // Every block is sent as visible: a window that isn't drawn gets no
    // frame callbacks, and termxy draws nothing without them.
    fn list<'a>(
        &self,
        shown: &HashMap<ToplevelId, (String, String)>,
        endpoint: impl Fn(&str) -> Option<&'a str>,
    ) -> Vec<Block> {
        let mut windows: Vec<&ToplevelId> = self.windows.iter().collect();
        windows.sort();
        let open = windows.into_iter().filter_map(|w| shown.get(w));
        let open = open.filter(|(_, block)| !self.closed.contains(block));
        let coming = self.coming.iter().map(|c| &c.block);
        open.chain(coming)
            .filter_map(|(session, block)| {
                Some(Block {
                    id: block.clone(),
                    session: session.clone(),
                    server: endpoint(session)?.to_owned(),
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

    pub(crate) fn term_window_came(&mut self, id: ToplevelId) {
        self.rex.term.windows.insert(id);
    }

    /// A window closed, still in its row. One of termxy's that it didn't
    /// report comes back, without moving the screen unless it was in front.
    pub(crate) fn term_window_went(
        &mut self,
        id: ToplevelId,
        block: Option<(String, String)>,
        in_front: bool,
    ) {
        if let Some(block) = self.rex.term.went(id, block) {
            if !in_front {
                self.rex_hush(block);
            }
        }
    }

    /// Tells termxy what to show when that has changed.
    pub(crate) fn poll_term(&mut self, now: Instant) {
        self.rex.term.read();
        let mut coming = std::mem::take(&mut self.rex.term.coming);
        coming.retain(|c| self.rex_endpoint(&c.block.0).is_some());
        let term = &mut self.rex.term;
        term.coming = coming;
        if term.stream.is_none() && !term.coming.is_empty() {
            term.connect(now);
        }
        let endpoint = |session: &str| self.rex_endpoint(session);
        let list = self.rex.term.list(&self.rex_windows, endpoint);
        let term = &mut self.rex.term;
        if term.sent.is_some() || !list.is_empty() {
            term.send(list);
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

    fn block(id: &str) -> (String, String) {
        ("session:1".to_owned(), id.to_owned())
    }

    fn coming(id: &str, beside: bool) -> Coming {
        Coming {
            block: block(id),
            beside,
        }
    }

    fn listed(id: &str) -> Block {
        Block {
            id: id.to_owned(),
            session: "session:1".to_owned(),
            server: "/s".to_owned(),
            visible: true,
        }
    }

    #[test]
    fn it_says_who_it_is_and_what_it_closed() {
        let (mut term, mut theirs) = link();
        term.coming.push(coming("block:1", false));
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
        drop(theirs);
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
                "{\"call\":\"blocks\",\"blocks\":[{\"id\":\"block:1\",\"session\":\"session:1\",\"server\":\"/s\",\"visible\":true}]}\n"
            )
        );
    }

    #[test]
    fn a_block_it_cannot_show_is_no_longer_on_its_way() {
        let (mut term, mut theirs) = link();
        term.coming.push(coming("block:1", false));
        term.coming.push(coming("block:2", false));
        theirs
            .write_all(b"{\"event\":\"failed\",\"block\":\"block:1\",\"why\":\"snapshot\"}\n")
            .unwrap();
        term.read();
        let shown = HashMap::new();
        assert_eq!(term.list(&shown, |_| Some("/s")), [listed("block:2")]);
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
        assert_eq!(term.went(3, Some(block("block:1"))), None);
        assert!(term.coming.is_empty() && term.closed.is_empty());
        assert!(term.stream.is_some());
        assert_eq!(term.went(3, Some(block("block:1"))), None);
    }

    #[test]
    fn windows_that_went_with_a_crash_are_asked_for_again_on_a_new_connection() {
        let (mut term, theirs) = link();
        let shown = HashMap::from([(3, block("block:1")), (5, block("block:2"))]);
        term.windows.extend([3, 5]);
        let both = vec![listed("block:1"), listed("block:2")];
        assert_eq!(term.list(&shown, |_| Some("/s")), both);
        term.send(both.clone());

        drop(theirs);
        assert_eq!(term.went(5, Some(block("block:2"))), Some(block("block:2")));
        assert_eq!(term.went(3, Some(block("block:1"))), Some(block("block:1")));
        assert!(term.stream.is_none() && term.pid.is_none());
        let shown = HashMap::new();
        let list = term.list(&shown, |_| Some("/s"));
        assert_eq!(list, [listed("block:2"), listed("block:1")]);

        let (ours, mut theirs) = UnixStream::pair().unwrap();
        term.take(ours).unwrap();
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
        assert_eq!(term.went(3, Some(block("block:1"))), Some(block("block:1")));
        assert!(term.stream.is_none() && term.sent.is_none());
    }

    #[test]
    fn a_block_of_a_session_no_longer_attached_is_not_listed() {
        let mut term = TermLink::default();
        term.coming.push(coming("block:1", false));
        let shown = HashMap::new();
        assert_eq!(term.list(&shown, |_| None), []);
    }

    #[test]
    fn a_socket_that_is_not_there_is_tried_again_after_a_while() {
        let mut term = TermLink::default();
        let start = Instant::now();
        term.away = Some(start);
        term.connect(start + RETRY / 2);
        assert_eq!(term.away, Some(start));
    }

    #[test]
    fn a_block_taken_off_the_way_keeps_its_place_beside() {
        let mut term = TermLink::default();
        term.coming.push(coming("block:1", false));
        term.coming.push(coming("block:2", true));
        assert!(term.take_coming("block:2").is_some_and(|c| c.beside));
        assert!(term.take_coming("block:2").is_none());
        assert_eq!(term.coming.len(), 1);
    }

    #[test]
    fn a_window_for_a_block_that_is_not_on_its_way_is_a_stray() {
        let mut term = TermLink::default();
        term.coming.push(coming("block:1", false));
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
