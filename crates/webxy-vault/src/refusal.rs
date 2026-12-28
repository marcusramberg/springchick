//! KeePassXC's numbers for a refused passkey (`BrowserMessageBuilder.h`) as
//! the names WebAuthn gives a page.

pub const NOT_ALLOWED: &str = "NotAllowedError";
pub const SECURITY: &str = "SecurityError";

/// The vault has a passkey that the page said it knows already.
pub const EXCLUDED: i64 = 21;
const URL: i64 = 25;
const ORIGIN: i64 = 26;
const DOMAIN: i64 = 27;
const RP_ID: i64 = 28;
const ALGORITHM: i64 = 29;
const CHALLENGE: i64 = 32;
const USER_ID: i64 = 33;

pub fn dom_name(code: i64) -> &'static str {
    match code {
        EXCLUDED => "InvalidStateError",
        URL | ORIGIN | DOMAIN | RP_ID => SECURITY,
        ALGORITHM => "NotSupportedError",
        CHALLENGE | USER_ID => "TypeError",
        _ => NOT_ALLOWED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_has_the_name_webauthn_gives_it() {
        assert_eq!(dom_name(21), "InvalidStateError");
        assert_eq!(dom_name(28), "SecurityError");
        assert_eq!(dom_name(29), "NotSupportedError");
        assert_eq!(dom_name(33), "TypeError");
        assert_eq!(dom_name(15), "NotAllowedError");
    }
}
