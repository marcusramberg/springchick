//! Where a profile is kept: its cookies in SQLite, beside the authority's
//! certificate and key.

use std::fs;
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};

use crate::jar::Jar;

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
    pub fn jar(&self) -> Result<Jar, String> {
        let blob: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT cookies FROM jar WHERE profile = ?1",
                params![self.profile],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        match blob {
            None => Ok(Jar::new()),
            Some(blob) => Jar::load(&blob).map_err(|why| {
                format!(
                    "the saved cookies of profile {} cannot be read ({why}); \
                     they are left as they are. Use another --profile, or move \
                     profiles.sqlite aside to start without them",
                    self.profile
                )
            }),
        }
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
    fn a_profile_name_is_letters_digits_dash_and_underscore() {
        assert!(profile_ok("default"));
        assert!(profile_ok("work_2-b"));
        for bad in ["", "a/b", "..", "a b", "a.b", &"a".repeat(65)] {
            assert!(!profile_ok(bad), "{bad}");
        }
    }
}
