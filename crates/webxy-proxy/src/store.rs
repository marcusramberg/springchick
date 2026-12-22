//! Where a profile is kept: its cookies in SQLite, beside the authority's
//! certificate and key.

use std::fs;
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};

use crate::jar::{Jar, SESSION_END};

pub struct Store {
    db: Connection,
    profile: String,
}

impl Store {
    pub fn open(dir: &Path, profile: &str) -> rusqlite::Result<Self> {
        let db = Connection::open(dir.join("profiles.sqlite"))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS jar (
                 profile TEXT PRIMARY KEY,
                 cookies BLOB NOT NULL,
                 saved INTEGER NOT NULL
             );",
        )?;
        Ok(Self {
            db,
            profile: profile.to_owned(),
        })
    }

    /// The profile's saved cookies; an empty jar if none were saved. Saved
    /// cookies that cannot be read are an error, not an empty jar: the next
    /// save would write over them.
    ///
    /// Cookies of a browser session that ended while no proxy ran are left
    /// out. When the jar was last used is taken from when it was saved: at
    /// every change to a cookie and at a graceful stop. Use that changed no
    /// cookie before a crash is not seen, so a session may end early.
    pub fn jar(&self) -> Result<Jar, String> {
        let row: Option<(Vec<u8>, i64, i64)> = self
            .db
            .query_row(
                "SELECT cookies, saved, unixepoch() FROM jar WHERE profile = ?1",
                params![self.profile],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((blob, saved, now)) = row else {
            return Ok(Jar::new());
        };
        let mut jar = Jar::load(&blob).map_err(|why| {
            format!(
                "the saved cookies of profile {} cannot be read ({why}); \
                 they are left as they are. Use another --profile, or move \
                 profiles.sqlite aside to start without them",
                self.profile
            )
        })?;
        if session_over(saved, now) {
            jar.end_session();
        }
        Ok(jar)
    }

    /// Saves a jar as [`Jar::save`] wrote it.
    pub fn save(&self, cookies: &[u8]) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO jar (profile, cookies, saved) VALUES (?1, ?2, unixepoch())
             ON CONFLICT (profile) DO UPDATE SET cookies = ?2, saved = unixepoch()",
            params![self.profile, cookies],
        )?;
        Ok(())
    }
}

/// Whether the browser session of a jar saved at `saved` is over at `now`,
/// both in seconds since 1970. A clock set back ends nothing.
fn session_over(saved: i64, now: i64) -> bool {
    u64::try_from(now.saturating_sub(saved)).is_ok_and(|gone| gone >= SESSION_END.as_secs())
}

/// One proxy's claim on a profile, for as long as it is kept. Two proxies
/// on one profile would each keep its cookies in memory and write them
/// whole, the last writer winning, and each hand out the storage as if no
/// other had.
#[derive(Debug)]
pub struct Claim {
    _file: fs::File,
}

/// Claims `profile` in the state folder `dir` for this process. `Err` with
/// who has it (its pid, as far as the file says) when another proxy does.
/// The kernel lets go of the claim when the process ends, however it ends.
pub fn claim(dir: &Path, profile: &str) -> io::Result<Result<Claim, String>> {
    use std::io::{Read, Seek, Write};
    if !profile_ok(profile) {
        return Err(io::Error::other("not a profile name"));
    }
    let locks = dir.join("locks");
    private_dir(&locks)?;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(locks.join(profile))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            let mut who = String::new();
            let _ = file.read_to_string(&mut who);
            return Ok(Err(who.trim().to_owned()));
        }
        Err(fs::TryLockError::Error(err)) => return Err(err),
    }
    file.set_len(0)?;
    file.rewind()?;
    writeln!(file, "{}", std::process::id())?;
    Ok(Ok(Claim { _file: file }))
}

/// Opens `path` in the state folder and waits until no other process has
/// it locked: what is made once there (the authority) is made by one.
pub fn exclusive(path: &Path) -> io::Result<fs::File> {
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)?;
    file.lock()?;
    Ok(file)
}

/// A profile's name is part of a path and a key: letters, digits, `-`, `_`.
pub fn profile_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("webxy")
}

