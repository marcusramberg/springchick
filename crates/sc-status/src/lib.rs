//! The status marks shared by sc-bar and the compositor's rail: the battery,
//! the radios and the clock, read over D-Bus and drawn with Skia.
#![forbid(unsafe_code)]

pub mod bus;
pub mod dots;
pub mod icons;
pub mod rail;
pub mod sound;
pub mod symbols;
pub mod tailscale;

/// What the rail shows besides the clock and the workspaces. `None` for
/// what the machine doesn't have.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// Percent, and whether it is plugged in.
    pub battery: Option<(f32, bool)>,
    pub wifi: Option<Wifi>,
    /// Signal quality 0..100 of a modem with an unlocked SIM.
    pub cellular: Option<u8>,
    /// Every radio there is turned off.
    pub airplane: bool,
    /// The connectivity check fails on every connection.
    pub offline: bool,
    pub bluetooth: Option<Bluetooth>,
    pub sound: Option<Sound>,
    pub displays: Option<Displays>,
    pub tailscale: Option<Tailscale>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wifi {
    Off,
    /// On, and not connected.
    Searching,
    Connecting,
    /// Connected at a strength of 0..100; `online` false when the
    /// connectivity check fails.
    Connected {
        strength: u8,
        online: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bluetooth {
    Off,
    Idle,
    Connected,
}

/// The default output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sound {
    /// 1.0 = 100%; over 1 when boosted.
    pub volume: f32,
    pub muted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Displays {
    /// One display, built in or not.
    BuiltIn,
    /// A second display is in use.
    External,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tailscale {
    Off,
    Starting,
    NeedsLogin,
    Running { exit_node: bool },
}

impl Status {
    /// On the charger and not yet full, so a phone left docked doesn't fade
    /// for good.
    pub fn charging(&self) -> bool {
        self.battery
            .is_some_and(|(percent, plugged_in)| plugged_in && percent.round() < 100.0)
    }

    /// Whether anything on the rail moves: the charging dot, or a
    /// connection being made.
    pub fn moving(&self) -> bool {
        self.charging()
            || self.wifi == Some(Wifi::Connecting)
            || self.tailscale == Some(Tailscale::Starting)
    }
}
