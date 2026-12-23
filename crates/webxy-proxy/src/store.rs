use std::fs;
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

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

    pub fn save(&self, cookies: &[u8]) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO jar (profile, cookies, saved) VALUES (?1, ?2, unixepoch())
             ON CONFLICT (profile) DO UPDATE SET cookies = ?2, saved = unixepoch()",
            params![self.profile, cookies],
        )?;
        Ok(())
    }
}

fn session_over(saved: i64, now: i64) -> bool {
    u64::try_from(now.saturating_sub(saved)).is_ok_and(|gone| gone >= SESSION_END.as_secs())
}

#[derive(Debug)]
pub struct Claim {
    _file: fs::File,
}

pub use webxy_state::{dir as state_dir, profile_ok};

pub const NOT_A_PROFILE: &str = "not a profile name";

pub fn claim(dir: &Path, profile: &str) -> io::Result<Result<Claim, String>> {
    use std::io::{Read, Seek, Write};
    if !profile_ok(profile) {
        return Err(io::Error::other(NOT_A_PROFILE));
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
    }

    #[test]
    fn a_clock_set_back_ends_no_session() {
        let day = SESSION_END.as_secs() as i64;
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
        let pid = std::process::id().to_string();
        assert_eq!(claim(&dir, "work").unwrap().unwrap_err(), pid);
        let home = claim(&dir, "home").unwrap();
        assert!(home.is_ok());
        drop(first);
        assert!(claim(&dir, "work").unwrap().is_ok());
        assert!(claim(&dir, "a/b").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
