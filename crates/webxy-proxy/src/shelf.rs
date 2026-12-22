//! Where a profile's site storage rests between windows: the engine's data
//! folder, packed by the window that last had it. One window has it out at a
//! time, and what comes back replaces only the copy that window took.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::store::{private_dir, profile_ok, write_private};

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
        if !profile_ok(profile) {
            return Err(io::Error::other("not a profile name"));
        }
        let all = state.join("storage");
        private_dir(&all)?;
        let dir = all.join(profile);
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

    /// Gives `holder` the storage. If the stored copy cannot be read that is
    /// an error and nobody is given it: an empty copy handed out under the
    /// stored one's version would later be put back over it.
    pub fn take(
        &mut self,
        holder: &str,
        force: bool,
        now: Instant,
    ) -> io::Result<Result<(u64, Vec<u8>), Refused>> {
        if !force {
            if let Some(other) = self.other(holder, now) {
                return Ok(Err(Refused::Held(other.to_owned())));
            }
        }
        let version = self.version();
        let bytes = if version == 0 {
            Vec::new()
        } else {
            fs::read(self.path(version))?
        };
        self.grant(holder, now);
        Ok(Ok((version, bytes)))
    }

    /// `holder` says it still has the copy it took as version `base`. A
    /// holder that fell silent long enough for another to take the storage
    /// and put it back is told its copy is stale, not that it still has
    /// it: what it stores from then on would be refused when it put it
    /// back. With no `base` (an older window) only another's hold refuses.
    pub fn hold(&mut self, holder: &str, base: Option<u64>, now: Instant) -> Result<(), Refused> {
        if let Some(other) = self.other(holder, now) {
            return Err(Refused::Held(other.to_owned()));
        }
        if base.is_some_and(|base| base != self.version()) {
            return Err(Refused::Stale);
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
        fs::File::open(&self.dir)?.sync_all()?;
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
        let dir = std::env::temp_dir().join(format!("webxy-shelf-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        (Shelf::open(&dir, "default").unwrap(), dir)
    }

    #[test]
    fn what_one_window_puts_back_the_next_takes_out() {
        let (mut shelf, dir) = shelf("round");
        let now = Instant::now();
        assert_eq!(shelf.take("a", false, now).unwrap(), Ok((0, Vec::new())));
        assert_eq!(shelf.put("a", 0, b"one", now).unwrap(), Ok(1));
        shelf.release("a");
        assert_eq!(
            shelf.take("b", false, now).unwrap(),
            Ok((1, b"one".to_vec()))
        );
        assert_eq!(shelf.put("b", 1, b"two", now).unwrap(), Ok(2));
        assert_eq!(Shelf::open(&dir, "default").unwrap().version(), 2);
        assert!(!dir.join("storage/default/1.tar").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_second_window_is_refused_until_the_first_lets_go_or_falls_silent() {
        let (mut shelf, dir) = shelf("held");
        let now = Instant::now();
        shelf.take("a", false, now).unwrap().unwrap();
        assert_eq!(
            shelf.take("b", false, now).unwrap(),
            Err(Refused::Held("a".to_owned()))
        );
        assert_eq!(
            shelf.hold("b", None, now),
            Err(Refused::Held("a".to_owned()))
        );
        assert_eq!(
            shelf.put("b", 0, b"x", now).unwrap(),
            Err(Refused::Held("a".to_owned()))
        );
        assert_eq!(shelf.hold("a", Some(0), now + LAPSE / 2), Ok(()));
        assert!(shelf.take("b", false, now + LAPSE).unwrap().is_err());
        assert!(shelf.take("b", false, now + LAPSE * 2).unwrap().is_ok());
        shelf.release("b");
        assert!(shelf.take("c", false, now + LAPSE * 2).unwrap().is_ok());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_window_whose_copy_was_overtaken_cannot_put_it_back() {
        let (mut shelf, dir) = shelf("stale");
        let now = Instant::now();
        shelf.take("a", false, now).unwrap().unwrap();
        shelf.take("b", true, now).unwrap().unwrap();
        assert_eq!(shelf.put("b", 0, b"b's", now).unwrap(), Ok(1));
        shelf.release("b");
        assert_eq!(shelf.put("a", 0, b"a's", now).unwrap(), Err(Refused::Stale));
        assert_eq!(
            shelf.take("c", false, now).unwrap(),
            Ok((1, b"b's".to_vec()))
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_holder_that_was_overtaken_while_silent_is_told_its_copy_is_stale() {
        let (mut shelf, dir) = shelf("resumed");
        let now = Instant::now();
        shelf.take("a", false, now).unwrap().unwrap();
        // A lid closed; meanwhile another machine took it and put it back.
        let later = now + LAPSE * 2;
        shelf.take("b", false, later).unwrap().unwrap();
        assert_eq!(shelf.put("b", 0, b"b's", later).unwrap(), Ok(1));
        shelf.release("b");
        assert_eq!(shelf.hold("a", Some(0), later), Err(Refused::Stale));
        // It was not given the storage by asking, so the next taker is not
        // told "held a".
        assert!(shelf.take("c", false, later).unwrap().is_ok());
        shelf.release("c");
        // An older window, which says no version, is answered as before.
        assert_eq!(shelf.hold("a", None, later), Ok(()));
        shelf.release("a");

        // Taken by another and let go with nothing put back: the copy is
        // still the newest, and the hold is the first holder's again.
        shelf.take("d", false, later).unwrap().unwrap();
        shelf.release("d");
        assert_eq!(shelf.hold("e", Some(1), later), Ok(()));
        assert_eq!(
            shelf.hold("a", Some(0), later + LAPSE * 2),
            Err(Refused::Stale)
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_stored_copy_that_cannot_be_read_is_an_error_and_is_not_given_out() {
        let (mut shelf, dir) = shelf("unreadable");
        let now = Instant::now();
        // A folder where the copy should be: reading it fails.
        fs::create_dir(dir.join("storage/default/3.tar")).unwrap();
        assert!(shelf.take("a", false, now).is_err());
        assert!(shelf.take("a", true, now).is_err());
        // Nobody was given it, so the next window is not told "held a".
        assert!(shelf.hold("b", None, now).is_ok());
        assert_eq!(shelf.version(), 3);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_window_that_does_not_have_the_storage_releases_nothing() {
        let (mut shelf, dir) = shelf("release");
        let now = Instant::now();
        shelf.take("a", false, now).unwrap().unwrap();
        shelf.release("b");
        assert_eq!(
            shelf.hold("b", None, now),
            Err(Refused::Held("a".to_owned()))
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_storage_folders_are_the_owners_alone() {
        use std::os::unix::fs::PermissionsExt;
        let (_, dir) = shelf("modes");
        for sub in ["storage", "storage/default"] {
            let mode = fs::metadata(dir.join(sub)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{sub}");
        }
        assert!(Shelf::open(&dir, "a/b").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
