use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use webxy_state::{device_name, profile_ok, Device, DEVICES, PIN};
use webxy_way::{seal, secret};

use crate::store::{private_dir, write_private};

const MOST: u64 = 256;

#[derive(Clone)]
pub struct Devices {
    dir: PathBuf,
}

pub struct Known {
    pub name: String,
    pub device: Device,
    pub seen: SystemTime,
}

impl Devices {
    pub fn at(state: &Path) -> Self {
        Self {
            dir: state.join(DEVICES),
        }
    }

    pub fn exist(&self) -> bool {
        self.dir.is_dir()
    }

    pub fn make(&self) -> io::Result<()> {
        private_dir(&self.dir)
    }

    pub fn all(&self) -> io::Result<Vec<Known>> {
        let entries = match fs::read_dir(&self.dir) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let known = |entry: fs::DirEntry| {
            let name = entry.file_name().into_string().ok()?;
            let meta = entry.metadata().ok()?;
            if !profile_ok(&name) || !meta.is_file() || meta.len() > MOST {
                return None;
            }
            Some(Known {
                device: Device::parse(&fs::read_to_string(entry.path()).ok()?)?,
                seen: meta.modified().ok()?,
                name,
            })
        };
        let mut all: Vec<Known> = entries.flatten().filter_map(known).collect();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(all)
    }

    pub fn seals(&self) -> io::Result<HashMap<String, String>> {
        let all = self.all()?.into_iter();
        Ok(all.map(|one| (one.device.seal, one.name)).collect())
    }

    /// Never makes the file: the device may have been removed meanwhile.
    pub fn saw(&self, name: &str) {
        if let Ok(file) = fs::OpenOptions::new()
            .append(true)
            .open(self.dir.join(name))
        {
            let _ = file.set_modified(SystemTime::now());
        }
    }

    fn add(&self, name: &str, now: SystemTime) -> io::Result<String> {
        let token = secret()?;
        let device = Device::new(seal(&token), now);
        let name = device_name(name, &device.seal);
        // A dot is in no device's name, so a half-written one is none.
        let partial = self.dir.join(format!(".{name}"));
        write_private(&partial, device.line().as_bytes())?;
        fs::rename(&partial, self.dir.join(name))?;
        Ok(token)
    }

    fn remove(&self, name: &str) -> Result<String, String> {
        let all = self.all().map_err(|e| e.to_string())?;
        let whole = all.iter().filter(|one| one.name == name);
        let short = all.iter().filter(|one| {
            let host = one.name.rsplit_once('-').map(|(host, _)| host);
            host == Some(name)
        });
        let mut found: Vec<&str> = whole.map(|one| one.name.as_str()).collect();
        if found.is_empty() {
            found = short.map(|one| one.name.as_str()).collect();
        }
        match found[..] {
            [one] => fs::remove_file(self.dir.join(one))
                .map(|()| one.to_owned())
                .map_err(|e| format!("{one} is not removed: {e}")),
            [] => Err(format!(
                "no device is called {name}. `webxy-proxy device ls` lists them"
            )),
            _ => Err(format!(
                "{} devices are called {name}: say which, {}",
                found.len(),
                found.join(" or ")
            )),
        }
    }
}

fn ago(then: SystemTime, now: SystemTime) -> String {
    let since = now.duration_since(then).unwrap_or_default().as_secs();
    let (many, unit) = match since {
        0..=59 => return "just now".to_owned(),
        60..=3_599 => (since / 60, "minute"),
        3_600..=86_399 => (since / 3_600, "hour"),
        _ => (since / 86_400, "day"),
    };
    let s = if many == 1 { "" } else { "s" };
    format!("{many} {unit}{s} ago")
}

