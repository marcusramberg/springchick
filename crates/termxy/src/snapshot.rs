//! Reading the saved screen a block's stream opens with.

use std::fmt;

use libghostty_vt::Terminal;
use libghostty_vt::snapshot::Decoder;

pub const MAX_BYTES: usize = 256 * 1024 * 1024;
pub const IMAGE_BYTES: u64 = 64 * 1024 * 1024;

const MAGIC: &[u8; 8] = b"GHOSTSNP";
const VERSION: u16 = 1;

#[derive(Debug)]
pub enum Error {
    NotASnapshot,
    Version(u16),
    TooLarge,
    /// The snapshot ended before its stream did.
    Trailing(usize),
    Decode(libghostty_vt::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::NotASnapshot => f.write_str("not a Ghostty snapshot"),
            Error::Version(v) => write!(f, "unsupported version {v}"),
            Error::TooLarge => write!(f, "larger than {} MiB", MAX_BYTES >> 20),
            Error::Trailing(n) => write!(f, "{n} bytes after the end"),
            Error::Decode(e) => write!(f, "can't be decoded: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<libghostty_vt::Error> for Error {
    fn from(e: libghostty_vt::Error) -> Self {
        Error::Decode(e)
    }
}

pub fn decode(bytes: &[u8]) -> Result<Terminal<'static>, Error> {
    check(bytes)?;
    let mut decoder = Decoder::new_buf(bytes)?;
    decoder.set_kitty_image_storage_limit(IMAGE_BYTES)?;
    decoder.set_compress_history_enabled(true)?;
    let mut restore = decoder.ready()?;
    while restore.next()?.is_some() {}
    let end = restore.decoder().source_offset()?;
    if end != bytes.len() {
        return Err(Error::Trailing(bytes.len() - end));
    }
    let mut terminal = restore.into_terminal();
    terminal.set_kitty_image_from_file_allowed(false)?;
    terminal.set_kitty_image_temp_file_dir(None)?;
    terminal.set_kitty_image_from_shared_mem_allowed(false)?;
    Ok(terminal)
}

fn check(bytes: &[u8]) -> Result<(), Error> {
    if bytes.len() > MAX_BYTES {
        return Err(Error::TooLarge);
    }
    let (Some(magic), Some(version)) = (bytes.get(..8), bytes.get(8..10)) else {
        return Err(Error::NotASnapshot);
    };
    if magic != MAGIC {
        return Err(Error::NotASnapshot);
    }
    match u16::from_le_bytes([version[0], version[1]]) {
        VERSION => Ok(()),
        v => Err(Error::Version(v)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(output: &[u8]) -> Vec<u8> {
        let mut terminal = Terminal::new(80, 24).unwrap();
        terminal.vt_write(output);
        terminal
            .encode_snapshot_alloc(None)
            .unwrap()
            .unwrap()
            .to_vec()
    }

    #[test]
    fn a_snapshot_round_trips() {
        let terminal = decode(&saved(b"hello\r\nworld")).unwrap();
        assert_eq!(crate::dump::text(&terminal).unwrap(), b"hello\nworld");
    }

    #[test]
    fn an_unknown_version_is_named() {
        let mut bytes = saved(b"hello");
        bytes[8] = 2;
        assert!(matches!(decode(&bytes), Err(Error::Version(2))));
    }

    #[test]
    fn other_bytes_are_refused() {
        assert!(matches!(decode(b""), Err(Error::NotASnapshot)));
        assert!(matches!(
            decode(b"\x1b[31mhello there"),
            Err(Error::NotASnapshot)
        ));
    }

    #[test]
    fn a_cut_snapshot_is_refused() {
        let bytes = saved(b"hello");
        assert!(matches!(
            decode(&bytes[..bytes.len() - 3]),
            Err(Error::Decode(_))
        ));
    }
}
