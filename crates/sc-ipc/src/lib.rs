//! The control socket's client side: one line out, one line back. The
//! compositor's end is `sc-compositor`'s `debug_input`. Nothing else, so the
//! bar, the keyboard and the search can use it too.

#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// `SPRINGCHICK_IPC_SOCK`, then legacy `SPRINGCHICK_DEBUG_SOCK`, else
/// `$XDG_RUNTIME_DIR/springchick-ipc.sock` (or `/tmp`).
pub fn socket_path() -> PathBuf {
    if let Ok(p) = std::env::var("SPRINGCHICK_IPC_SOCK") {
        return p.into();
    }
    if let Ok(p) = std::env::var("SPRINGCHICK_DEBUG_SOCK") {
        return p.into();
    }
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(dir).join("springchick-ipc.sock")
}

/// The reply line, `ok…` or `err…`. `Err` is the socket failing. Waits as
/// long as the command takes: a `settle` answers when things have settled.
pub fn send(line: &str) -> Result<String, String> {
    exchange(line, None)
}

/// The reply to `line` minus its `ok`, empty for a bare one. For the shell's
/// clients and completions: `None` on `err` or no compositor, and within half
/// a second, since an event loop or a shell waits on it.
pub fn query(line: &str) -> Option<String> {
    let reply = exchange(line, Some(Duration::from_millis(500))).ok()?;
    Some(reply.strip_prefix("ok")?.trim().to_string())
}

fn exchange(line: &str, timeout: Option<Duration>) -> Result<String, String> {
    // Each line is a verb of its own.
    if line.contains(['\n', '\r']) {
        return Err("a command is one line".to_string());
    }
    let path = socket_path();
    let stream = UnixStream::connect(&path).map_err(|e| {
        format!(
            "cannot connect to {}: {e}\n(is the compositor running?)",
            path.display()
        )
    })?;
    let failed = |what: &str, e: std::io::Error| format!("{what} failed: {e}");
    stream
        .set_read_timeout(timeout)
        .and_then(|()| stream.set_write_timeout(timeout))
        .map_err(|e| failed("timeout", e))?;
    writeln!(&stream, "{line}").map_err(|e| failed("write", e))?;
    let mut reply = String::new();
    BufReader::new(&stream)
        .read_line(&mut reply)
        .map_err(|e| failed("read", e))?;
    Ok(reply.trim().to_string())
}

/// A reply as shown: its ` | `-joined records one per line.
pub fn lines(reply: &str) -> String {
    reply.replace(" | ", "\n")
}

pub fn is_ok(reply: &str) -> bool {
    reply.starts_with("ok")
}
