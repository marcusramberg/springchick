use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::store::{private_dir, profile_ok, write_private, NOT_A_PROFILE};

pub const KEPT: usize = 3;

/// The last few copies of one thing, by number.
pub struct Copies {
    pub dir: PathBuf,
    kind: &'static str,
}

impl Copies {
    pub fn open(state: &Path, what: &str, profile: &str, kind: &'static str) -> io::Result<Self> {
        if !profile_ok(profile) {
            return Err(io::Error::other(NOT_A_PROFILE));
        }
        let all = state.join(what);
        private_dir(&all)?;
        let dir = all.join(profile);
        private_dir(&dir)?;
        Ok(Self { dir, kind })
    }

    /// 0 when there is none.
    pub fn newest(&self) -> io::Result<u64> {
        Ok(self.versions()?.first().copied().unwrap_or(0))
    }

    fn versions(&self) -> io::Result<Vec<u64>> {
        let names: Vec<_> = fs::read_dir(&self.dir)?
            .map(|e| e.map(|e| PathBuf::from(e.file_name())))
            .collect::<io::Result<_>>()?;
        let mut all: Vec<u64> = names
            .iter()
            .filter(|name| name.extension().is_some_and(|kind| kind == self.kind))
            .filter_map(|name| name.file_stem()?.to_str()?.parse().ok())
            .collect();
        all.sort_unstable_by(|a, b| b.cmp(a));
        Ok(all)
    }

    fn path(&self, version: u64) -> PathBuf {
        self.dir.join(format!("{version}.{}", self.kind))
    }

    pub fn read(&self) -> io::Result<Vec<u8>> {
        match self.newest()? {
            0 => Ok(Vec::new()),
            version => fs::read(self.path(version)),
        }
    }

    /// The copies that made room for it are answered.
    pub fn add(&self, bytes: &[u8]) -> io::Result<Vec<u64>> {
        let partial = self.dir.join("incoming");
        write_private(&partial, bytes)?;
        fs::rename(&partial, self.path(self.newest()? + 1))?;
        fs::File::open(&self.dir)?.sync_all()?;
        let mut all = self.versions()?;
        let old = all.split_off(KEPT.min(all.len()));
        for version in &old {
            let _ = fs::remove_file(self.path(*version));
        }
        Ok(old)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_that_cannot_be_listed_are_not_taken_for_none() {
        let dir = std::env::temp_dir().join(format!("webxy-copies-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let copies = Copies::open(&dir, "vault", "default", "kdbx").unwrap();
        assert!(copies.read().unwrap().is_empty());
        fs::remove_dir_all(&dir).unwrap();
        assert!(copies.read().is_err() && copies.add(b"new").is_err());
    }
}
