//! Where a profile's site storage rests between windows: the engine's data
//! folder, packed by the window that last had it. One window has it out at a
//! time, and what comes back replaces only the copy that window took. A few
//! older copies stay beside the newest. Nothing here falls back to one: a
//! person does, by removing the newest `N.tar`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::store::{private_dir, profile_ok, write_private};

/// A window that has said nothing for this long has lost its hold.
pub const LAPSE: Duration = Duration::from_secs(90);

/// How many copies are kept, the newest among them.
pub const KEPT: usize = 3;

/// Which engine wrote a copy, as the window that put it back says. The
/// folder's layout is the engine's own, and an older engine may not read
/// what a newer one wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Engine(String);

impl Engine {
    /// At most 64 letters, digits, `.`, `-` and `_`.
    pub fn new(name: &str) -> Option<Self> {
        let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_');
        let ok = (1..=64).contains(&name.len()) && name.bytes().all(plain);
        ok.then(|| Self(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A stored copy as it is given out. Version 0 is the empty one.
#[derive(Debug, PartialEq, Eq)]
pub struct Copy {
    pub version: u64,
    pub bytes: Vec<u8>,
    pub engine: Option<Engine>,
}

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
        self.versions().first().copied().unwrap_or(0)
    }

    /// The copies there are, newest first.
    fn versions(&self) -> Vec<u64> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut all: Vec<u64> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name();
                name.to_str()?.strip_suffix(".tar")?.parse().ok()
            })
            .collect();
        all.sort_unstable_by(|a, b| b.cmp(a));
        all
    }

    fn path(&self, version: u64) -> PathBuf {
        self.dir.join(format!("{version}.tar"))
    }

    fn engine_path(&self, version: u64) -> PathBuf {
        self.dir.join(format!("{version}.engine"))
    }

    /// Gives `holder` the storage. If the stored copy cannot be read that is
    /// an error and nobody is given it: an empty copy handed out under the
    /// stored one's version would later be put back over it.
    pub fn take(
        &mut self,
        holder: &str,
        force: bool,
        now: Instant,
    ) -> io::Result<Result<Copy, Refused>> {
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
        let engine = fs::read_to_string(self.engine_path(version)).ok();
        Ok(Ok(Copy {
            version,
            bytes,
            engine: engine.and_then(|name| Engine::new(&name)),
        }))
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
        engine: Option<&Engine>,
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
        // Before the copy is in place. Another's name may be there still, of
        // a copy a person removed.
        match engine {
            Some(engine) => write_private(&self.engine_path(next), engine.as_str().as_bytes())?,
            None => match fs::remove_file(self.engine_path(next)) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
                _ => {}
            },
        }
        fs::rename(&partial, self.path(next))?;
        fs::File::open(&self.dir)?.sync_all()?;
        for old in self.versions().into_iter().skip(KEPT) {
            let _ = fs::remove_file(self.path(old));
            let _ = fs::remove_file(self.engine_path(old));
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

    fn copy(version: u64, bytes: impl Into<Vec<u8>>, engine: Option<&str>) -> Copy {
        Copy {
            version,
            bytes: bytes.into(),
            engine: engine.map(|name| Engine::new(name).unwrap()),
        }
    }

    fn files(dir: &Path) -> Vec<String> {
        let all = fs::read_dir(dir.join("storage/default")).unwrap();
        let mut names: Vec<String> = all
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn the_newest_copies_are_kept_and_a_person_can_go_back_to_one() {
        let (mut shelf, dir) = shelf("kept");
        let now = Instant::now();
        let engine = Engine::new("webkitgtk-2.50.1");
        shelf.take("a", false, now).unwrap().unwrap();
        for base in 0..5 {
            let bytes = format!("copy {}", base + 1);
            let put = shelf.put("a", base, bytes.as_bytes(), engine.as_ref(), now);
            assert_eq!(put.unwrap(), Ok(base + 1));
        }
        let kept = [
            "3.engine", "3.tar", "4.engine", "4.tar", "5.engine", "5.tar",
        ];
        assert_eq!(files(&dir), kept);
        assert_eq!(shelf.version(), 5);

        // Removing the newest file gives the one before, and only that.
        let old = Some("webkitgtk-2.50.1");
        fs::remove_file(dir.join("storage/default/5.tar")).unwrap();
        let taken = shelf.take("a", false, now).unwrap();
        assert_eq!(taken, Ok(copy(4, "copy 4", old)));
        // What the removed one's engine was is not said of the next.
        assert_eq!(shelf.put("a", 4, b"again", None, now).unwrap(), Ok(5));
        let taken = shelf.take("a", false, now).unwrap();
        assert_eq!(taken, Ok(copy(5, "again", None)));
        let kept = ["3.engine", "3.tar", "4.engine", "4.tar", "5.tar"];
        assert_eq!(files(&dir), kept);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_copy_says_which_engine_wrote_it_if_that_was_said() {
        use std::os::unix::fs::PermissionsExt;
        let (mut shelf, dir) = shelf("engine");
        let now = Instant::now();
        let engine = Engine::new("2.50.1");
        assert_eq!(
            shelf.put("a", 0, b"one", engine.as_ref(), now).unwrap(),
            Ok(1)
        );
        let taken = shelf.take("a", false, now).unwrap();
        assert_eq!(taken, Ok(copy(1, "one", Some("2.50.1"))));
        for file in ["1.tar", "1.engine"] {
            let path = dir.join("storage/default").join(file);
            let mode = fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{file}");
        }
        assert_eq!(shelf.put("a", 1, b"two", None, now).unwrap(), Ok(2));
        let taken = shelf.take("a", false, now).unwrap();
        assert_eq!(taken, Ok(copy(2, "two", None)));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_engine_name_is_short_and_plain() {
        assert!(Engine::new("WebKitGTK_2.50-1").is_some());
        assert!(Engine::new(&"a".repeat(64)).is_some());
        for bad in ["", "a b", "a/b", "a\n", "é", &"a".repeat(65)] {
            assert!(Engine::new(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn what_one_window_puts_back_the_next_takes_out() {
        let (mut shelf, dir) = shelf("round");
        let now = Instant::now();
        assert_eq!(
            shelf.take("a", false, now).unwrap(),
            Ok(copy(0, Vec::new(), None))
        );
        assert_eq!(shelf.put("a", 0, b"one", None, now).unwrap(), Ok(1));
        shelf.release("a");
        assert_eq!(
            shelf.take("b", false, now).unwrap(),
            Ok(copy(1, b"one".to_vec(), None))
        );
        assert_eq!(shelf.put("b", 1, b"two", None, now).unwrap(), Ok(2));
        assert_eq!(Shelf::open(&dir, "default").unwrap().version(), 2);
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
            shelf.put("b", 0, b"x", None, now).unwrap(),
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
        assert_eq!(shelf.put("b", 0, b"b's", None, now).unwrap(), Ok(1));
        shelf.release("b");
        assert_eq!(
            shelf.put("a", 0, b"a's", None, now).unwrap(),
            Err(Refused::Stale)
        );
        assert_eq!(
            shelf.take("c", false, now).unwrap(),
            Ok(copy(1, b"b's".to_vec(), None))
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
        assert_eq!(shelf.put("b", 0, b"b's", None, later).unwrap(), Ok(1));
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
