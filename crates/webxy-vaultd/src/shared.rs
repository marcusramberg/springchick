//! Carries out what [`Sync`] decides: the files, and who is asked for what.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use webxy_vault::flow::{self, Now};
use webxy_vault::sync::{Do, Event, Memory, Sees, Side, Sync};
use webxy_way::private;

use crate::core::Op;
use crate::drawer::Shown;
use crate::server::{Files, Job};

/// The vault's print is of this much, as in `core/file.cpp`.
const START: u64 = 1024;

type Stat = (u64, i64, i64, u64);

pub struct Shared {
    server: String,
    vault: PathBuf,
    files: Files,
    jobs: Sender<Job>,
    sync: Sync,
}

/// The vault's file, whoever saves it: KeePassXC does too.
pub struct Watched {
    vault: PathBuf,
    stat: Option<Option<Stat>>,
}

pub struct Look {
    pub is_first: bool,
    /// Empty with no vault there.
    pub print: String,
}

fn print(vault: &Path) -> io::Result<String> {
    let mut start = Vec::new();
    File::open(vault)?.take(START).read_to_end(&mut start)?;
    Ok(webxy_way::hash(&start))
}

fn stat(vault: &Path) -> io::Result<Option<Stat>> {
    match fs::metadata(vault) {
        Ok(m) => Ok(Some((m.ino(), m.mtime(), m.mtime_nsec(), m.len()))),
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(why) => Err(why),
    }
}

/// `passwords.from-fox.kdbx`, or the first such name that is free.
fn beside(vault: &Path, word: &str, server: &str) -> PathBuf {
    let stem = vault.file_stem().unwrap_or_default().to_string_lossy();
    let of = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
    let server: String = server.chars().map(of).collect();
    let named = |more: &str| vault.with_file_name(format!("{stem}.{word}-{server}{more}.kdbx"));
    let mut path = named("");
    for number in 2.. {
        if fs::symlink_metadata(&path).is_err() {
            break;
        }
        path = named(&format!("-{number}"));
    }
    path
}

/// The fetched copy, whole and on the disk, in the vault's folder.
fn landed(files: &Files, vault: &Path) -> Result<PathBuf, String> {
    let from = files.incoming();
    let bytes = fs::read(&from).map_err(|e| format!("{}: {e}", from.display()))?;
    let to = vault.with_extension("kdbx.new");
    let write = || {
        let mut file = private::create(&to)?;
        file.write_all(&bytes)?;
        file.sync_all()
    };
    write().map_err(|e| format!("{}: {e}", to.display()))?;
    Ok(to)
}

fn place(files: &Files, vault: &Path, server: &str, kept: Option<Side>) -> Result<(), String> {
    let new = landed(files, vault)?;
    let done = match kept {
        // Neither writes over what is there.
        None => fs::hard_link(&new, vault).and_then(|()| fs::remove_file(&new)),
        Some(Side::Here) => {
            fs::hard_link(&new, beside(vault, "from", server)).and_then(|()| fs::remove_file(&new))
        }
        Some(Side::There) => fs::hard_link(vault, beside(vault, "before", server))
            .and_then(|()| fs::rename(&new, vault)),
    };
    done.map_err(|e| {
        let _ = fs::remove_file(&new);
        format!("{}: {e}", vault.display())
    })
}

impl Watched {
    pub fn new(vault: PathBuf) -> Self {
        Self { vault, stat: None }
    }

    /// Nothing while the file is as it was the last time.
    pub fn look(&mut self) -> Option<Look> {
        let seen = stat(&self.vault).ok()?;
        if self.stat == Some(seen) {
            return None;
        }
        let print = match seen {
            Some(_) => print(&self.vault).ok()?,
            None => String::new(),
        };
        let is_first = self.stat.replace(seen).is_none();
        Some(Look { is_first, print })
    }
}

impl Shared {
    pub fn new(server: String, vault: PathBuf, files: Files, jobs: Sender<Job>) -> Self {
        let memory = fs::read_to_string(files.memory()).unwrap_or_default();
        Self {
            server,
            vault,
            files,
            jobs,
            sync: Sync::new(Memory::read(&memory)),
        }
    }

    pub fn shown(&self, sees: Sees, now: Now) -> Shown {
        Shown {
            server: self.server.clone(),
            view: self.sync.view(sees, now),
            waiting: self.sync.waiting(),
        }
    }

    fn remember(&self, memory: &Memory) -> io::Result<()> {
        let to = self.files.memory();
        let new = to.with_extension("new");
        private::write(&new, memory.text().as_bytes())?;
        fs::rename(new, to)
    }

