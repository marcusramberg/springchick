use std::io;
use std::path::Path;

use webxy_state::vault::NONE;
use webxy_way::hash;

use crate::copies::Copies;

/// The shared copy of a password vault, which this proxy cannot open. A copy
/// is known by its hash: a number would come again after a person put an old
/// copy back.
pub struct Vault(Copies);

#[derive(Debug, PartialEq, Eq)]
pub struct Stale;

fn mark(bytes: &[u8]) -> String {
    match bytes {
        [] => NONE.to_owned(),
        bytes => hash(bytes),
    }
}

impl Vault {
    pub fn open(state: &Path, profile: &str) -> io::Result<Self> {
        Copies::open(state, "vault", profile, "kdbx").map(Self)
    }

    /// Nothing when `have` is the newest.
    pub fn get(&self, have: &str) -> io::Result<Option<(String, Vec<u8>)>> {
        let bytes = self.0.read()?;
        let mark = mark(&bytes);
        Ok((mark != have).then_some((mark, bytes)))
    }

    pub fn put(&self, base: &str, bytes: &[u8]) -> io::Result<Result<String, Stale>> {
        if mark(&self.0.read()?) != base {
            return Ok(Err(Stale));
        }
        self.0.add(bytes)?;
        Ok(Ok(mark(bytes)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn vault(name: &str) -> (Vault, PathBuf) {
        let dir = std::env::temp_dir().join(format!("webxy-vault-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        (Vault::open(&dir, "default").unwrap(), dir)
    }

    #[test]
    fn a_vault_changed_since_it_was_fetched_is_not_overwritten() {
        let (vault, dir) = vault("stale");
        assert_eq!(vault.get(NONE).unwrap(), None);
        let first = vault.put(NONE, b"one").unwrap().unwrap();
        assert_eq!(vault.put(NONE, b"other").unwrap(), Err(Stale));
        let second = vault.put(&first, b"two").unwrap().unwrap();
        assert_eq!(vault.put(&first, b"other").unwrap(), Err(Stale));
        assert_eq!(
            vault.get(&first).unwrap(),
            Some((second.clone(), b"two".to_vec()))
        );
        assert_eq!(vault.get(&second).unwrap(), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_old_copy_put_back_is_told_from_the_newer_one_that_had_its_number() {
        let (vault, dir) = vault("back");
        let one = vault.put(NONE, b"one").unwrap().unwrap();
        let two = vault.put(&one, b"two").unwrap().unwrap();
        fs::remove_file(dir.join("vault/default/2.kdbx")).unwrap();
        assert_eq!(vault.put(&two, b"three").unwrap(), Err(Stale));
        assert_eq!(
            vault.get(&two).unwrap(),
            Some((one.clone(), b"one".to_vec()))
        );
        let other = vault.put(&one, b"other").unwrap().unwrap();
        assert_eq!(vault.get(&two).unwrap(), Some((other, b"other".to_vec())));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_last_copies_are_kept_for_their_owner_alone() {
        use std::os::unix::fs::PermissionsExt;
        let (vault, dir) = vault("kept");
        let mut base = NONE.to_owned();
        for n in 1..=5 {
            base = vault
                .put(&base, format!("copy {n}").as_bytes())
                .unwrap()
                .unwrap();
        }
        let all = fs::read_dir(dir.join("vault/default")).unwrap();
        let mut names: Vec<_> = all.map(|e| e.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["3.kdbx", "4.kdbx", "5.kdbx"]);
        for (path, want) in [
            ("vault", 0o700),
            ("vault/default", 0o700),
            ("vault/default/5.kdbx", 0o600),
        ] {
            let mode = fs::metadata(dir.join(path)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, want, "{path}");
        }
        assert!(Vault::open(&dir, "a/b").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_copy_that_cannot_be_read_is_an_error_and_not_an_empty_shelf() {
        let (vault, dir) = vault("unreadable");
        fs::create_dir(dir.join("vault/default/3.kdbx")).unwrap();
        assert!(vault.get(NONE).is_err());
        assert!(vault.put(NONE, b"mine").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
