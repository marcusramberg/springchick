//! Navigation feel constants. Distances are fractions of screen height/width.

/// Release below this upward progress returns to the app.
pub const BACK_TO_APP_MAX_PROGRESS: f32 = 0.10;
/// Switcher fan starts fading in at this progress.
pub const SWITCHER_REVEAL_PROGRESS: f32 = 0.12;
/// At/above this progress a release goes home; between SWITCHER_REVEAL and
/// here it settles in the switcher.
pub const HOME_MIN_PROGRESS: f32 = 0.35;
/// Upward velocity (screens/s, negative = up) above which a release goes home
/// regardless of distance.
pub const HOME_FLICK_VELOCITY: f32 = -0.9;
pub const QUICK_SWITCH_PROGRESS: f32 = 0.15;
/// A grab that has risen past this is a swipe up, never a quick-switch. dx is
/// in widths and rise in heights, so on a tall panel a thumb arc would
/// otherwise read as horizontal.
pub const QUICK_SWITCH_MAX_RISE: f32 = 0.04;
pub const QUICK_SWITCH_VELOCITY: f32 = 1.5;

/// Travel from an icon press that still counts as a tap. Pixels, not a
/// fraction: finger jitter doesn't scale with screen size.
pub const ICON_TAP_SLOP_PX: f32 = 12.0;

/// Travel allowed while waiting out a long press.
pub const ICON_HOLD_SLOP_PX: f32 = 32.0;
pub const SWITCHER_TAP_SLOP_PX: f32 = 15.0;

/// Two fingers down and up again within this long are a tap.
pub const TWO_FINGER_TAP_MS: u32 = 300;
/// Travel of either finger that still counts as that tap.
pub const TWO_FINGER_TAP_SLOP_PX: f32 = 32.0;
/// Further apart than this they are two hands, each at something of its own.
pub const TWO_FINGER_TAP_APART_PX: f32 = 400.0;

/// Travel (fraction of width) for a slow page drag to commit.
pub const PAGE_COMMIT_FRAC: f32 = 0.3;
/// Page-drag speed (widths/s) that commits regardless of distance.
pub const PAGE_FLICK_VELOCITY: f32 = 0.7;
/// Minimum travel before speed alone can commit a page flick.
pub const PAGE_FLICK_MIN_FRAC: f32 = 0.04;
/// Fraction of finger travel followed past an end stop. Shared by the page
/// strip and quick-switch stack so both feel the same.
pub const RUBBER_BAND_FOLLOW: f32 = 0.3;
/// Below this width fraction an arrange-mode empty-area release is a tap
/// (exit arrange), not a page swipe.
pub const ARRANGE_PAGE_SWIPE_FRAC: f32 = 0.15;

/// Downward travel on empty Home that opens search; must be mostly vertical.
pub const PULL_DOWN_SEARCH_FRAC: f32 = 0.08;

/// Upward travel on the Home bar that opens the switcher.
pub const BAR_RAISE_FRAC: f32 = 0.08;
/// Rightward travel on the Home bar that slides onto the top card.
pub const BAR_SWITCH_FRAC: f32 = 0.15;
/// Travel along the foot's bar on Home that steps the omnibar's mode.
pub const FOOT_MODE_FRAC: f32 = 0.1;
/// Quick-switch slide fraction needed at release to commit.
pub const QUICK_SWITCH_COMMIT_FRAC: f32 = 0.2;

/// Finger travel (fraction of width) that scrolls the switcher one card.
pub const CARD_SCROLL_PER_INDEX_FRAC: f32 = 0.42;
/// How far ahead (seconds) a released workspace drag is projected before it
/// snaps to the nearest row.
pub const ROW_FLICK_LOOKAHEAD: f32 = 0.2;
/// Holding a switcher card this long picks it up.
pub const CARD_HOLD_MS: u128 = 500;
/// Switcher zoom per halving of the distance between two pinching fingers.
pub const PINCH_ZOOM_PER_OCTAVE: f32 = 1.2;
/// A pinch that moved the zoom this far commits that way from short of half.
pub const PINCH_COMMIT: f32 = 0.15;
pub const PINCH_LEAN: f32 = 0.35;
