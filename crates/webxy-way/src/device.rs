use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use webxy_state::{device_name, Device, DEVICES};

use crate::{private, Pin};

/// This machine's tokens for the proxies of others, by their pins.
const SERVERS: &str = "servers";

fn held(here: &Path, pin: &Pin) -> PathBuf {
    here.join(SERVERS).join(pin.hex())
}

/// The token this machine shows a proxy elsewhere. The first time it makes
/// one and `copy` puts its seal among that proxy's devices, which are in the
/// folder `state` there.
pub fn token(
    here: &Path,
    pin: &Pin,
    state: &str,
    copy: impl FnOnce(&Path, &str) -> Result<(), String>,
) -> Result<String, String> {
    let path = held(here, pin);
    let dir = here.join(SERVERS);
    let fail = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    fs::create_dir_all(here).map_err(|e| fail(here, e))?;
    private::claim(&dir)?;
    // Two profiles of one proxy may open at the same time.
    let lock = path.with_extension("lock");
    let lock = private::append(&lock, u64::MAX).map_err(|e| fail(&lock, e))?;
    lock.lock().map_err(|e| fail(&path, e))?;
    match fs::read_to_string(&path) {
        Ok(kept) => {
            return crate::remote::token(&kept)
                .ok_or_else(|| format!("{} holds no token: delete it", path.display()))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(fail(&path, err)),
    }
    let partial = path.with_extension("new");
    let begun = fs::read_to_string(&partial).ok();
    let token = match begun.and_then(|text| crate::remote::token(&text)) {
        Some(token) => token,
        None => {
            let token = crate::secret().map_err(|e| e.to_string())?;
            private::write(&partial, token.as_bytes()).map_err(|e| fail(&partial, e))?;
            token
        }
    };
    let device = Device::new(crate::seal(&token), SystemTime::now());
    let host = fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let name = device_name(&host, &device.seal);
    let card = path.with_extension("card");
    private::write(&card, device.line().as_bytes()).map_err(|e| fail(&card, e))?;
    let copied = copy(&card, &format!("{state}/{DEVICES}/{name}"));
    let _ = fs::remove_file(&card);
    copied
        .map_err(|why| format!("this machine could not be added to the proxy's devices: {why}"))?;
    fs::rename(&partial, &path).map_err(|e| fail(&path, e))?;
    Ok(token)
}

pub fn shut_out(here: &Path, pin: &Pin) -> String {
    format!(
        "the proxy does not let this machine in: it was removed from the proxy's devices. To \
         add it again, delete {}",
        held(here, pin).display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const THERE: &str = "/srv/webxy";

    fn pin(of: &str) -> Pin {
        Pin::of(of.as_bytes())
    }

    fn new_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("webxy-device-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_machine_makes_its_own_token_and_only_its_seal_leaves_it() {
        let dir = new_dir("seal");
        let mut sent = (String::new(), String::new());
        let made = token(&dir, &pin("a"), THERE, |from, to| {
            sent = (fs::read_to_string(from).unwrap(), to.to_owned());
            Ok(())
        })
        .unwrap();
        let device = Device::parse(&sent.0).unwrap();
        assert_eq!(device.seal, crate::seal(&made));
        assert!(!sent.0.contains(&made));
        assert!(sent.1.starts_with("/srv/webxy/devices/"));
        assert!(sent.1.ends_with(&device.seal[..6]));
        let kept = held(&dir, &pin("a"));
        let mode = fs::metadata(&kept).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_machine_adds_itself_once_to_each_proxy() {
        let dir = new_dir("once");
        let first = token(&dir, &pin("a"), THERE, |_, _| Ok(())).unwrap();
        let again = token(&dir, &pin("a"), THERE, |_, _| panic!("added twice"));
        assert_eq!(again.unwrap(), first);
        let other = token(&dir, &pin("b"), THERE, |_, _| Ok(())).unwrap();
        assert_ne!(other, first);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_token_the_proxy_may_not_know_is_not_used_and_is_the_one_told_next_time() {
        let dir = new_dir("untold");
        let mut names = Vec::new();
        let why = token(&dir, &pin("a"), THERE, |_, to| {
            names.push(to.to_owned());
            Err("no way".to_owned())
        });
        assert!(why.unwrap_err().ends_with("no way"));
        assert!(!held(&dir, &pin("a")).exists());
        token(&dir, &pin("a"), THERE, |_, to| {
            names.push(to.to_owned());
            Ok(())
        })
        .unwrap();
        assert_eq!(names[0], names[1]);
        fs::remove_dir_all(&dir).unwrap();
    }
}
