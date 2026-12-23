//! The secret a window says to use the proxy. Made on first run and kept
//! beside the authority; whoever reads it is the profile's owner.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use aws_lc_rs::rand;

pub const TOKEN: &str = "token";

/// The token in `dir`, made there if it is missing.
pub fn load_or_make(dir: &Path) -> io::Result<String> {
    let path = dir.join(TOKEN);
    match fs::read_to_string(&path) {
        Ok(text) => {
            let token = text.trim_end_matches(['\n', '\r']);
            if !token_ok(token) {
                return Err(io::Error::other(format!(
                    "{} is not 64 lowercase hex characters",
                    path.display()
                )));
            }
            Ok(token.to_owned())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let token = hex(&random::<32>()?);
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            file.write_all(token.as_bytes())?;
            file.sync_all()?;
            Ok(token)
        }
        Err(err) => Err(err),
    }
}

fn token_ok(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    rand::fill(&mut bytes).map_err(|_| io::Error::other("no random bytes"))?;
    Ok(bytes)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_token_is_made_once_private_and_read_back() {
        let dir = std::env::temp_dir().join(format!("webxy-proxy-token-{}", std::process::id()));
        crate::store::private_dir(&dir).unwrap();
        let first = load_or_make(&dir).unwrap();
        assert!(token_ok(&first));
        let mode = fs::metadata(dir.join(TOKEN)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        fs::write(dir.join(TOKEN), format!("{first}\n")).unwrap();
        assert_eq!(load_or_make(&dir).unwrap(), first);
        fs::write(dir.join(TOKEN), "short").unwrap();
        assert!(load_or_make(&dir).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
