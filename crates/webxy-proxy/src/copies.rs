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
    pub fn newest(&self) -> u64 {
        self.versions().first().copied().unwrap_or(0)
    }

    fn versions(&self) -> Vec<u64> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut all: Vec<u64> = entries
            .flatten()
            .filter_map(|e| {
                let name = PathBuf::from(e.file_name());
                let kind = name.extension()?;
                let version = name.file_stem()?.to_str()?.parse().ok()?;
                (kind == self.kind).then_some(version)
            })
            .collect();
        all.sort_unstable_by(|a, b| b.cmp(a));
        all
    }

    fn path(&self, version: u64) -> PathBuf {
        self.dir.join(format!("{version}.{}", self.kind))
    }

    pub fn read(&self) -> io::Result<Vec<u8>> {
        match self.newest() {
            0 => Ok(Vec::new()),
            version => fs::read(self.path(version)),
        }
    }

    /// The copies that made room for it are answered.
    pub fn add(&self, bytes: &[u8]) -> io::Result<Vec<u64>> {
        let partial = self.dir.join("incoming");
        write_private(&partial, bytes)?;
        fs::rename(&partial, self.path(self.newest() + 1))?;
        fs::File::open(&self.dir)?.sync_all()?;
        let mut all = self.versions();
        let old = all.split_off(KEPT.min(all.len()));
        for version in &old {
            let _ = fs::remove_file(self.path(*version));
        }
        Ok(old)
    }
}
