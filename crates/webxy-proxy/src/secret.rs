//! The secret a window shows to use the proxy. Made on first run and kept
//! beside the authority; whoever reads it is the profile's owner.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use aws_lc_rs::{constant_time, hmac, rand};
use base64::Engine;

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

/// A nonce `/hello` answers: 16 to 128 letters and digits.
pub fn nonce_ok(nonce: &str) -> bool {
    (16..=128).contains(&nonce.len()) && nonce.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// What only a holder of the token can say of a nonce.
pub fn proof(token: &str, nonce: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes());
    hex(hmac::sign(&key, nonce.as_bytes()).as_ref())
}

fn window_ok(window: &str) -> bool {
    (1..=64).contains(&window.len())
        && window
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The window a `Proxy-Authorization` header names, if it holds the token.
pub fn window(header: Option<&str>, token: &str) -> Option<String> {
    let (scheme, rest) = header?.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(rest.trim())
        .ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let (window, shown) = text.split_once(':')?;
    let same = constant_time::verify_slices_are_equal(shown.as_bytes(), token.as_bytes()).is_ok();
    (same && window_ok(window)).then(|| window.to_owned())
}

#[cfg(test)]
pub fn basic(window: &str, token: &str) -> String {
    let both = format!("{window}:{token}");
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(both)
    )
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

    #[test]
    fn the_proof_is_the_hmac_of_the_nonce_under_the_token() {
        // RFC 4231, test case 2.
        assert_eq!(
            proof("Jefe", "what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn a_nonce_is_sixteen_to_128_letters_and_digits() {
        assert!(nonce_ok("abcdefgh12345678"));
        assert!(!nonce_ok("abcdefgh1234567"));
        assert!(!nonce_ok(&"a".repeat(129)));
        assert!(!nonce_ok("abcdefgh1234567&"));
    }

    #[test]
    fn only_the_token_names_a_window() {
        let token = "a".repeat(64);
        assert_eq!(
            window(Some(&basic("host-12", &token)), &token).as_deref(),
            Some("host-12")
        );
        assert_eq!(window(Some(&basic("w", &"b".repeat(64))), &token), None);
        assert_eq!(window(Some(&basic("w", "")), &token), None);
        assert_eq!(window(Some(&basic("", &token)), &token), None);
        assert_eq!(window(Some(&basic("a/b", &token)), &token), None);
        assert_eq!(window(Some(&basic(&"w".repeat(65), &token)), &token), None);
        assert_eq!(window(Some("Bearer abc"), &token), None);
        assert_eq!(window(None, &token), None);
    }
}
