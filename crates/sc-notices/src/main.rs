//! sc-notices: keeps the session's notices and serves them to shells.

// Not `forbid`: libdbus gives its fd out only as a number. [`BusFd`] is the
// one place that takes it on trust.
#![deny(unsafe_code)]

use std::cell::RefCell;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::ExitCode;
use std::rc::Rc;

use rustix::event::{poll, PollFd, PollFlags};
use sc_notices::core::Notices;
use sc_notices::store::{self, Store};
use sc_notices::{bus, line, socket_path, take_lines, Event, Op};

/// A client that reads this far behind is dropped.
const BACKLOG: usize = 16 << 20;

/// The bus's fd, for no longer than the bus is borrowed.
struct BusFd<'a>(&'a bus::Bus);

impl AsFd for BusFd<'_> {
    #[allow(unsafe_code)]
    fn as_fd(&self) -> BorrowedFd<'_> {
        // SAFETY: the connection owns the fd and closes it only when it is
        // dropped, which the borrow of the `Bus` rules out for this long.
        unsafe { BorrowedFd::borrow_raw(self.0.fd()) }
    }
}

struct Client {
    stream: UnixStream,
    inbuf: Vec<u8>,
    outbuf: Vec<u8>,
    subscribed: bool,
    gone: bool,
}

impl Client {
    fn queue(&mut self, bytes: &[u8]) {
        self.outbuf.extend_from_slice(bytes);
        if self.outbuf.len() > BACKLOG {
            eprintln!("sc-notices: a client fell too far behind");
            self.gone = true;
        }
    }

    fn flush(&mut self) {
        while !self.outbuf.is_empty() {
            match self.stream.write(&self.outbuf) {
                Ok(0) => {
                    self.gone = true;
                    return;
                }
                Ok(n) => {
                    self.outbuf.drain(..n);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => {
                    self.gone = true;
                    return;
                }
            }
        }
    }

    fn read_ops(&mut self) -> Vec<Op> {
        let mut chunk = [0u8; 16 * 1024];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    self.gone = true;
                    break;
                }
                Ok(n) => self.inbuf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => {
                    self.gone = true;
                    break;
                }
            }
        }
        if self.inbuf.len() > BACKLOG {
            self.gone = true;
        }
        take_lines(&mut self.inbuf)
            .iter()
            .filter_map(|l| match serde_json::from_slice(l) {
                Ok(op) => Some(op),
                Err(e) => {
                    eprintln!("sc-notices: a client sent something unreadable: {e}");
                    None
                }
            })
            .collect()
    }
}

fn main() -> ExitCode {
    let Some(path) = store::default_path() else {
        eprintln!("sc-notices: neither XDG_STATE_HOME nor HOME is set");
        return ExitCode::FAILURE;
    };
    let store = match Store::open(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("sc-notices: {e}");
            return ExitCode::FAILURE;
        }
    };
    let notices = Rc::new(RefCell::new(Notices::new(store)));
    let outbox = Rc::new(RefCell::new(Vec::<Event>::new()));
    let bus = match bus::serve(notices.clone(), outbox.clone()) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("sc-notices: {e}");
            return ExitCode::FAILURE;
        }
    };
    // The bus name is ours, so a socket left behind is a dead daemon's.
    let sock = socket_path();
    let _ = std::fs::remove_file(&sock);
    let listener = match UnixListener::bind(&sock) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("sc-notices: {}: {e}", sock.display());
            return ExitCode::FAILURE;
        }
    };
    let _ = listener.set_nonblocking(true);
    let mut clients: Vec<Client> = Vec::new();

    loop {
        let (bus_ready, accept, ready) = {
            let bus_fd = BusFd(&bus);
            let mut fds = vec![
                PollFd::new(&bus_fd, PollFlags::IN),
                PollFd::new(&listener, PollFlags::IN),
            ];
            for c in &clients {
                let mut flags = PollFlags::IN;
                if !c.outbuf.is_empty() {
                    flags |= PollFlags::OUT;
                }
                fds.push(PollFd::new(&c.stream, flags));
            }
            if let Err(e) = poll(&mut fds, None) {
                if e != rustix::io::Errno::INTR {
                    eprintln!("sc-notices: poll: {e}");
                    return ExitCode::FAILURE;
                }
            }
            let ready: Vec<bool> = fds[2..].iter().map(|f| !f.revents().is_empty()).collect();
            (
                !fds[0].revents().is_empty(),
                !fds[1].revents().is_empty(),
                ready,
            )
        };
        // Its fd stays readable once the bus is gone: leave, and be restarted.
        if bus_ready && !bus.process() {
            eprintln!("sc-notices: the session bus went away");
            return ExitCode::FAILURE;
        }
        if accept {
            while let Ok((stream, _)) = listener.accept() {
                if stream.set_nonblocking(true).is_ok() {
                    clients.push(Client {
                        stream,
                        inbuf: Vec::new(),
                        outbuf: Vec::new(),
                        subscribed: false,
                        gone: false,
                    });
                }
            }
        }
        for (i, ready) in ready.into_iter().enumerate() {
            if !ready {
                continue;
            }
            for op in clients[i].read_ops() {
                if op == Op::Subscribe {
                    let snapshot = line(&notices.borrow().snapshot());
                    clients[i].subscribed = true;
                    clients[i].queue(&snapshot);
                    continue;
                }
                let out = notices.borrow_mut().op(op);
                bus.emit(&out.signals);
                outbox.borrow_mut().extend(out.events);
            }
        }
        for event in outbox.borrow_mut().drain(..) {
            let bytes = line(&event);
            for c in clients.iter_mut().filter(|c| c.subscribed) {
                c.queue(&bytes);
            }
        }
        for c in &mut clients {
            c.flush();
        }
        clients.retain(|c| !c.gone);
    }
}
