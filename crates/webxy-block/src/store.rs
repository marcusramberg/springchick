//! A block's page, written through to the plugin's state folder on every
//! change. The server asks for snapshots only around a block's creation and
//! before a planned stop, so after a crash this is what is newest.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::page::Page;

/// The file of a snapshot's folder that holds the page.
pub const SNAPSHOT: &str = "state.json";

/// Writes a file whole or not at all, for its owner alone.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temp = path.with_file_name(format!(".{name}.tmp"));
    let written = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// Where pages are kept: the `state_dir` of the server's hello. Before a
/// hello there is nowhere, and nothing is kept.
#[derive(Debug, Default)]
pub struct Store {
    dir: Option<PathBuf>,
}

impl Store {
    pub fn at(dir: PathBuf) -> Store {
        Store { dir: Some(dir) }
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// A block's file. Its id is `block:<uuid>`; anything that is not a
    /// letter, a digit or `-` becomes `_`, so the name stays in the folder.
    fn path(&self, block: &str) -> Option<PathBuf> {
        let name: String = block
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if name.is_empty() {
            return None;
        }
        Some(self.dir.as_ref()?.join(format!("{name}.json")))
    }

    pub fn write(&self, block: &str, page: &Page) -> io::Result<()> {
        match self.path(block) {
            Some(path) => write_private(&path, page.kept().as_bytes()),
            None => Ok(()),
        }
    }

    pub fn read(&self, block: &str) -> Option<Page> {
        Page::from_kept(&fs::read_to_string(self.path(block)?).ok()?)
    }

    pub fn remove(&self, block: &str) {
        if let Some(path) = self.path(block) {
            let _ = fs::remove_file(path);
        }
    }
}

/// The page a snapshot's folder holds, if it holds one.
pub fn read_snapshot(dir: &Path) -> Option<Page> {
    Page::from_kept(&fs::read_to_string(dir.join(SNAPSHOT)).ok()?)
}

pub fn write_snapshot(dir: &Path, page: &Page) -> io::Result<()> {
    write_private(&dir.join(SNAPSHOT), page.kept().as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    const BLOCK: &str = "block:01a29ee5-465e-7d5c-96c8-0eb6c5c6b718";

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("webxy-block-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_page_is_written_private_read_back_and_removed() {
        let dir = folder("store");
        let store = Store::at(dir.clone());
        let mut page = Page::create(&json!({"url": "https://example.org/"})).unwrap();
        assert_eq!(store.read(BLOCK), None);
        store.write(BLOCK, &page).unwrap();
        let path = dir.join("block_01a29ee5-465e-7d5c-96c8-0eb6c5c6b718.json");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(store.read(BLOCK), Some(page.clone()));
        page.navigate(&json!({"url": "https://rex.example/a"}))
            .unwrap();
        store.write(BLOCK, &page).unwrap();
        assert_eq!(store.read(BLOCK).unwrap().revision, 1);
        // Nothing but the page is left beside it.
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        store.remove(BLOCK);
        assert!(!path.exists());
        store.remove(BLOCK);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_block_id_cannot_name_a_file_outside_the_folder() {
        let store = Store::at(PathBuf::from("/state"));
        assert_eq!(
            store.path("../../etc/passwd"),
            Some(PathBuf::from("/state/______etc_passwd.json"))
        );
        assert_eq!(store.path(""), None);
    }

    #[test]
    fn before_a_hello_nothing_is_kept_and_nothing_fails() {
        let store = Store::default();
        let page = Page::create(&json!({})).unwrap();
        assert!(store.write(BLOCK, &page).is_ok());
        assert_eq!(store.read(BLOCK), None);
        store.remove(BLOCK);
    }

    #[test]
    fn a_snapshot_is_one_file_in_the_folder_the_server_names() {
        let dir = folder("snapshot");
        assert_eq!(read_snapshot(&dir), None);
        let page = Page::create(&json!({"url": "https://example.org/"})).unwrap();
        write_snapshot(&dir, &page).unwrap();
        assert!(dir.join("state.json").exists());
        assert_eq!(read_snapshot(&dir), Some(page));
        fs::write(dir.join("state.json"), "half a pa").unwrap();
        assert_eq!(read_snapshot(&dir), None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
