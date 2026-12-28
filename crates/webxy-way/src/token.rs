use std::io;

use aws_lc_rs::{digest, rand};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn secret() -> io::Result<String> {
    let mut random = [0u8; 32];
    rand::fill(&mut random).map_err(|_| io::Error::other("no random bytes"))?;
    Ok(hex(&random))
}

/// What a proxy keeps of a device's token. Plain SHA-256: a token is 32
/// random bytes, so there is nothing to guess at.
pub fn seal(token: &str) -> String {
    hash(token.as_bytes())
}

pub fn hash(bytes: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, bytes).as_ref())
}