/// The answer to `webxy-proxy device …`.
pub fn command(state: &Path, words: &[&str], now: SystemTime) -> Result<String, String> {
    let devices = Devices::at(state);
    match words {
        ["ls"] => {
            let all = devices.all().map_err(|e| e.to_string())?;
            if all.is_empty() {
                return Ok("no devices\n".to_owned());
            }
            let line = |one: &Known| {
                let added = SystemTime::UNIX_EPOCH + Duration::from_secs(one.device.added);
                let (added, seen) = (ago(added, now), ago(one.seen, now));
                format!("{}\tadded {added}\tseen {seen}\n", one.name)
            };
            Ok(all.iter().map(line).collect())
        }
        ["add", name] => {
            let pin = fs::read_to_string(state.join(PIN)).ok();
            let Some(pin) = pin.filter(|_| devices.exist()) else {
                return Err(format!(
                    "no webxy-proxy of this version has run with {}: start it first",
                    state.display()
                ));
            };
            let token = devices.add(name, now).map_err(|e| e.to_string())?;
            Ok(format!("WEBXY_TOKEN={token}\nWEBXY_PIN={}\n", pin.trim()))
        }
        ["remove", name] => {
            let gone = devices.remove(name)?;
            Ok(format!("{gone} is removed: its token opens nothing\n"))
        }
        _ => Err("device takes ls, add NAME or remove NAME".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(name: &str) -> (Devices, PathBuf) {
        let dir = std::env::temp_dir().join(format!("webxy-devices-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        private_dir(&dir).unwrap();
        let devices = Devices::at(&dir);
        devices.make().unwrap();
        fs::write(dir.join(PIN), format!("{}\n", "a".repeat(64))).unwrap();
        (devices, dir)
    }

    fn token(said: &str) -> &str {
        let line = said.lines().next().unwrap();
        line.strip_prefix("WEBXY_TOKEN=").unwrap()
    }

    #[test]
    fn a_devices_token_is_said_once_and_kept_only_as_its_seal() {
        let (devices, dir) = state("seal");
        let now = SystemTime::now();
        let said = command(&dir, &["add", "phone"], now).unwrap();
        assert!(said.ends_with(&format!("\nWEBXY_PIN={}\n", "a".repeat(64))));
        let seals = devices.seals().unwrap();
        let name = &seals[&seal(token(&said))];
        let kept = fs::read_to_string(dir.join(DEVICES).join(name)).unwrap();
        assert!(name.starts_with("phone-"));
        assert!(!kept.contains(token(&said)));
        let listed = command(&dir, &["ls"], now).unwrap();
        assert_eq!(listed, format!("{name}\tadded just now\tseen just now\n"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_device_is_removed_by_its_short_name_only_when_one_has_it() {
        let (devices, dir) = state("remove");
        let run = |words: &[&str]| command(&dir, words, SystemTime::now());
        run(&["add", "phone"]).unwrap();
        run(&["add", "laptop"]).unwrap();
        run(&["add", "laptop"]).unwrap();
        assert!(run(&["remove", "phone"]).unwrap().starts_with("phone-"));
        let why = run(&["remove", "laptop"]).unwrap_err();
        assert!(why.starts_with("2 devices are called laptop"), "{why}");
        let first = devices.all().unwrap()[0].name.clone();
        run(&["remove", &first]).unwrap();
        run(&["remove", "laptop"]).unwrap();
        assert_eq!(run(&["ls"]).unwrap(), "no devices\n");
        let why = run(&["remove", "phone"]).unwrap_err();
        assert!(why.starts_with("no device is called phone"), "{why}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn what_is_no_device_in_the_folder_lets_no_one_in() {
        let (devices, dir) = state("strange");
        let line = Device::new(seal("t"), SystemTime::now()).line();
        let at = |name: &str| dir.join(DEVICES).join(name);
        fs::write(at(".phone-123456"), &line).unwrap();
        fs::write(at("long"), format!("{line}{}", " ".repeat(300))).unwrap();
        fs::write(at("empty"), "").unwrap();
        fs::create_dir(at("folder")).unwrap();
        std::os::unix::fs::symlink(at(".phone-123456"), at("link")).unwrap();
        assert!(devices.seals().unwrap().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_device_that_was_removed_is_not_made_again_when_it_is_seen() {
        let (devices, dir) = state("seen");
        devices.saw("phone-123456");
        assert!(!dir.join(DEVICES).join("phone-123456").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_device_is_added_only_where_a_proxy_keeps_devices() {
        let (_, dir) = state("none");
        fs::remove_dir(dir.join(DEVICES)).unwrap();
        let why = command(&dir, &["add", "phone"], SystemTime::now()).unwrap_err();
        assert!(why.contains("start it first"), "{why}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn how_long_ago_is_said_in_its_largest_unit() {
        let then = SystemTime::UNIX_EPOCH;
        let after = |secs| ago(then, then + Duration::from_secs(secs));
        assert_eq!(after(59), "just now");
        assert_eq!(after(60), "1 minute ago");
        assert_eq!(after(7_200), "2 hours ago");
        assert_eq!(after(86_400 * 3), "3 days ago");
        assert_eq!(ago(then + Duration::from_secs(9), then), "just now");
    }
}
