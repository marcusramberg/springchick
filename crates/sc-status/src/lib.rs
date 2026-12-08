//! The status marks shared by sc-bar and the compositor's rail: the battery,
//! the radios and the clock, read over D-Bus and drawn with Skia.
#![forbid(unsafe_code)]

pub mod bus;
pub mod dots;
pub mod rail;
pub mod symbols;

/// What the rail shows besides the clock and the workspaces.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// Percent, and whether it is plugged in. `None` without a battery.
    pub battery: Option<(f32, bool)>,
    /// Signal strength 0..100 while connected.
    pub wifi: Option<u8>,
    /// Signal quality 0..100 of a modem with an unlocked SIM.
    pub cellular: Option<u8>,
    /// Every radio there is turned off.
    pub airplane: bool,
}

impl Status {
    /// On the charger and not yet full, so a phone left docked doesn't fade
    /// for good.
    pub fn charging(&self) -> bool {
        self.battery
            .is_some_and(|(percent, plugged_in)| plugged_in && percent.round() < 100.0)
    }
}
