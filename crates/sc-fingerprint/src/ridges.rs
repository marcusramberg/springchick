//! fjord's fingerprint: radius, and the degrees each ridge runs from and to,
//! clockwise from three o'clock.

pub const RIDGES: [(f32, f32, f32); 8] = [
    (4.0, 110.0, 430.0),
    (8.0, 130.0, 300.0),
    (8.0, 320.0, 410.0),
    (12.0, 150.0, 390.0),
    (16.0, 160.0, 250.0),
    (16.0, 270.0, 380.0),
    (20.0, 175.0, 365.0),
    (24.0, 195.0, 345.0),
];
/// A finger is narrower than it is long.
pub const SQUEEZE: f32 = 0.8;
