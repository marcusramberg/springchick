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

    pub fn jar(&self) -> rusqlite::Result<Jar> {
        let blob: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT cookies FROM jar WHERE profile = ?1",
                params![self.profile],
                |row| row.get(0),
            )
            .optional()?;
        Ok(blob.and_then(|b| Jar::load(&b)).unwrap_or_default())
    }

    pub fn save(&self, jar: &Jar) -> rusqlite::Result<()> {
        self.db.execute(
            "INSERT INTO jar (profile, cookies, saved) VALUES (?1, ?2, unixepoch())
             ON CONFLICT (profile) DO UPDATE SET cookies = ?2, saved = unixepoch()",
            params![self.profile, jar.save()],
        )?;
        Ok(())
    }
}

pub fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("springchick/web-proxy")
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
    file.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::Url;

    #[test]
    fn a_profile_keeps_its_cookies_and_no_one_elses() {
        let dir = std::env::temp_dir().join(format!("sc-web-proxy-test-{}", std::process::id()));
        private_dir(&dir).unwrap();
        let url = Url::parse("https://example.com/").unwrap();

        let work = Store::open(&dir, "work").unwrap();
        let mut jar = work.jar().unwrap();
        jar.incoming(&url, &["sid=abc; HttpOnly".to_owned()], None);
        work.save(&jar).unwrap();

        let mut again = Store::open(&dir, "work").unwrap().jar().unwrap();
        assert_eq!(
            again.outgoing(&url, None).header.as_deref(),
            Some("sid=abc")
        );
        assert_eq!(Store::open(&dir, "home").unwrap().jar().unwrap().len(), 0);

        fs::remove_dir_all(&dir).unwrap();
    }
}
