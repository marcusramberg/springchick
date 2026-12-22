//! A cookie header's bytes as text and back. Sites put bytes that are not
//! ASCII in cookies, and mostly do not say which encoding they are in.
//!
//! A byte from 0x80 up is read as one character of U+F780 to U+F7FF, as the
//! web's `x-user-defined` encoding has it. The first 256 characters would
//! not do: two of them, U+0085 and U+00A0, are spaces, which the `cookie`
//! crate trims from the end of a value (`à` ends in the byte 0xA0).

use hudsucker::hyper::header::HeaderValue;

const HIGH: u32 = 0xF700;

pub fn read(value: &HeaderValue) -> String {
    let char_of = |&byte: &u8| match byte {
        0..=0x7F => char::from(byte),
        _ => char::from_u32(HIGH + u32::from(byte)).unwrap_or(char::REPLACEMENT_CHARACTER),
    };
    value.as_bytes().iter().map(char_of).collect()
}

/// The header that [`read`] gave `text` for. Text with a character it never
/// gives is written as UTF-8; `None` if no header can hold it.
pub fn write(text: &str) -> Option<HeaderValue> {
    let byte_of = |c: char| match u32::from(c) {
        n @ 0..=0x7F => u8::try_from(n).ok(),
        n @ 0xF780..=0xF7FF => u8::try_from(n - HIGH).ok(),
        _ => None,
    };
    let bytes: Option<Vec<u8>> = text.chars().map(byte_of).collect();
    HeaderValue::from_bytes(&bytes.unwrap_or_else(|| text.as_bytes().to_vec())).ok()
}

/// A `Cookie` header without the cookies that are not ASCII, and whether
/// there were any. A WebSocket's handshake is refused whole with one in it.
pub fn ascii_only(cookies: &str) -> (Option<String>, bool) {
    let all = cookies.split("; ");
    let kept: Vec<&str> = all.filter(|pair| pair.is_ascii()).collect();
    let kept = kept.join("; ");
    let fewer = kept.len() != cookies.len();
    ((!kept.is_empty()).then_some(kept), fewer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there_and_back(bytes: &[u8]) {
        let text = read(&HeaderValue::from_bytes(bytes).unwrap());
        assert_eq!(text.trim(), text);
        assert_eq!(write(&text).unwrap().as_bytes(), bytes);
    }

    #[test]
    fn every_byte_a_header_may_hold_comes_back_as_it_was() {
        for byte in 0x80..=0xFF {
            there_and_back(&[b'a', b'=', byte]);
        }
        let all: Vec<u8> = (0x80..=0xFF).collect();
        there_and_back(&all);
        there_and_back("navn=blåbær à la 雪".as_bytes());
        there_and_back("city=voilà".as_bytes());
    }

    #[test]
    fn ascii_is_itself() {
        let plain = HeaderValue::from_static("sid=abc; Path=/; HttpOnly");
        assert_eq!(read(&plain), "sid=abc; Path=/; HttpOnly");
        assert_eq!(write("sid=abc; Path=/; HttpOnly"), Some(plain));
    }

    #[test]
    fn text_that_was_never_read_from_a_header_is_written_as_utf_8() {
        assert_eq!(write("a=é雪").unwrap().as_bytes(), "a=é雪".as_bytes());
    }

    #[test]
    fn a_control_character_is_refused() {
        for bad in ["a=1\nb", "a=1\r\nX: y", "a=\0", "a=é\n"] {
            assert_eq!(write(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_handshake_loses_the_cookies_that_are_not_ascii_and_no_others() {
        let kept = |cookies: &str| ascii_only(cookies);
        assert_eq!(kept("a=1; b=2"), (Some("a=1; b=2".to_owned()), false));
        assert_eq!(kept("a=1; b=é; c=3"), (Some("a=1; c=3".to_owned()), true));
        assert_eq!(kept("b=é"), (None, true));
    }
}
