//! The shell's own text fields: the omnibar is drawn by the compositor and
//! has no text-input to raise the keyboard with, so the keyboard asks over
//! the control socket and waits there for the answer to change.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, Sender};

pub struct Shell {
    wishes: Receiver<bool>,
    /// Readable when a wish has arrived: the main loop polls it.
    pub woke: UnixStream,
    ended: bool,
}

impl Shell {
    /// What the shell wants now, if it said so since last asked.
    pub fn wish(&mut self) -> Option<bool> {
        let mut spent = [0; 16];
        loop {
            match (&self.woke).read(&mut spent) {
                Ok(0) => self.ended = true,
                Ok(_) => continue,
                Err(_) => {}
            }
            break;
        }
        self.wishes.try_iter().last()
    }

    /// The thread has ended, so `woke` reads as ready from now on: it is
    /// not to be polled again.
    pub fn ended(&self) -> bool {
        self.ended
    }
}

/// Starts following springchick's wish for a keyboard. `None` where the
/// wake-up pipe cannot be made; under another compositor the thread ends at
/// its first question.
pub fn follow() -> Option<Shell> {
    let (wake, woke) = UnixStream::pair().ok()?;
    woke.set_nonblocking(true).ok()?;
    let (tx, wishes) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("shell".into())
        .spawn(move || ask(&tx, wake))
        .ok()?;
    Some(Shell {
        wishes,
        woke,
        ended: false,
    })
}

/// Tells the shell what the keyboard was last told and waits to be told
/// otherwise, until the socket or the main loop is gone.
fn ask(wishes: &Sender<bool>, mut wake: UnixStream) {
    let mut told = false;
    loop {
        let Some(wants) = sc_ipc::send(&question(told))
            .ok()
            .and_then(|reply| wish(&reply))
        else {
            return;
        };
        told = wants;
        if wishes.send(wants).is_err() || wake.write_all(&[0]).is_err() {
            return;
        }
    }
}

fn question(told: bool) -> String {
    format!("keyboard {}", if told { "up" } else { "down" })
}

/// `ok up` or `ok down`; anything else is no springchick that knows the verb.
fn wish(reply: &str) -> Option<bool> {
    match reply.trim() {
        "ok up" => Some(true),
        "ok down" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_s_answer_is_up_or_down_or_not_one() {
        assert_eq!(wish("ok up"), Some(true));
        assert_eq!(wish("ok down\n"), Some(false));
        assert_eq!(wish("err parse: unknown verb keyboard"), None);
        assert_eq!(wish("err loop-gone"), None);
        assert_eq!(wish("ok"), None);
    }

    #[test]
    fn the_question_says_what_the_keyboard_was_told() {
        assert_eq!(question(false), "keyboard down");
        assert_eq!(question(true), "keyboard up");
    }

    #[test]
    fn a_wish_wakes_the_loop_and_the_last_one_counts() {
        let (mut wake, woke) = UnixStream::pair().unwrap();
        woke.set_nonblocking(true).unwrap();
        let (tx, wishes) = std::sync::mpsc::channel();
        let mut shell = Shell {
            wishes,
            woke,
            ended: false,
        };
        assert_eq!(shell.wish(), None);
        for wants in [true, false, true] {
            tx.send(wants).unwrap();
            wake.write_all(&[0]).unwrap();
        }
        assert_eq!(shell.wish(), Some(true));
        assert_eq!(shell.wish(), None);
        assert!(!shell.ended());
    }

    #[test]
    fn a_thread_that_ended_leaves_its_last_wish_and_says_so() {
        let (mut wake, woke) = UnixStream::pair().unwrap();
        woke.set_nonblocking(true).unwrap();
        let (tx, wishes) = std::sync::mpsc::channel();
        let mut shell = Shell {
            wishes,
            woke,
            ended: false,
        };
        tx.send(true).unwrap();
        wake.write_all(&[0]).unwrap();
        drop((tx, wake));
        assert_eq!(shell.wish(), Some(true));
        assert!(shell.ended());
    }
}
