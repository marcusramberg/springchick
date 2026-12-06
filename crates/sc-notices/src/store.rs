//! Where notices are kept: SQLite, so they outlive the daemon.

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::{Item, Kind};

/// Notifications and screenshots kept, oldest going first.
pub const KEPT: usize = 200;
/// Copies kept.
pub const CLIPS_KEPT: usize = 50;

const SCHEMA: &str = "
CREATE TABLE items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    source TEXT NOT NULL,
    app TEXT,
    icon TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    actions TEXT NOT NULL,
    urgency INTEGER NOT NULL,
    transient INTEGER NOT NULL,
    pid INTEGER,
    at INTEGER NOT NULL,
    read INTEGER NOT NULL
);
";

const COLUMNS: &str = "id, kind, source, app, icon, title, body, actions, urgency, transient, pid, at, read, parents, path, EXISTS(SELECT 1 FROM thumbs WHERE thumbs.item = items.id)";

/// `seq` is the order they came in, which a replacement joins again at the
/// end under its old id.
const MIGRATIONS: [&str; 3] = [
    "ALTER TABLE items ADD COLUMN parents TEXT NOT NULL DEFAULT '[]';",
    "ALTER TABLE items ADD COLUMN seq INTEGER NOT NULL DEFAULT 0; UPDATE items SET seq = id;",
    "ALTER TABLE items ADD COLUMN path TEXT;
     ALTER TABLE items ADD COLUMN digest INTEGER;
     CREATE TABLE data (
         item INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
         mime TEXT NOT NULL,
         bytes BLOB NOT NULL
     );
     CREATE INDEX data_item ON data(item);
     CREATE TABLE thumbs (
         item INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
         bytes BLOB NOT NULL
     );",
];
const NEXT_SEQ: &str = "(SELECT COALESCE(MAX(seq), 0) + 1 FROM items)";

pub struct Store {
    db: Connection,
}

/// `$XDG_STATE_HOME/sc-notices/notices.db`.
pub fn default_path() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?;
    Some(state.join("sc-notices").join("notices.db"))
}

