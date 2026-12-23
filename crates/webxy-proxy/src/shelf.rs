use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::store::{private_dir, profile_ok, write_private, NOT_A_PROFILE};

pub const LAPSE: Duration = Duration::from_secs(90);

pub const KEPT: usize = 3;

/// An older engine may not read what a newer one wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Engine(String);

impl Engine {
    pub fn new(name: &str) -> Option<Self> {
        let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_');
        let ok = (1..=64).contains(&name.len()) && name.bytes().all(plain);
        ok.then(|| Self(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Copy {
    pub version: u64,
    pub bytes: Vec<u8>,
    pub engine: Option<Engine>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    Held(String),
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
            return Err(io::Error::other(NOT_A_PROFILE));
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

        let old = Some("webkitgtk-2.50.1");
        fs::remove_file(dir.join("storage/default/5.tar")).unwrap();
        let taken = shelf.take("a", false, now).unwrap();
        assert_eq!(taken, Ok(copy(4, "copy 4", old)));
        assert_eq!(shelf.put("a", 4, b"again", None, now).unwrap(), Ok(5));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_engine_a_removed_copy_left_behind_is_not_said_of_the_next_copy() {
        let (mut shelf, dir) = shelf("leftover");
        let now = Instant::now();
        let engine = Engine::new("webkitgtk-2.50.1");
        for base in 0..2 {
            let put = shelf.put("a", base, b"first", engine.as_ref(), now);
            assert_eq!(put.unwrap(), Ok(base + 1));
        }
        fs::remove_file(dir.join("storage/default/2.tar")).unwrap();
        assert_eq!(files(&dir), ["1.engine", "1.tar", "2.engine"]);
        assert_eq!(shelf.put("a", 1, b"again", None, now).unwrap(), Ok(2));
        let taken = shelf.take("a", false, now).unwrap();
        assert_eq!(taken, Ok(copy(2, "again", None)));
        assert_eq!(files(&dir), ["1.engine", "1.tar", "2.tar"]);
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
    fn a_copy_is_not_put_in_place_before_its_engine_is_written() {
        let (mut shelf, dir) = shelf("engine-first");
        let engine = Engine::new("2.50.1");
        fs::create_dir(dir.join("storage/default/1.engine")).unwrap();
        let put = shelf.put("a", 0, b"one", engine.as_ref(), Instant::now());
        assert!(put.is_err());
        assert_eq!(shelf.version(), 0);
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
        let later = now + LAPSE * 2;
        shelf.take("b", false, later).unwrap().unwrap();
        assert_eq!(shelf.put("b", 0, b"b's", None, later).unwrap(), Ok(1));
        shelf.release("b");
        assert_eq!(shelf.hold("a", Some(0), later), Err(Refused::Stale));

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
    fn a_hold_that_names_no_copy_is_refused_only_while_another_window_has_the_storage() {
        let (mut shelf, dir) = shelf("no-base");
        let now = Instant::now();
        shelf.take("a", false, now).unwrap().unwrap();
        shelf.take("b", true, now).unwrap().unwrap();
        assert_eq!(shelf.put("b", 0, b"b's", None, now).unwrap(), Ok(1));
        let held = Err(Refused::Held("b".to_owned()));
        assert_eq!(shelf.hold("a", None, now), held);
        shelf.release("b");
        assert_eq!(shelf.hold("a", None, now), Ok(()));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_refused_hold_does_not_give_the_window_the_storage() {
        let (mut shelf, dir) = shelf("refused");
        let now = Instant::now();
        assert_eq!(shelf.put("b", 0, b"b's", None, now).unwrap(), Ok(1));
        shelf.release("b");
        assert_eq!(shelf.hold("a", Some(0), now), Err(Refused::Stale));
        assert!(shelf.take("c", false, now).unwrap().is_ok());
        let held = Err(Refused::Held("c".to_owned()));
        assert_eq!(shelf.hold("a", None, now), held);
        assert_eq!(shelf.hold("c", Some(1), now), Ok(()));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_stored_copy_that_cannot_be_read_is_an_error_and_is_not_given_out() {
        let (mut shelf, dir) = shelf("unreadable");
        let now = Instant::now();
        fs::create_dir(dir.join("storage/default/3.tar")).unwrap();
        assert!(shelf.take("a", false, now).is_err());
        assert!(shelf.take("a", true, now).is_err());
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
