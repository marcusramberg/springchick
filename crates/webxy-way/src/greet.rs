//! What is said first on a connection to the proxy, once its certificate
//! has answered: who is asking, and the token. Every request on the
//! connection is then that window's, and none carries the token itself.

use base64::Engine;

/// No greeting is longer.
pub const GREETING_MOST: usize = 160;

/// A window's name to the proxy: 1 to 64 letters, digits and dashes.
pub fn window_ok(window: &str) -> bool {
    (1..=64).contains(&window.len())
        && window
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The line a window opens a connection with.
pub fn greeting(window: &str, token: &str) -> String {
    format!("webxy {window} {token}\n")
}

/// The window a greeting names, if it holds the token. `line` is without
/// its line end.
pub fn greeted(line: &str, token: &str) -> Option<String> {
    let mut words = line.split(' ');
    let (word, window, shown) = (words.next()?, words.next()?, words.next()?);
    let whole = word == "webxy" && words.next().is_none();
    (whole && crate::same(shown, token) && window_ok(window)).then(|| window.to_owned())
}

/// The name a `Proxy-Authorization` header gives, if its password is the
/// secret: how the engine shows the relay that it is this host's.
pub fn basic(header: &str, secret: &str) -> Option<String> {
    let (scheme, rest) = header.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(rest.trim())
        .ok()?;
    let text = String::from_utf8(bytes).ok()?;
    let (name, shown) = text.split_once(':')?;
    crate::same(shown, secret).then(|| name.to_owned())
}
