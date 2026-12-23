#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::PathBuf;

pub const TOKEN: &str = "token";
pub const PIN: &str = "pin";
pub const AUTHORITY: &str = "ca.pem";

pub const LISTEN: &str = "127.0.0.1:7298";

pub const HEX64: &str = "64 lowercase hex digits";
pub const PROFILE_NAME: &str = "letters, digits, - and _";
pub const NO_CERTIFICATE: &str = "holds no certificate";

pub fn listen() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 7298))
}

pub fn dir_from(state: Option<OsString>, home: Option<OsString>) -> PathBuf {
    let base = state
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("webxy")
}

pub fn dir() -> PathBuf {
    dir_from(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
}

pub fn profile_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn hex64(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn line(text: &str) -> &str {
    text.trim_end_matches(['\n', '\r'])
}

pub fn certificate(pem: &str) -> bool {
    pem.contains("-----BEGIN CERTIFICATE-----")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(text: &str) -> Option<OsString> {
        Some(OsString::from(text))
    }

    #[test]
    fn the_state_folder_is_webxy_under_the_xdg_state_home_or_the_homes_own() {
        assert_eq!(
            dir_from(os("/x/state"), os("/home/fox")),
            PathBuf::from("/x/state/webxy")
        );
        assert_eq!(
            dir_from(os("relative"), os("/home/fox")),
            PathBuf::from("/home/fox/.local/state/webxy")
        );
        assert_eq!(
            dir_from(None, os("/home/fox")),
            PathBuf::from("/home/fox/.local/state/webxy")
        );
        assert_eq!(dir_from(None, None), PathBuf::from("./webxy"));
    }

    #[test]
    fn a_profile_name_is_1_to_64_letters_digits_dashes_and_underscores() {
        assert!(profile_ok("default"));
        assert!(profile_ok("work_2-b"));
        assert!(profile_ok(&"a".repeat(64)));
        for bad in ["", "a/b", "..", "a b", "a.b", "é", &"a".repeat(65)] {
            assert!(!profile_ok(bad), "{bad}");
        }
    }

    #[test]
    fn a_token_or_a_pin_is_64_lowercase_hex_digits_and_nothing_around_them() {
        let hex = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(hex64(hex));
        assert!(!hex64(&hex.to_uppercase()));
        assert!(!hex64(&hex[1..]));
        assert!(!hex64(&format!("{hex}\n")));
        assert!(hex64(line(&format!("{hex}\r\n"))));
        assert!(!hex64(line(&format!(" {hex}\n"))));
    }

    #[test]
    fn the_address_a_proxy_listens_on_when_none_is_named_is_one() {
        assert_eq!(listen().to_string(), LISTEN);
    }

    #[test]
    fn a_certificate_is_known_by_its_pem_line() {
        assert!(certificate("-----BEGIN CERTIFICATE-----\nAA\n"));
        assert!(!certificate("-----BEGIN PRIVATE KEY-----\nAA\n"));
        assert!(!certificate(""));
    }
}
