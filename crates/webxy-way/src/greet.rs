use base64::Engine;

pub const GREETING_MOST: usize = 160;

pub fn window_ok(window: &str) -> bool {
    (1..=64).contains(&window.len())
        && window
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

pub fn greeting(window: &str, token: &str) -> String {
    format!("webxy {window} {token}\n")
}

pub fn greeted(line: &str, token: &str) -> Option<String> {
    let mut words = line.split(' ');
    let (word, window, shown) = (words.next()?, words.next()?, words.next()?);
    let whole = word == "webxy" && words.next().is_none();
    (whole && crate::same(shown, token) && window_ok(window)).then(|| window.to_owned())
}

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
