//! What a tool that runs on the system bus makes of a call that failed.

use std::time::Duration;

/// A call that changes something: polkit answers at once, the rest may not.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// Why a call came to nothing.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// polkit said no.
    Denied,
    Failed,
}

impl From<dbus::Error> for Refusal {
    fn from(error: dbus::Error) -> Self {
        // The last is logind's, where polkit would have had to ask.
        let denied = [
            "PermissionDenied",
            "AccessDenied",
            "NotAuthorized",
            "InteractiveAuthorizationRequired",
        ];
        match error.name() {
            Some(name) if denied.iter().any(|d| name.ends_with(d)) => Refusal::Denied,
            _ => Refusal::Failed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_polkit_s_no_is_a_denial() {
        let error = |name: &str| dbus::Error::new_custom(name, "no");
        assert_eq!(
            Refusal::from(error("org.freedesktop.DBus.Error.AccessDenied")),
            Refusal::Denied
        );
        assert_eq!(
            Refusal::from(error(
                "org.freedesktop.DBus.Error.InteractiveAuthorizationRequired"
            )),
            Refusal::Denied
        );
        assert_eq!(
            Refusal::from(error("org.freedesktop.DBus.Error.ServiceUnknown")),
            Refusal::Failed
        );
    }
}
