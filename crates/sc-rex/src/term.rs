//! Splits a `rex.data.terminal.v1` stream into its three parts: the leading
//! Ghostty snapshot, the program's output, and Rex's own messages. Pure.
//!
//! A message is the APC sequence `ESC _ rex1;<nonce>;<json> ESC \`. Only one
//! carrying the stream's nonce is Rex's; anything else was printed by a
//! program and stays in the output.

use serde_json::Value;

#[derive(Debug, PartialEq)]
pub enum Item {
    /// A piece of the Ghostty-format snapshot that opens the stream. Not
    /// escape sequences: don't feed it to a VT parser.
    Snapshot(Vec<u8>),
    /// What the terminal's program wrote.
    Output(Vec<u8>),
    /// `resize`, `theme`, `child_exited`, or a later `type` to skip. It
    /// applies at this point in the output.
    Message(Value),
}

/// Longer than any message Rex sends. Past it, a matching prefix with no
/// terminator goes through as output rather than being buffered forever.
const MAX_MESSAGE: usize = 64 * 1024;

pub struct Splitter {
    prefix: Vec<u8>,
    /// Bytes held back because they may be the start of a message.
    pending: Vec<u8>,
    /// The snapshot ends at the first message, a `resize`.
    in_snapshot: bool,
}

impl Splitter {
    /// `nonce` is the data connection's, from its WELCOME.
    pub fn new(nonce: u64) -> Self {
        Self {
            prefix: format!("\x1b_rex1;{nonce};").into_bytes(),
            pending: Vec::new(),
            in_snapshot: true,
        }
    }

    /// Feed the next piece of the stream. Where pieces are cut has no meaning.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Item> {
        self.pending.extend_from_slice(chunk);
        let mut items = Vec::new();
        let mut plain = Vec::new();
        let mut at = 0;
        while at < self.pending.len() {
            let rest = &self.pending[at..];
            if rest[0] != 0x1b {
                let n = rest.iter().position(|&b| b == 0x1b).unwrap_or(rest.len());
                plain.extend_from_slice(&rest[..n]);
                at += n;
                continue;
            }
            let n = rest.len().min(self.prefix.len());
            if rest[..n] != self.prefix[..n] {
                plain.push(0x1b);
                at += 1;
                continue;
            }
            // JSON never holds a raw ESC, so the first `ESC \` is the end.
            let body = rest.get(self.prefix.len()..).unwrap_or_default();
            match body.windows(2).position(|w| w == b"\x1b\\") {
                Some(end) => {
                    if let Ok(msg) = serde_json::from_slice(&body[..end]) {
                        self.flush(&mut plain, &mut items);
                        self.in_snapshot = false;
                        items.push(Item::Message(msg));
                    }
                    at += self.prefix.len() + end + 2;
                }
                None if rest.len() > MAX_MESSAGE => {
                    plain.push(0x1b);
                    at += 1;
                }
                None => break,
            }
        }
        self.pending.drain(..at);
        self.flush(&mut plain, &mut items);
        items
    }

    fn flush(&self, plain: &mut Vec<u8>, items: &mut Vec<Item>) {
        if plain.is_empty() {
            return;
        }
        let bytes = std::mem::take(plain);
        items.push(if self.in_snapshot {
            Item::Snapshot(bytes)
        } else {
            Item::Output(bytes)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const RESIZE: &[u8] = b"\x1b_rex1;42;{\"type\":\"resize\",\"cols\":80}\x1b\\";

    fn resize() -> Item {
        Item::Message(json!({"type": "resize", "cols": 80}))
    }

    #[test]
    fn snapshot_then_message_then_output() {
        let mut s = Splitter::new(42);
        let stream = [b"GHOSTSNP\x1b\x00", RESIZE, b"hi\x1b[0m"].concat();
        assert_eq!(
            s.push(&stream),
            [
                Item::Snapshot(b"GHOSTSNP\x1b\x00".to_vec()),
                resize(),
                Item::Output(b"hi\x1b[0m".to_vec()),
            ]
        );
    }

    #[test]
    fn any_cut_gives_the_same_stream() {
        let stream = [b"snap", RESIZE, b"a\x1b", RESIZE, b"\x1b_b"].concat();
        for cut in 0..=stream.len() {
            let mut s = Splitter::new(42);
            let mut items = s.push(&stream[..cut]);
            items.extend(s.push(&stream[cut..]));
            let (mut snapshot, mut output, mut messages) = (vec![], vec![], 0);
            for item in items {
                match item {
                    Item::Snapshot(b) => snapshot.extend(b),
                    Item::Output(b) => output.extend(b),
                    Item::Message(m) => {
                        assert_eq!(Item::Message(m), resize());
                        messages += 1;
                    }
                }
            }
            assert_eq!(snapshot, b"snap", "cut at {cut}");
            assert_eq!(output, b"a\x1b\x1b_b", "cut at {cut}");
            assert_eq!(messages, 2, "cut at {cut}");
        }
    }

    #[test]
    fn another_nonce_is_the_programs_output() {
        let mut s = Splitter::new(42);
        s.push(RESIZE);
        let forged = b"\x1b_rex1;43;{\"type\":\"resize\"}\x1b\\".to_vec();
        assert_eq!(s.push(&forged), [Item::Output(forged.clone())]);
    }

    #[test]
    fn a_message_that_never_ends_is_not_held_forever() {
        let mut s = Splitter::new(42);
        s.push(RESIZE);
        let mut runaway = b"\x1b_rex1;42;".to_vec();
        assert_eq!(s.push(&runaway), []);
        runaway.extend(vec![b'x'; MAX_MESSAGE]);
        let items = s.push(&runaway[10..]);
        assert_eq!(items, [Item::Output(runaway)]);
    }
}
