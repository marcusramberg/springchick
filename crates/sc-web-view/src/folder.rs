//! The engine's data folder, packed to travel to the proxy and back.

use std::io;
use std::path::Path;

pub fn pack(dir: &Path) -> io::Result<Vec<u8>> {
    let mut tar = tar::Builder::new(Vec::new());
    tar.follow_symlinks(false);
    tar.append_dir_all(".", dir)?;
    tar.into_inner()
}

pub fn unpack(bytes: &[u8], dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    if bytes.is_empty() {
        return Ok(());
    }
    tar::Archive::new(bytes).unpack(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_folder_comes_back_as_it_went() {
        let base = std::env::temp_dir().join(format!("sc-web-folder-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let from = base.join("from");
        fs::create_dir_all(from.join("storage/a")).unwrap();
        fs::write(from.join("salt"), b"s").unwrap();
        fs::write(from.join("storage/a/db.sqlite3"), b"rows").unwrap();

        let to = base.join("to");
        unpack(&pack(&from).unwrap(), &to).unwrap();
        assert_eq!(fs::read(to.join("salt")).unwrap(), b"s");
        assert_eq!(fs::read(to.join("storage/a/db.sqlite3")).unwrap(), b"rows");

        let empty = base.join("empty");
        unpack(&[], &empty).unwrap();
        assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
        fs::remove_dir_all(&base).unwrap();
    }
}
