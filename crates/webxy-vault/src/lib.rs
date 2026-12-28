#![forbid(unsafe_code)]

pub mod flow;
pub mod kdbx;
pub mod names;
pub mod pwdxy;
pub mod refusal;
pub mod secret;
pub mod site;
pub mod sync;
pub mod wire;

use std::path::{Path, PathBuf};

pub fn socket(runtime: &Path) -> PathBuf {
    runtime.join("vault.sock")
}