pub fn private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jar::{Carry, Fetch};
    use url::Url;

    #[test]
    fn a_profile_keeps_its_cookies_and_no_one_elses() {
        let dir = std::env::temp_dir().join(format!("webxy-proxy-test-{}", std::process::id()));
        private_dir(&dir).unwrap();
        let url = Url::parse("https://example.com/").unwrap();

        let now = std::time::Instant::now();
        let typed = Fetch {
            safe: true,
            get: true,
            mode: Some("navigate".to_owned()),
            site: Some("none".to_owned()),
            dest: Some("document".to_owned()),
            navigating: true,
        };

        let work = Store::open(&dir, "work").unwrap();
        let mut jar = work.jar().unwrap();
        let line = ["sid=abc; HttpOnly".to_owned()];
        jar.incoming("w", &url, &line, &Carry::default(), now);
        work.save(&jar.save()).unwrap();

        let mut again = Store::open(&dir, "work").unwrap().jar().unwrap();
        assert_eq!(
            again
                .outgoing("w", &url, None, &typed, now)
                .header
                .as_deref(),
            Some("sid=abc")
        );
        assert_eq!(Store::open(&dir, "home").unwrap().jar().unwrap().len(), 0);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_jar_saved_more_than_a_day_ago_loads_without_its_session_cookies() {
        let dir = std::env::temp_dir().join(format!("webxy-proxy-session-{}", std::process::id()));
        private_dir(&dir).unwrap();
        let store = Store::open(&dir, "work").unwrap();
        let mut jar = Jar::new();
        jar.incoming(
            "w",
            &Url::parse("https://example.com/").unwrap(),
            &["sid=abc".to_owned(), "keep=1; Max-Age=864000".to_owned()],
            &Carry::default(),
            std::time::Instant::now(),
        );
        store.save(&jar.save()).unwrap();
        let earlier = |seconds: u64| {
            let sql = "UPDATE jar SET saved = unixepoch() - ?1";
            store.db.execute(sql, params![seconds as i64]).unwrap();
            store.jar().unwrap().len()
        };
        assert_eq!(earlier(SESSION_END.as_secs() / 2), 2);
        assert_eq!(earlier(SESSION_END.as_secs() + 1), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_session_is_over_a_day_after_the_save() {
        let day = SESSION_END.as_secs() as i64;
        assert!(!session_over(1_000, 1_000));
        assert!(!session_over(1_000, 1_000 + day - 1));
        assert!(session_over(1_000, 1_000 + day));
        assert!(!session_over(1_000 + day * 2, 1_000));
    }

    #[test]
    fn saved_cookies_that_cannot_be_read_stop_the_start_and_stay() {
        let dir = std::env::temp_dir().join(format!("webxy-proxy-bad-{}", std::process::id()));
        private_dir(&dir).unwrap();
        let store = Store::open(&dir, "work").unwrap();
        store.save(b"{ not a jar").unwrap();
        let why = store.jar().err().unwrap();
        assert!(why.contains("profile work"), "{why}");
        let kept: Vec<u8> = store
            .db
            .query_row("SELECT cookies FROM jar", [], |row| row.get(0))
            .unwrap();
        assert_eq!(kept, b"{ not a jar");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_profile_is_one_proxy_s_at_a_time() {
        let dir = std::env::temp_dir().join(format!("webxy-proxy-claim-{}", std::process::id()));
        private_dir(&dir).unwrap();
        let first = claim(&dir, "work").unwrap().unwrap();
        // Another proxy on it is told who has it; another profile is free.
        let pid = std::process::id().to_string();
        assert_eq!(claim(&dir, "work").unwrap().unwrap_err(), pid);
        let home = claim(&dir, "home").unwrap();
        assert!(home.is_ok());
        // It is let go with the process, here with the claim.
        drop(first);
        assert!(claim(&dir, "work").unwrap().is_ok());
        assert!(claim(&dir, "a/b").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_profile_name_is_letters_digits_dash_and_underscore() {
        assert!(profile_ok("default"));
        assert!(profile_ok("work_2-b"));
        for bad in ["", "a/b", "..", "a b", "a.b", &"a".repeat(65)] {
            assert!(!profile_ok(bad), "{bad}");
        }
    }
}
