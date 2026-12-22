//! The engine's data folder, packed to travel to the proxy and back.

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

/// Packs the files and folders under `dir`. Anything else there (a socket,
/// a link) stays behind.
pub fn pack(dir: &Path) -> io::Result<Vec<u8>> {
    let mut tar = tar::Builder::new(Vec::new());
    tar.follow_symlinks(false);
    tar.mode(tar::HeaderMode::Deterministic);
    add(&mut tar, dir, Path::new(""))?;
    tar.into_inner()
}

fn add(tar: &mut tar::Builder<Vec<u8>>, from: &Path, name: &Path) -> io::Result<()> {
    let mut entries = fs::read_dir(from)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let kind = entry.file_type()?;
        let name = name.join(entry.file_name());
        if kind.is_dir() {
            tar.append_dir(&name, entry.path())?;
            add(tar, &entry.path(), &name)?;
        } else if kind.is_file() {
            tar.append_path_with_name(entry.path(), &name)?;
        }
    }
    Ok(())
}

/// Where an archive's entry goes under the folder it is unpacked in, or
/// nothing for a name that would lead out of it.
fn inside(name: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in name.components() {
        match part {
            Component::CurDir => {}
            Component::Normal(part) => out.push(part),
            _ => return None,
        }
    }
    Some(out)
}

fn folders(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// Unpacks into `dir`, which must not hold anything yet. The archive is
/// not trusted: only files and folders come out of it, as this user's and
/// for this user alone, and a name that leads out of `dir` refuses it all.
pub fn unpack(bytes: &[u8], dir: &Path) -> io::Result<()> {
    folders(dir)?;
    if bytes.is_empty() {
        return Ok(());
    }
    let mut archive = tar::Archive::new(bytes);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        if !kind.is_dir() && !kind.is_file() {
            continue;
        }
        let name = entry.path()?.into_owned();
        let Some(name) = inside(&name) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} leads out of the folder", name.display()),
            ));
        };
        if name.as_os_str().is_empty() {
            continue;
        }
        let to = dir.join(name);
        if kind.is_dir() {
            folders(&to)?;
            continue;
        }
        if let Some(parent) = to.parent() {
            folders(parent)?;
        }
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&to)?;
        io::copy(&mut entry, &mut file)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    fn scratch(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("webxy-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        base
    }

    #[test]
    fn a_folder_comes_back_as_it_went() {
        let base = scratch("folder");
        let from = base.join("from");
        fs::create_dir_all(from.join("storage/a")).unwrap();
        fs::create_dir_all(from.join("hollow")).unwrap();
        fs::write(from.join("salt"), b"s").unwrap();
        fs::write(from.join("storage/a/db.sqlite3"), b"rows").unwrap();

        let to = base.join("to");
        unpack(&pack(&from).unwrap(), &to).unwrap();
        assert_eq!(fs::read(to.join("salt")).unwrap(), b"s");
        assert_eq!(fs::read(to.join("storage/a/db.sqlite3")).unwrap(), b"rows");
        assert!(to.join("hollow").is_dir());

        let empty = base.join("empty");
        unpack(&[], &empty).unwrap();
        assert_eq!(fs::read_dir(&empty).unwrap().count(), 0);
        let nothing = base.join("nothing");
        unpack(&pack(&empty).unwrap(), &nothing).unwrap();
        assert_eq!(fs::read_dir(&nothing).unwrap().count(), 0);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn only_files_and_folders_are_packed() {
        let base = scratch("pack");
        let from = base.join("from");
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join("kept"), b"k").unwrap();
        std::os::unix::fs::symlink("/etc/passwd", from.join("link")).unwrap();
        std::os::unix::net::UnixListener::bind(from.join("socket")).unwrap();

        let packed = pack(&from).unwrap();
        let names: Vec<PathBuf> = tar::Archive::new(&packed[..])
            .entries()
            .unwrap()
            .map(|entry| entry.unwrap().path().unwrap().into_owned())
            .collect();
        assert_eq!(names, [PathBuf::from("kept")]);
        fs::remove_dir_all(&base).unwrap();
    }

    fn header(kind: tar::EntryType, mode: u32, size: u64) -> tar::Header {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(kind);
        header.set_mode(mode);
        header.set_uid(0);
        header.set_gid(0);
        header.set_size(size);
        header
    }

    #[test]
    fn links_and_devices_in_an_archive_are_left_out_and_modes_are_not_kept() {
        let base = scratch("hostile");
        let mut tar = tar::Builder::new(Vec::new());
        let mut link = header(tar::EntryType::Symlink, 0o777, 0);
        tar.append_link(&mut link, "out", "/etc").unwrap();
        let mut hard = header(tar::EntryType::Link, 0o644, 0);
        tar.append_link(&mut hard, "hard", "/etc/passwd").unwrap();
        let mut device = header(tar::EntryType::Char, 0o666, 0);
        tar.append_data(&mut device, "null", &[][..]).unwrap();
        let mut file = header(tar::EntryType::Regular, 0o6777, 2);
        tar.append_data(&mut file, "./deep/run", &b"hi"[..])
            .unwrap();
        let packed = tar.into_inner().unwrap();

        let to = base.join("to");
        unpack(&packed, &to).unwrap();
        let names: Vec<_> = fs::read_dir(&to)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["deep"]);
        let meta = fs::symlink_metadata(to.join("deep/run")).unwrap();
        assert_eq!(meta.mode() & 0o7777, 0o600);
        assert_eq!(
            fs::symlink_metadata(to.join("deep")).unwrap().mode() & 0o7777,
            0o700
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_name_that_leads_out_of_the_folder_refuses_the_archive() {
        assert_eq!(inside(Path::new("./a/b")), Some(PathBuf::from("a/b")));
        assert_eq!(inside(Path::new(".")), Some(PathBuf::new()));
        assert_eq!(inside(Path::new("../a")), None);
        assert_eq!(inside(Path::new("a/../../b")), None);
        assert_eq!(inside(Path::new("/etc/passwd")), None);

        // The tar crate will not write such a name, so the header is made
        // by hand.
        let base = scratch("escape");
        let mut file = header(tar::EntryType::Regular, 0o644, 1);
        let name = b"../escaped";
        file.as_old_mut().name[..name.len()].copy_from_slice(name);
        file.set_cksum();
        let mut packed = file.as_bytes().to_vec();
        packed.extend_from_slice(b"x");
        packed.resize(512 * 2 + 1024, 0);

        let to = base.join("to");
        assert!(unpack(&packed, &to).is_err());
        assert!(!base.join("escaped").exists());
        fs::remove_dir_all(&base).unwrap();
    }
}
