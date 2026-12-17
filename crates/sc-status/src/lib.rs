//! The status marks shared by the lock screen and the compositor's rail: the battery,
//! the radios and the clock, read over D-Bus and drawn with Skia.
#![forbid(unsafe_code)]

pub mod bus;
pub mod dots;
#[cfg(feature = "draw")]
pub mod icons;
#[cfg(feature = "draw")]
pub mod rail;
pub mod sound;
pub mod tailscale;

/// What the rail shows besides the clock and the workspaces. `None` for
/// what the machine doesn't have.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// Percent, and whether it is plugged in.
    pub battery: Option<(f32, bool)>,
    pub wifi: Option<Wifi>,
    /// A modem with an unlocked SIM.
    pub cellular: Option<Cellular>,
    /// Every radio there is turned off.
    pub airplane: bool,
    /// The rune as the Bluetooth tool has it; `None` with no adapter.
    pub bluetooth: Option<Bluetooth>,
    pub sound: Option<Sound>,
    pub displays: Option<Displays>,
    pub tailscale: Option<Tailscale>,
    /// Agents are listed, or the rail lists the robot regardless.
    pub agents: Option<Agents>,
    /// The Switches tool has something to switch.
    pub switches: bool,
}

/// The robot: lit while any agent is listed, its antenna the most serious
/// state one is in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Agents {
    pub lit: bool,
    pub antenna: Option<Antenna>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Antenna {
    Working,
    NeedsYou,
    Failed,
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

/// The mobile radio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cellular {
    Off,
    /// On, and looking for a network.
    Searching,
    /// On, with no network to register with.
    NoService,
    /// Registered, at a signal quality of 0..100.
    Registered {
        quality: u8,
    },
}

/// The rune: off, idle or lit, and coloured all over by its status, as it
/// has no hub for a spot of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bluetooth {
    pub radio: Radio,
    pub status: Option<Alert>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Radio {
    Off,
    Idle,
    Connected,
}

/// What an icon's status says, in the icons' colours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alert {
    /// Blue: under way.
    Progress,
    /// Amber: needs you.
    Attention,
    /// Red: failed.
    Failed,
}

/// The default output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sound {
    /// 1.0 = 100%; over 1 when boosted.
    pub volume: f32,
    pub muted: bool,
    /// The last change came to nothing: the square goes red.
    pub failed: bool,
}

/// The screens: lit while an external one is in use, and the stand's neck
/// carrying how the Displays tool's last switch went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Displays {
    pub external: bool,
    pub alert: Option<Alert>,
}

impl Displays {
    pub const BUILT_IN: Displays = Displays {
        external: false,
        alert: None,
    };
    pub const EXTERNAL: Displays = Displays {
        external: true,
        alert: None,
    };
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
            || self.cellular == Some(Cellular::Searching)
            || self.tailscale == Some(Tailscale::Starting)
    }
}