    /// Answers what the rest of the agent is to hear.
    pub fn on(
        &mut self,
        look: Option<Look>,
        event: Option<Event>,
        sees: Sees,
        now: Now,
        core: &Sender<Op>,
    ) -> Vec<flow::Event> {
        let mut news = Vec::new();
        // What the core answers is about the file as it was before that.
        let looked = look.map(|look| Event::Print(look.print));
        let mut events: Vec<Event> = looked.into_iter().chain(event).collect();
        loop {
            let mut todo = Vec::new();
            for event in events.drain(..) {
                todo.extend(self.sync.on(event, now));
            }
            todo.extend(self.sync.next(sees, now));
            for one in todo {
                match one {
                    Do::Copy => {
                        let _ = core.send(Op::Copy(self.files.outgoing()));
                    }
                    Do::Merge(password) => {
                        let _ = core.send(Op::Merge(self.files.incoming(), password));
                    }
                    Do::Fetch { have } => {
                        let _ = self.jobs.send(Job::Fetch { have });
                    }
                    Do::Send { base } => {
                        let _ = self.jobs.send(Job::Send { base });
                    }
                    Do::Install => events.push(self.placed(None)),
                    Do::Keep(side) => {
                        let placed = self.placed(Some(side));
                        if matches!((side, &placed), (Side::There, Event::Placed(_))) {
                            let _ = core.send(Op::Forget);
                        }
                        events.push(placed);
                    }
                    Do::Shut => news.push(flow::Event::KeyLost),
                    Do::Sent => {
                        let _ = core.send(Op::Sent);
                    }
                    Do::Remember(memory) => {
                        if let Err(why) = self.remember(&memory) {
                            eprintln!("webxy-vaultd: what is on the server was not noted: {why}");
                        }
                    }
                }
            }
            if events.is_empty() {
                return news;
            }
        }
    }

    fn placed(&self, kept: Option<Side>) -> Event {
        let done = place(&self.files, &self.vault, &self.server, kept);
        match done.and_then(|()| print(&self.vault).map_err(|e| e.to_string())) {
            Ok(print) => Event::Placed(print),
            Err(why) => Event::Failed(why),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Trial {
        dir: PathBuf,
        vault: PathBuf,
        files: Files,
    }

    fn file(of: &str) -> Vec<u8> {
        of.as_bytes().to_vec()
    }

    impl Trial {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("vaultd-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir(&dir).unwrap();
            let files = Files::at(&dir.join("state")).unwrap();
            fs::write(files.incoming(), file("theirs")).unwrap();
            let vault = dir.join("passwords.kdbx");
            Self { dir, vault, files }
        }

        fn place(&self, kept: Option<Side>) -> Result<(), String> {
            place(&self.files, &self.vault, "fox", kept)
        }

        fn has(&self) -> Vec<(String, Vec<u8>)> {
            let all = fs::read_dir(&self.dir).unwrap().flatten();
            let mut all: Vec<_> = all
                .filter(|one| one.path().is_file())
                .map(|one| {
                    let name = one.file_name().into_string().unwrap();
                    (name, fs::read(one.path()).unwrap())
                })
                .collect();
            all.sort();
            all
        }
    }

    impl Drop for Trial {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn a_first_vault_is_for_this_user_alone_and_never_put_over_another() {
        let trial = Trial::new("first");
        trial.place(None).unwrap();
        assert_eq!(trial.has(), [("passwords.kdbx".into(), file("theirs"))]);
        assert_eq!(fs::metadata(&trial.vault).unwrap().mode() & 0o777, 0o600);
        fs::write(&trial.vault, file("ours")).unwrap();
        assert!(trial.place(None).is_err());
        assert_eq!(trial.has(), [("passwords.kdbx".into(), file("ours"))]);
    }

    #[test]
    fn each_save_of_the_vault_is_seen_once() {
        let trial = Trial::new("watched");
        let mut watched = Watched::new(trial.vault.clone());
        let mut look = || watched.look().map(|look| (look.is_first, look.print));
        assert_eq!(look(), Some((true, String::new())));
        assert_eq!(look(), None);
        for of in ["ours", "ours, saved again"] {
            fs::write(&trial.vault, file(of)).unwrap();
            assert_eq!(look(), Some((false, webxy_way::hash(&file(of)))));
            assert_eq!(look(), None);
        }
    }

    #[test]
    fn the_vault_that_is_not_kept_stays_as_a_file() {
        for (side, vault, other, name) in [
            (Side::Here, "ours", "theirs", "from"),
            (Side::There, "theirs", "ours", "before"),
        ] {
            let trial = Trial::new(name);
            for _ in 0..2 {
                fs::write(&trial.vault, file("ours")).unwrap();
                trial.place(Some(side)).unwrap();
                fs::write(trial.files.incoming(), file("theirs")).unwrap();
            }
            let expected = [
                (format!("passwords.{name}-fox-2.kdbx"), file(other)),
                (format!("passwords.{name}-fox.kdbx"), file(other)),
                ("passwords.kdbx".into(), file(vault)),
            ];
            assert_eq!(trial.has(), expected);
        }
    }
}
