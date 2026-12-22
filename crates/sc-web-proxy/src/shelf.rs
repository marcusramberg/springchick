//! Where a profile's site storage rests between windows: the engine's data
//! folder, packed by the window that last had it. One window has it out at a
//! time, and what comes back replaces only the copy that window took.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::store::{private_dir, write_private};

/// A window that has said nothing for this long has lost its hold.
pub const LAPSE: Duration = Duration::from_secs(90);

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Another window has the storage out.
    Held(String),
    /// The copy this window took is no longer the newest.
    Stale,
}

struct Held {
    holder: String,
    seen: Instant,
}

pub struct Shelf {
    dir: PathBuf,
    held: Option<Held>,
}

impl Shelf {
    pub fn open(state: &Path, profile: &str) -> io::Result<Self> {
        let name: String = profile
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let dir = state.join("storage").join(name);
        private_dir(&dir)?;
        Ok(Self { dir, held: None })
    }

    fn other(&self, holder: &str, now: Instant) -> Option<&str> {
        self.held
            .as_ref()
            .filter(|h| h.holder != holder && now.duration_since(h.seen) < LAPSE)
            .map(|h| h.holder.as_str())
    }

    fn grant(&mut self, holder: &str, now: Instant) {
        self.held = Some(Held {
            holder: holder.to_owned(),
            seen: now,
        });
    }

    pub fn version(&self) -> u64 {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return 0;
        };
        entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name();
                name.to_str()?.strip_suffix(".tar")?.parse().ok()
            })
            .max()
            .unwrap_or(0)
    }

    fn path(&self, version: u64) -> PathBuf {
        self.dir.join(format!("{version}.tar"))
    }

    pub fn take(
        &mut self,
        holder: &str,
        force: bool,
        now: Instant,
    ) -> Result<(u64, Vec<u8>), Refused> {
        if !force {
            if let Some(other) = self.other(holder, now) {
                return Err(Refused::Held(other.to_owned()));
            }
        }
        self.grant(holder, now);
        let version = self.version();
        let bytes = if version == 0 {
            Vec::new()
        } else {
            fs::read(self.path(version)).unwrap_or_default()
        };
        Ok((version, bytes))
    }

    pub fn hold(&mut self, holder: &str, now: Instant) -> Result<(), Refused> {
        if let Some(other) = self.other(holder, now) {
            return Err(Refused::Held(other.to_owned()));
        }
        self.grant(holder, now);
        Ok(())
    }

    pub fn put(
        &mut self,
        holder: &str,
        base: u64,
        bytes: &[u8],
        now: Instant,
    ) -> io::Result<Result<u64, Refused>> {
        if let Some(other) = self.other(holder, now) {
            return Ok(Err(Refused::Held(other.to_owned())));
        }
        let current = self.version();
        if base != current {
            return Ok(Err(Refused::Stale));
        }
        let next = current + 1;
        let partial = self.dir.join("incoming");
        write_private(&partial, bytes)?;
        fs::rename(&partial, self.path(next))?;
        if current != 0 {
            let _ = fs::remove_file(self.path(current));
        }
        self.grant(holder, now);
        Ok(Ok(next))
    }

    pub fn release(&mut self, holder: &str) {
        if self.held.as_ref().is_some_and(|h| h.holder == holder) {
            self.held = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shelf(name: &str) -> (Shelf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("sc-web-shelf-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        (Shelf::open(&dir, "default").unwrap(), dir)
    }

    #[test]
    fn what_one_window_puts_back_the_next_takes_out() {
        let (mut shelf, dir) = shelf("round");
        let now = Instant::now();
        assert_eq!(shelf.take("a", false, now), Ok((0, Vec::new())));
        assert_eq!(shelf.put("a", 0, b"one", now).unwrap(), Ok(1));
        shelf.release("a");
        assert_eq!(shelf.take("b", false, now), Ok((1, b"one".to_vec())));
        assert_eq!(shelf.put("b", 1, b"two", now).unwrap(), Ok(2));
        assert_eq!(Shelf::open(&dir, "default").unwrap().version(), 2);
        assert!(!dir.join("storage/default/1.tar").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_second_window_is_refused_until_the_first_lets_go_or_falls_silent() {
        let (mut shelf, dir) = shelf("held");
        let now = Instant::now();
        shelf.take("a", false, now).unwrap();
        assert_eq!(
            shelf.take("b", false, now),
            Err(Refused::Held("a".to_owned()))
        );
        assert_eq!(shelf.hold("b", now), Err(Refused::Held("a".to_owned())));
        assert_eq!(
            shelf.put("b", 0, b"x", now).unwrap(),
            Err(Refused::Held("a".to_owned()))
        );
        assert_eq!(shelf.hold("a", now + LAPSE / 2), Ok(()));
        assert!(shelf.take("b", false, now + LAPSE).is_err());
        assert!(shelf.take("b", false, now + LAPSE * 2).is_ok());
        shelf.release("b");
        assert!(shelf.take("c", false, now + LAPSE * 2).is_ok());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_window_whose_copy_was_overtaken_cannot_put_it_back() {
        let (mut shelf, dir) = shelf("stale");
        let now = Instant::now();
        shelf.take("a", false, now).unwrap();
        shelf.take("b", true, now).unwrap();
        assert_eq!(shelf.put("b", 0, b"b's", now).unwrap(), Ok(1));
        shelf.release("b");
        assert_eq!(shelf.put("a", 0, b"a's", now).unwrap(), Err(Refused::Stale));
        assert_eq!(shelf.take("c", false, now), Ok((1, b"b's".to_vec())));
        fs::remove_dir_all(&dir).unwrap();
    }
}
