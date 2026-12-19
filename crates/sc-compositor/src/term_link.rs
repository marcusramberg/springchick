//! Rex blocks shown by termxy, one process for all their windows, instead
//! of a terminal running `sc-rex-attach` for each. It listens on
//! `term.sock`, and is told the whole list of blocks to show each time that
//! changes. Its windows say which block they are by their tag.
//!
//! It reports every window it closes on purpose. One that goes without a
//! word went with a crash, and stays on the list.

use std::collections::HashSet;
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

/// A window that takes longer is opened the old way. It maps before its
/// server answers, so a slow machine is no reason.
const MAP_TIMEOUT: Duration = Duration::from_secs(10);
/// How long it may take to be there, at login or after a crash.
const RESTART: Duration = Duration::from_secs(2);
/// This many crashes in this long, and its blocks open the old way.
const CRASHES: usize = 3;
const CRASHES_IN: Duration = Duration::from_secs(60);
/// After a window that never came, new blocks open the old way this long.
const REST: Duration = Duration::from_secs(60);
/// How long after a crash the window that was in front keeps the front.
const FRONT_FOR: Duration = Duration::from_secs(30);

/// A block whose window is on its way.
pub(crate) struct Coming {
    /// Session and block.
    pub block: (String, String),
    pub beside: bool,
    since: Instant,
    /// Where its window was before a crash, as row and column.
    place: (usize, usize),
}

