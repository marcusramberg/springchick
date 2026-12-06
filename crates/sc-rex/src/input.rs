//! What a host terminal sends while it shows a Rex block: keys to type into
//! the block, and replies to drop. Pure.
//!
//! The host sees every query the block's program prints and answers it, but
//! the server's own emulator has already answered. Forwarding the host's
//! answer would type it into the program a second time.

#[derive(Default)]
pub struct Input {
    /// The start of a UTF-8 character whose end hasn't been read yet.
    carry: Vec<u8>,
}

impl Input {
    /// Feed one read from the host terminal; get the text to type.
    // shortcut: a reply cut in two by a read boundary goes through as keys,
    // because holding back a lone ESC would hold back the Escape key. Carry
    // escape sequences too if split replies show up in practice.
    pub fn push(&mut self, bytes: &[u8]) -> String {
        let mut buf = std::mem::take(&mut self.carry);
        buf.extend_from_slice(bytes);
        let mut keys = Vec::with_capacity(buf.len());
        let mut at = 0;
        while at < buf.len() {
            match reply_len(&buf[at..]) {
                Some(n) => at += n,
                None => {
                    keys.push(buf[at]);
                    at += 1;
                }
            }
        }
        match String::from_utf8(keys) {
            Ok(text) => text,
            Err(e) => {
                let (valid, cut_short) = (e.utf8_error().valid_up_to(), e.utf8_error().error_len());
                let mut keys = e.into_bytes();
                if cut_short.is_none() {
                    self.carry = keys.split_off(valid);
                }
                // shortcut: other non-UTF-8 input (X10 mouse, 8-bit meta) is
                // mangled, since terminal.write takes a JSON string.
                String::from_utf8_lossy(&keys).into_owned()
            }
        }
    }
}

/// The length of the terminal reply `b` starts with, if it starts with one.
fn reply_len(b: &[u8]) -> Option<usize> {
    match b {
        [0x1b, b'[', rest @ ..] => {
            let params = rest
                .iter()
                .take_while(|c| (0x30..=0x3f).contains(*c))
                .count();
            let (params, rest) = rest.split_at(params);
            let inter = rest
                .iter()
                .take_while(|c| (0x20..=0x2f).contains(*c))
                .count();
            let reply = match (*rest.get(inter)?, &rest[..inter], params) {
                // Cursor position. `1;2R` to `1;8R` is F3 with modifiers.
                (b'R', b"", [b'1', b';', b'2'..=b'8']) => false,
                (b'R', b"", p) => p.contains(&b';'),
                // Device attributes, primary and secondary.
                (b'c', b"", [b'?' | b'>', ..]) => true,
                // Device status.
                (b'n', b"", b"0" | b"3") => true,
                // Mode report.
                (b'y', b"$", _) => true,
                // Kitty keyboard flags.
                (b'u', b"", [b'?', ..]) => true,
                // Window size reports. No key ends in `t`.
                (b't', b"", _) => true,
                _ => false,
            };
            reply.then_some(2 + params.len() + inter + 1)
        }
        // OSC, DCS and APC: a terminal only sends these as replies. One with
        // no terminator in sight is Alt+] or Alt+Shift+P or Alt+_.
        [0x1b, kind @ (b']' | b'P' | b'_'), rest @ ..] => {
            let end = rest
                .iter()
                .position(|&c| c == 0x1b || (c == 0x07 && *kind == b']'))?;
            match rest[end..] {
                [0x07, ..] => Some(2 + end + 1),
                [0x1b, b'\\', ..] => Some(2 + end + 2),
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(bytes: &[u8]) -> String {
        Input::default().push(bytes)
    }

    #[test]
    fn keys_go_through() {
        for keys in [
            "ls -la\r",
            "\x1b",         // Escape
            "\x1b[A",       // up
            "\x1bOR",       // F3
            "\x1b[1;2R",    // Shift+F3
            "\x1b[13;5u",   // Ctrl+Enter, Kitty encoding
            "\x1b[I\x1b[O", // focus in, out
            "\x1b[200~pasted\x1b[201~",
            "\x1b[<0;10;5M", // SGR mouse
            "\x1b]",         // Alt+]
            "\x1bP",         // Alt+Shift+P
            "blåbær 🫐",
        ] {
            assert_eq!(typed(keys.as_bytes()), keys, "{keys:?}");
        }
    }

    #[test]
    fn replies_are_dropped() {
        for reply in [
            "\x1b[24;80R",                      // cursor position
            "\x1b[?24;80R",                     // extended cursor position
            "\x1b[?62;22c",                     // primary device attributes
            "\x1b[>1;10;0c",                    // secondary device attributes
            "\x1b[0n",                          // device status
            "\x1b[?2026;2$y",                   // mode report
            "\x1b[?5u",                         // Kitty keyboard flags
            "\x1b[8;24;80t",                    // window size
            "\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\", // background colour, ST
            "\x1b]11;rgb:1e1e/1e1e/2e2e\x07",   // background colour, BEL
            "\x1bP>|foot(1.20.2)\x1b\\",        // XTVERSION
            "\x1b_Gi=1;OK\x1b\\",               // Kitty graphics
        ] {
            assert_eq!(typed(reply.as_bytes()), "", "{reply:?}");
            let around = format!("a{reply}b");
            assert_eq!(typed(around.as_bytes()), "ab", "{reply:?}");
        }
    }

    #[test]
    fn a_character_cut_by_a_read_is_kept_whole() {
        let mut input = Input::default();
        let bytes = "aé".as_bytes();
        assert_eq!(input.push(&bytes[..2]), "a");
        assert_eq!(input.push(&bytes[2..]), "é");
    }
}
