//! The shell's fixed look: what every program draws alike and no config sets.

/// `foreground` at an alpha, by job.
pub mod wash {
    /// Separators and outlines.
    pub const HAIRLINE: f32 = 0.16;
    /// Resting glass: cards, tiles, fields, an off toggle.
    pub const FILL: f32 = 0.18;
    /// Lit rail ink and a slider's fill.
    pub const LIT: f32 = 0.62;
    /// Rail ink that is on but idle, and a foot's handle.
    pub const IDLE: f32 = 0.35;
    /// Under a finger.
    pub const PRESSED: f32 = 0.25;
    /// A glass key or disc under a finger, over `FILL`.
    pub const HELD: f32 = 0.45;
    /// The home pill.
    pub const PILL: f32 = 0.7;
    /// `background` over what the omnibar covers.
    pub const SCRIM: f32 = 0.3;
    /// `background` over a screen that is kept but no longer live.
    pub const STALE: f32 = 0.5;
}

/// Along the bottom of a phone's Home and of its recents, logical px: a bar
/// over the handle's strip. Home's is the omnibar at rest, the recents' has
/// the rail's icons.
pub mod foot {
    /// The hairline over the bar.
    pub const RULE: f32 = 1.0;
    pub const BAR: f32 = 56.0;
    /// The strip the handle lies in.
    pub const HANDLE: f32 = 20.0;
    pub const HEIGHT: f32 = RULE + BAR + HANDLE;
    /// The handle itself.
    pub const GRIP: (f32, f32) = (108.0, 3.0);
    /// From the bar's ends to what it holds.
    pub const PAD: f32 = 18.0;
}

/// Between windows on a wide output, and from them to the usable area's
/// edges, logical px.
pub const GAP: f32 = 4.0;

/// Width of the rail down the left of a wide output, logical px: the
/// compositor's workspace dots, and sc-bar's status around them.
pub const RAIL: f32 = 32.0;

/// Height of the rail along the top of a phone, logical px: the compositor's
/// clock and status.
pub const RAIL_BAR: f32 = 36.0;

/// The rail's column, logical px from its top: two clock lines, a `GAP`,
/// a line per workspace. Top-anchored, so adding one moves no other dot.
pub mod rail {
    pub const PAD: f32 = 8.0;
    /// From a bar's ends to its clock and its last icon.
    pub const BAR_PAD: f32 = 18.0;
    pub const LINE: f32 = 20.0;
    pub const GAP: f32 = 8.0;
    /// A workspace dot's diameter.
    pub const DOT: f32 = 6.0;
    /// Top of the first workspace's line.
    pub const DOTS_TOP: f32 = PAD + 2.0 * LINE + GAP;

    /// Centre of clock line `i`: 0 the hours, 1 the minutes.
    pub fn clock_y(i: usize) -> f32 {
        PAD + LINE * (i as f32 + 0.5)
    }

    /// Centre of workspace `i`'s dot.
    pub fn dot_y(i: usize) -> f32 {
        DOTS_TOP + LINE * (i as f32 + 0.5)
    }

    /// The volume and brightness meter: the drawers' slider stood up.
    pub const LEVEL_W: f32 = 6.0;
    pub const LEVEL_H: f32 = 150.0;
    /// From the topmost rail icon up to the meter's foot.
    pub const LEVEL_FOOT: f32 = 16.0;
    /// The label's line, and its gap to the track.
    pub const LEVEL_LABEL: f32 = 14.0;
    pub const LEVEL_LABEL_GAP: f32 = 4.0;
}

/// A picture-in-picture panel, logical px.
pub mod pip {
    /// From the corners of the usable area, as windows.
    pub const MARGIN: f32 = super::GAP;
    /// A new panel's width, and the narrowest it resizes to.
    pub const WIDTH: f32 = 320.0;
    pub const MIN_WIDTH: f32 = 160.0;
    /// The tab a stashed panel leaves at the edge.
    pub const TAB: f32 = 14.0;
    /// The border that resizes: this far outside the panel, and inside it.
    pub const GRIP: f32 = 10.0;
    pub const GRIP_INSIDE: f32 = 3.0;
    /// A finger's border.
    pub const GRIP_TOUCH: f32 = 20.0;
    /// A press on the tab that moves less than this brings the panel back.
    pub const TAB_SLOP: f32 = 10.0;
    /// The tab's chevron: its reach across and along the edge as fractions
    /// of the tab's width, and its stroke.
    pub const CHEVRON_ACROSS: f32 = 0.16;
    pub const CHEVRON_ALONG: f32 = 0.32;
    pub const CHEVRON_STROKE: f32 = 1.5;
    /// The shadow: blur sigma, drop, and opacity.
    pub const SHADOW_SIGMA: f32 = 8.0;
    pub const SHADOW_DY: f32 = 3.0;
    pub const SHADOW_ALPHA: f32 = 0.35;
    /// A new panel fades in over this long, seconds.
    pub const FADE_SECS: f32 = 0.15;
}

/// Corner radii, logical px.
pub mod radius {
    /// Windows on a wide output.
    pub const WINDOW: f32 = 4.0;
    /// Keyboard keys.
    pub const KEY: f32 = 6.0;
    /// Menus, popups, cards, small icons and highlights.
    pub const PANEL: f32 = 10.0;
    /// Folders, the dock and control modules: of their own size.
    pub const CONTAINER: f32 = 0.24;
}

#[cfg(test)]
mod tests {
    use super::rail;

    #[test]
    fn the_rail_stacks_the_dots_right_under_the_clock() {
        assert_eq!(rail::clock_y(0), 18.0);
        assert_eq!(rail::clock_y(1), 38.0);
        assert_eq!(rail::dot_y(0), 66.0);
        assert_eq!(rail::dot_y(1) - rail::dot_y(0), rail::LINE);
        assert!(rail::dot_y(0) - rail::DOT / 2.0 > rail::clock_y(1) + rail::LINE / 2.0);
    }
}