impl Store {
    /// Opens it, made readable by its user alone: copies can hold anything.
    pub fn open(path: &Path) -> Result<Store, String> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if let Some(dir) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .map_err(|e| format!("{}: {e}", dir.display()))?;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let db = Connection::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        Store::with(db)
    }

    pub fn memory() -> Store {
        Store::with(Connection::open_in_memory().expect("sqlite in memory")).expect("schema")
    }

    fn with(db: Connection) -> Result<Store, String> {
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if version == 0 {
            db.execute_batch(&format!("{SCHEMA} PRAGMA user_version = 1;"))
                .map_err(|e| e.to_string())?;
        }
        let version = version.max(1) as usize;
        for (i, step) in MIGRATIONS.iter().enumerate().skip(version - 1) {
            db.execute_batch(&format!("{step} PRAGMA user_version = {};", i + 2))
                .map_err(|e| e.to_string())?;
        }
        db.execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(|e| e.to_string())?;
        // A transient one lived only as a banner, which is gone.
        db.execute("DELETE FROM items WHERE transient", [])
            .map_err(|e| e.to_string())?;
        Ok(Store { db })
    }

    /// Stores it under a new id, which it then has.
    pub fn insert(&mut self, item: &mut Item) {
        let actions = serde_json::to_string(&item.actions).unwrap_or_default();
        let done = self.db.execute(
            &format!(
                "INSERT INTO items (kind, source, app, icon, title, body, actions, urgency, transient, pid, at, read, parents, path, seq)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, {NEXT_SEQ})"
            ),
            params![
                item.kind.word(),
                item.source,
                item.app,
                item.icon,
                item.title,
                item.body,
                actions,
                item.urgency,
                item.transient,
                item.pid,
                item.at,
                item.read,
                serde_json::to_string(&item.parents).unwrap_or_default(),
                item.path
            ],
        );
        match done {
            Ok(_) => item.id = self.db.last_insert_rowid() as u32,
            Err(e) => eprintln!("sc-notices: storing: {e}"),
        }
    }

    /// Its app sent it again: new content under the same id, unread again
    /// and the newest.
    pub fn replace(&mut self, item: &Item) -> bool {
        let actions = serde_json::to_string(&item.actions).unwrap_or_default();
        self.db
            .execute(
                &format!(
                    "UPDATE items SET source = ?2, app = ?3, icon = ?4, title = ?5, body = ?6,
                     actions = ?7, urgency = ?8, transient = ?9, pid = ?10, parents = ?11,
                     at = ?12, read = 0, seq = {NEXT_SEQ} WHERE id = ?1"
                ),
                params![
                    item.id,
                    item.source,
                    item.app,
                    item.icon,
                    item.title,
                    item.body,
                    actions,
                    item.urgency,
                    item.transient,
                    item.pid,
                    serde_json::to_string(&item.parents).unwrap_or_default(),
                    item.at
                ],
            )
            .is_ok_and(|n| n > 0)
    }

    pub fn get(&self, id: u32) -> Option<Item> {
        self.db
            .query_row(
                &format!("SELECT {COLUMNS} FROM items WHERE id = ?1"),
                [id],
                item,
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Newest first.
    pub fn all(&self) -> Vec<Item> {
        let Ok(mut q) = self.db.prepare(&format!(
            "SELECT {COLUMNS} FROM items ORDER BY seq DESC, id DESC"
        )) else {
            return Vec::new();
        };
        q.query_map([], item)
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    /// The ids that were there.
    pub fn remove(&mut self, ids: &[u32]) -> Vec<u32> {
        ids.iter()
            .copied()
            .filter(|id| {
                self.db
                    .execute("DELETE FROM items WHERE id = ?1", [id])
                    .is_ok_and(|n| n > 0)
            })
            .collect()
    }

    /// The ids that were unread.
    pub fn mark_read(&mut self, ids: &[u32]) -> Vec<u32> {
        ids.iter()
            .copied()
            .filter(|id| {
                self.db
                    .execute("UPDATE items SET read = 1 WHERE id = ?1 AND NOT read", [id])
                    .is_ok_and(|n| n > 0)
            })
            .collect()
    }

    /// Keeps an item's data by type, its thumbnail, and what tells a copy
    /// of the same thing.
    pub fn set_data(
        &mut self,
        id: u32,
        parts: &[(String, Vec<u8>)],
        thumb: Option<&[u8]>,
        digest: u64,
    ) {
        let done = (|| -> rusqlite::Result<()> {
            let tx = self.db.transaction()?;
            for (mime, bytes) in parts {
                tx.execute(
                    "INSERT INTO data (item, mime, bytes) VALUES (?1, ?2, ?3)",
                    params![id, mime, bytes],
                )?;
            }
            if let Some(t) = thumb {
                tx.execute(
                    "INSERT INTO thumbs (item, bytes) VALUES (?1, ?2)",
                    params![id, t],
                )?;
            }
            tx.execute(
                "UPDATE items SET digest = ?2 WHERE id = ?1",
                params![id, digest as i64],
            )?;
            tx.commit()
        })();
        if let Err(e) = done {
            eprintln!("sc-notices: storing data: {e}");
        }
    }

    pub fn data(&self, id: u32) -> Vec<(String, Vec<u8>)> {
        let Ok(mut q) = self
            .db
            .prepare("SELECT mime, bytes FROM data WHERE item = ?1 ORDER BY rowid")
        else {
            return Vec::new();
        };
        q.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    pub fn thumbnail(&self, id: u32) -> Option<Vec<u8>> {
        self.db
            .query_row("SELECT bytes FROM thumbs WHERE item = ?1", [id], |r| {
                r.get(0)
            })
            .optional()
            .ok()
            .flatten()
    }

    /// The item of `kind` holding the same data, if one does.
    pub fn same(&self, kind: Kind, digest: u64) -> Option<u32> {
        self.db
            .query_row(
                "SELECT id FROM items WHERE kind = ?1 AND digest = ?2",
                params![kind.word(), digest as i64],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn last_id(&self) -> u32 {
        self.db
            .query_row("SELECT COALESCE(MAX(id), 0) FROM items", [], |r| r.get(0))
            .unwrap_or(0)
    }

    pub fn clear(&mut self) -> Vec<u32> {
        let ids: Vec<u32> = self.all().iter().map(|i| i.id).collect();
        self.remove(&ids)
    }

    /// Drops the oldest past what is kept: the ids that went.
    pub fn prune(&mut self) -> Vec<u32> {
        let mut gone = Vec::new();
        for (clips, kept) in [(false, KEPT), (true, CLIPS_KEPT)] {
            let cmp = if clips { "=" } else { "!=" };
            let ids: Vec<u32> = self
                .db
                .prepare(&format!(
                    "SELECT id FROM items WHERE kind {cmp} 'clip' ORDER BY seq DESC, id DESC LIMIT -1 OFFSET ?1"
                ))
                .and_then(|mut q| {
                    q.query_map([kept], |r| r.get(0))
                        .map(|rows| rows.flatten().collect())
                })
                .unwrap_or_default();
            gone.extend(self.remove(&ids));
        }
        gone.sort_unstable();
        gone
    }
}

fn item(r: &Row) -> rusqlite::Result<Item> {
    let kind: String = r.get(1)?;
    let actions: String = r.get(7)?;
    let parents: String = r.get(13)?;
    Ok(Item {
        path: r.get(14)?,
        thumb: r.get(15)?,
        id: r.get(0)?,
        kind: Kind::from_word(&kind).unwrap_or(Kind::Notification),
        source: r.get(2)?,
        app: r.get(3)?,
        icon: r.get(4)?,
        title: r.get(5)?,
        body: r.get(6)?,
        actions: serde_json::from_str(&actions).unwrap_or_default(),
        urgency: r.get(8)?,
        transient: r.get(9)?,
        pid: r.get(10)?,
        at: r.get(11)?,
        read: r.get(12)?,
        parents: serde_json::from_str(&parents).unwrap_or_default(),
        live: false,
        earlier: false,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn note(title: &str) -> Item {
        Item {
            id: 0,
            kind: Kind::Notification,
            source: "Telegram".into(),
            app: Some("org.telegram.desktop".into()),
            icon: String::new(),
            title: title.into(),
            body: "body".into(),
            actions: vec![("default".into(), "Open".into())],
            urgency: crate::NORMAL,
            transient: false,
            pid: Some(42),
            parents: vec![7, 3],
            at: 1,
            read: false,
            live: false,
            earlier: false,
            path: None,
            thumb: false,
        }
    }

    #[test]
    fn an_item_goes_in_and_comes_back() {
        let mut s = Store::memory();
        let mut a = note("a");
        s.insert(&mut a);
        assert_eq!(a.id, 1);
        assert_eq!(s.get(1), Some(a));
    }

    #[test]
    fn a_first_version_store_gains_the_parents_column() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(&format!("{SCHEMA} PRAGMA user_version = 1;"))
            .unwrap();
        let mut s = Store::with(db).unwrap();
        let mut a = note("a");
        s.insert(&mut a);
        assert_eq!(s.get(a.id).unwrap().parents, [7, 3]);
    }

    #[test]
    fn an_older_store_keeps_its_order_and_a_replacement_comes_first() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(&format!(
            "{SCHEMA} {} PRAGMA user_version = 2;
             INSERT INTO items (kind, source, icon, title, body, actions, urgency, transient, at, read)
             VALUES ('notification', 's', '', 'a', '', '[]', 1, 0, 1, 0),
                    ('notification', 's', '', 'b', '', '[]', 1, 0, 1, 0);",
            MIGRATIONS[0]
        ))
        .unwrap();
        let mut s = Store::with(db).unwrap();
        s.insert(&mut note("c"));
        let titles = |s: &Store| -> Vec<String> { s.all().into_iter().map(|i| i.title).collect() };
        assert_eq!(titles(&s), ["c", "b", "a"]);
        let mut a = s.get(1).unwrap();
        a.title = "a again".into();
        assert!(s.replace(&a));
        assert_eq!(titles(&s), ["a again", "c", "b"]);
    }

    #[test]
    fn data_and_thumbnails_go_with_their_item() {
        let mut s = Store::memory();
        let mut clip = note("hello");
        clip.kind = Kind::Clip;
        s.insert(&mut clip);
        let parts = vec![
            ("text/plain".to_string(), b"hello".to_vec()),
            ("text/html".to_string(), b"<b>hello</b>".to_vec()),
        ];
        s.set_data(clip.id, &parts, Some(b"png"), 7);
        assert_eq!(s.data(clip.id), parts);
        assert_eq!(s.thumbnail(clip.id), Some(b"png".to_vec()));
        assert!(s.get(clip.id).unwrap().thumb);
        assert_eq!(s.same(Kind::Clip, 7), Some(clip.id));
        assert_eq!(s.same(Kind::Screenshot, 7), None);
        s.remove(&[clip.id]);
        assert!(s.data(clip.id).is_empty());
        assert_eq!(s.thumbnail(clip.id), None);
    }

    #[test]
    fn ids_are_never_reused() {
        let mut s = Store::memory();
        let (mut a, mut b) = (note("a"), note("b"));
        s.insert(&mut a);
        s.remove(&[a.id]);
        s.insert(&mut b);
        assert_eq!(b.id, 2);
    }

    #[test]
    fn newest_comes_first() {
        let mut s = Store::memory();
        for t in ["a", "b", "c"] {
            s.insert(&mut note(t));
        }
        let titles: Vec<_> = s.all().into_iter().map(|i| i.title).collect();
        assert_eq!(titles, ["c", "b", "a"]);
    }

    #[test]
    fn a_replacement_is_unread_again() {
        let mut s = Store::memory();
        let mut a = note("a");
        s.insert(&mut a);
        assert_eq!(s.mark_read(&[a.id]), [a.id]);
        assert!(s.mark_read(&[a.id]).is_empty());
        a.title = "a, edited".into();
        a.at = 9;
        assert!(s.replace(&a));
        let back = s.get(a.id).unwrap();
        assert_eq!((back.title.as_str(), back.at), ("a, edited", 9));
        assert!(!back.read);
    }

    #[test]
    fn the_oldest_go_past_the_limit_per_kind() {
        let mut s = Store::memory();
        for _ in 0..KEPT + 2 {
            s.insert(&mut note("n"));
        }
        let mut clip = note("c");
        clip.kind = Kind::Clip;
        s.insert(&mut clip);
        assert_eq!(s.prune(), [1, 2]);
        assert_eq!(s.all().len(), KEPT + 1);
    }

    #[test]
    fn it_survives_a_reopen_without_its_transient_ones() {
        let dir = std::env::temp_dir().join(format!("sc-notices-test-{}", std::process::id()));
        let path = dir.join("notices.db");
        let mut s = Store::open(&path).unwrap();
        let mut t = note("t");
        t.transient = true;
        s.insert(&mut note("kept"));
        s.insert(&mut t);
        drop(s);
        let s = Store::open(&path).unwrap();
        let titles: Vec<_> = s.all().into_iter().map(|i| i.title).collect();
        assert_eq!(titles, ["kept"]);
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(dir);
    }
}
