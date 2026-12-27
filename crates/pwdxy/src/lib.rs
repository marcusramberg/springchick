//! The vault's logins, for a person: what the command, its TUI and the window share.

#![forbid(unsafe_code)]

pub mod agent;
pub mod form;
pub mod list;

use webxy_vault::pwdxy::{Field, CLEARS};

/// What the agent said, as the end of a line of our own.
pub fn because(said: &str) -> String {
    let said = said.strip_suffix('.').unwrap_or(said);
    let mut chars = said.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

pub fn copied(field: Field) -> String {
    match field.is_secret() {
        true => format!(
            "{field} copied · the clipboard clears in {} s",
            CLEARS.as_secs()
        ),
        false => format!("{field} copied"),
    }
}