impl Coming {
    pub(crate) fn new(block: (String, String), beside: bool) -> Coming {
        Coming {
            block,
            beside,
            since: Instant::now(),
            place: (usize::MAX, 0),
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
    /// Blocks whose saved screen it can't read.
    failed: Vec<String>,
    crashes: Vec<Instant>,
    /// It wasn't there when last waited for.
    away: bool,
    /// The rows as they were when a crash took the first window.
    rows: Option<Vec<Vec<ToplevelId>>>,
    /// The block in front at the last crash, and when that was.
    front: Option<((String, String), Instant)>,
    /// When a window last failed to come in time.
    missed: Option<Instant>,
}

fn socket() -> Option<PathBuf> {
    sc_rex::term_sock::socket()
}

impl TermLink {
    fn connect(&mut self) -> std::io::Result<()> {
        let stream = UnixStream::connect(socket().ok_or(ErrorKind::NotFound)?)?;
        stream.set_nonblocking(true)?;
        self.hang_up();
        self.away = false;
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
                self.closed.insert(block.clone());
                self.failed.push(block);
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

    fn keeps_crashing(&mut self, now: Instant) -> bool {
        self.crashes
            .retain(|at| now.saturating_duration_since(*at) < CRASHES_IN);
        self.crashes.len() >= CRASHES
    }

    fn resting(&self, now: Instant) -> bool {
        self.missed
            .is_some_and(|at| now.saturating_duration_since(at) < REST)
    }

    pub(crate) fn front(&self, now: Instant) -> Option<&(String, String)> {
        let (block, at) = self.front.as_ref()?;
        (now.saturating_duration_since(*at) < FRONT_FOR).then_some(block)
    }

    /// Whether a window of its own tagged `tag` shows a block that isn't on
    /// its way: it was waited for too long, and opened the old way since.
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

fn place(rows: &[Vec<ToplevelId>], id: ToplevelId) -> Option<(usize, usize)> {
    rows.iter().enumerate().find_map(|(row, windows)| {
        let column = windows.iter().position(|w| *w == id)?;
        Some((row, column))
    })
}

impl State {
    /// Whether termxy takes another block.
    pub(crate) fn term_ready(&mut self) -> bool {
        let term = &mut self.rex.term;
        let now = Instant::now();
        if !self.rex.use_term || term.keeps_crashing(now) || term.resting(now) {
            return false;
        }
        !term.away || term.connect().is_ok()
    }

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
        self.rex.term.missed = None;
    }

    /// A window closed, still in its row. One of termxy's that it didn't
    /// report comes back, without moving the screen unless it was in front.
    pub(crate) fn term_window_went(
        &mut self,
        id: ToplevelId,
        block: Option<(String, String)>,
        in_front: bool,
    ) {
        if !self.rex.term.windows.remove(&id) {
            return;
        }
        let Some(block) = block else { return };
        self.rex.term.read();
        if self.rex.term.closed.remove(&block.1) {
            let failed = &mut self.rex.term.failed;
            if let Some(at) = failed.iter().position(|b| *b == block.1) {
                failed.remove(at);
                self.open_block_alone(&block.0, &block.1, false);
            }
            return;
        }
        let (rows, _) = self.workspaces.layout();
        let rows: Vec<Vec<ToplevelId>> = rows.iter().map(|r| r.to_vec()).collect();
        let term = &mut self.rex.term;
        if term.rows.is_none() {
            warn!("termxy went away, asking for its windows again");
            term.crashes.push(Instant::now());
            term.front = None;
        }
        let rows = term.rows.get_or_insert(rows);
        let place = place(rows, id).unwrap_or((usize::MAX, 0));
        term.coming.push(Coming {
            place,
            ..Coming::new(block.clone(), false)
        });
        if in_front {
            term.front = Some((block, Instant::now()));
        } else {
            self.rex_hush(block);
        }
    }

    /// Tells termxy what to show when that has changed.
    pub(crate) fn poll_term(&mut self, now: Instant) {
        self.rex.term.read();
        for block in std::mem::take(&mut self.rex.term.failed) {
            let session = self.rex_session_of(&block);
            let coming = self.rex.term.take_coming(&block);
            if let Some(session) = session {
                let beside = coming.is_some_and(|c| c.beside);
                self.open_block_alone(&session, &block, beside);
            }
        }
        let term = &mut self.rex.term;
        if term.rows.take().is_some() {
            term.coming.sort_by_key(|c| c.place);
            term.hang_up();
        }
        let late = |c: &Coming| now.saturating_duration_since(c.since) > MAP_TIMEOUT;
        let away = !term.coming.is_empty() && term.stream.is_none() && term.connect().is_err();
        let waited = |c: &Coming| now.saturating_duration_since(c.since) > RESTART;
        if away && !term.away && term.coming.iter().any(waited) {
            warn!("termxy isn't there, opening terminals the old way");
            term.away = true;
        }
        if term.coming.iter().any(late) {
            term.missed = Some(now);
        }
        let stuck = term.keeps_crashing(now) || term.away;
        let mut alone = Vec::new();
        term.coming.retain(|c| {
            let keep = !stuck && !late(c);
            if !keep {
                alone.push((c.block.clone(), c.beside));
            }
            keep
        });
        for ((session, block), beside) in alone {
            info!(block, "termxy opened no window for a Rex block");
            self.open_block_alone(&session, &block, beside);
        }
        let list = self.term_list();
        if self.rex.term.sent.is_some() || !list.is_empty() {
            self.rex.term.send(list);
        }
    }

    // Every block is sent as visible: a window that isn't drawn gets no
    // frame callbacks, and termxy draws nothing without them.
    fn term_list(&self) -> Vec<Block> {
        let term = &self.rex.term;
        let mut windows: Vec<&ToplevelId> = term.windows.iter().collect();
        windows.sort();
        let open = windows.into_iter().filter_map(|w| self.rex_windows.get(w));
        let open = open.filter(|(_, block)| !term.closed.contains(block));
        let coming = term.coming.iter().map(|c| &c.block);
        open.chain(coming)
            .filter_map(|(session, block)| {
                let server = self.rex_endpoint(session)?;
                Some(Block {
                    id: block.clone(),
                    session: session.clone(),
                    server: server.to_owned(),
                    visible: true,
                })
            })
            .collect()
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

    #[test]
    fn it_says_who_it_is_and_what_it_closed() {
        let (mut term, mut theirs) = link();
        term.coming.push(Coming::new(block("block:1"), false));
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
        assert_eq!(term.failed, ["block:2"]);
        drop(theirs);
        term.read();
        assert!(term.stream.is_none() && term.pid.is_none());
    }

    #[test]
    fn a_list_is_sent_once() {
        let (mut term, mut theirs) = link();
        term.send(vec![]);
        term.send(vec![]);
        term.send(vec![Block {
            id: "block:1".to_owned(),
            session: "session:1".to_owned(),
            server: "/s".to_owned(),
            visible: true,
        }]);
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
    fn three_crashes_in_a_minute_are_too_many() {
        let mut term = TermLink::default();
        let start = Instant::now();
        term.crashes = vec![start; 2];
        assert!(!term.keeps_crashing(start));
        term.crashes.push(start);
        assert!(term.keeps_crashing(start));
        assert!(!term.keeps_crashing(start + CRASHES_IN));
    }

    #[test]
    fn a_window_that_never_came_rests_it_for_a_minute() {
        let start = Instant::now();
        let mut term = TermLink::default();
        assert!(!term.resting(start));
        term.missed = Some(start);
        assert!(term.resting(start));
        assert!(!term.resting(start + REST));
    }

    #[test]
    fn the_block_in_front_at_a_crash_keeps_the_front_for_a_while() {
        let start = Instant::now();
        let mut term = TermLink::default();
        assert_eq!(term.front(start), None);
        term.front = Some((block("block:1"), start));
        assert_eq!(term.front(start), Some(&block("block:1")));
        assert_eq!(term.front(start + FRONT_FOR), None);
    }

    #[test]
    fn a_block_taken_off_the_way_keeps_its_place_beside() {
        let mut term = TermLink::default();
        term.coming.push(Coming::new(block("block:1"), false));
        term.coming.push(Coming::new(block("block:2"), true));
        assert!(term.take_coming("block:2").is_some_and(|c| c.beside));
        assert!(term.take_coming("block:2").is_none());
        assert_eq!(term.coming.len(), 1);
    }

    #[test]
    fn a_window_for_a_block_that_is_not_on_its_way_is_a_stray() {
        let mut term = TermLink::default();
        term.coming.push(Coming::new(block("block:1"), false));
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

    #[test]
    fn windows_come_back_in_the_order_they_had() {
        let rows = vec![vec![4], vec![2, 7]];
        assert_eq!(place(&rows, 7), Some((1, 1)));
        assert!(place(&rows, 4) < place(&rows, 2));
        assert_eq!(place(&rows, 9), None);
    }
}
