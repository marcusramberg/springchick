//! The fingers down on a touchscreen, and the swipe several make together.

use crate::thresholds as th;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Role {
    /// Its own, `over` what a swipe moves or not.
    Free {
        over: bool,
    },
    Swiping,
    /// Left down after a swipe, or come down during one.
    Spent,
}

/// What a finger was when it lifted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lift {
    Free,
    /// One of a swipe's, which ends with it.
    Swiping,
    Spent,
}

#[derive(Clone, Debug, Default)]
pub struct Fingers {
    down: Vec<(u64, (f32, f32), Role)>,
    /// How far the swipe has gone since it was last taken, and when.
    moved: Option<((f32, f32), u32)>,
    /// The swiping fingers' mean distance from their middle as they began.
    began_apart: f32,
}

impl Fingers {
    pub fn is_empty(&self) -> bool {
        self.down.is_empty()
    }

    pub fn at(&self, id: u64) -> Option<(f32, f32)> {
        self.down.iter().find(|f| f.0 == id).map(|f| f.1)
    }

    pub fn swiping(&self) -> bool {
        self.down.iter().any(|f| f.2 == Role::Swiping)
    }

    pub fn down(&mut self, id: u64, at: (f32, f32), over: bool) {
        let role = if self.swiping() {
            Role::Spent
        } else {
            Role::Free { over }
        };
        self.down.retain(|f| f.0 != id);
        self.down.push((id, at, role));
    }

    /// `n` fingers are down and no others, each its own and over what a
    /// swipe moves.
    pub fn gathered(&self, n: u32) -> bool {
        self.down.len() == n as usize && self.down.iter().all(|f| f.2 == Role::Free { over: true })
    }

    /// The fingers down swipe together from where they are.
    pub fn begin(&mut self) {
        for f in &mut self.down {
            f.2 = Role::Swiping;
        }
        self.moved = None;
        self.began_apart = self.apart();
    }

    fn apart(&self) -> f32 {
        let at: Vec<(f32, f32)> = self
            .down
            .iter()
            .filter(|f| f.2 == Role::Swiping)
            .map(|f| f.1)
            .collect();
        let n = at.len().max(1) as f32;
        let mid = (
            at.iter().map(|p| p.0).sum::<f32>() / n,
            at.iter().map(|p| p.1).sum::<f32>() / n,
        );
        at.iter()
            .map(|p| (p.0 - mid.0).hypot(p.1 - mid.1))
            .sum::<f32>()
            / n
    }

    /// The px the swiping fingers have each gone from their middle since they
    /// began, between them: negative once they have closed in.
    pub fn spread(&self) -> f32 {
        self.apart() - self.began_apart
    }

    /// True for a finger that is a swipe's or is spent: nothing else gets it.
    pub fn motion(&mut self, id: u64, at: (f32, f32), time: u32) -> bool {
        let swiping = self.down.iter().filter(|f| f.2 == Role::Swiping).count() as f32;
        let Some(f) = self.down.iter_mut().find(|f| f.0 == id) else {
            return false;
        };
        let by = (at.0 - f.1 .0, at.1 - f.1 .1);
        f.1 = at;
        match f.2 {
            Role::Free { .. } => false,
            Role::Spent => true,
            Role::Swiping => {
                let (was, _) = self.moved.unwrap_or_default();
                self.moved = Some(((was.0 + by.0 / swiping, was.1 + by.1 / swiping), time));
                true
            }
        }
    }

    /// How far the swiping fingers have gone between them since the last
    /// call, and when they last moved.
    pub fn take_moved(&mut self) -> Option<((f32, f32), u32)> {
        self.moved.take()
    }

    pub fn up(&mut self, id: u64) -> Lift {
        let Some(i) = self.down.iter().position(|f| f.0 == id) else {
            return Lift::Free;
        };
        match self.down.swap_remove(i).2 {
            Role::Free { .. } => Lift::Free,
            Role::Spent => Lift::Spent,
            Role::Swiping => {
                for f in &mut self.down {
                    f.2 = Role::Spent;
                }
                Lift::Swiping
            }
        }
    }

    pub fn cancel(&mut self) {
        *self = Self::default();
    }
}

/// What fingers that began together are doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moving {
    Swiping,
    Spreading,
    /// Parting, but no further yet than fingers settling on the glass do.
    Unsettled,
}

/// Fingers that part or close further than they travel together are not
/// swiping, and spread once that is `clear` px.
pub fn moving(travel: (f32, f32), spread: f32, clear: f32) -> Moving {
    if spread.abs() <= travel.0.hypot(travel.1) {
        Moving::Swiping
    } else if spread.abs() >= clear {
        Moving::Spreading
    } else {
        Moving::Unsettled
    }
}

/// What a lifting finger makes of two that came down together.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tapped {
    No,
    /// The first of the two lifted, in time and in place.
    Lifting,
    /// Both are up: a tap, midway between where they came down.
    At((f32, f32)),
}

/// Two fingers that come down close together and lift again quickly, where
/// they landed.
#[derive(Clone, Debug, Default)]
pub struct TwoFingerTap {
    down: Vec<(u64, (f32, f32))>,
    /// Where each finger came down since none was, lifted or not.
    landed: Vec<(f32, f32)>,
    since: u32,
    spoilt: bool,
}

impl TwoFingerTap {
    /// `ok` for a finger on what a tap of two may click.
    pub fn down(&mut self, id: u64, at: (f32, f32), time: u32, ok: bool) {
        if self.down.is_empty() {
            *self = Self {
                since: time,
                ..Self::default()
            };
        }
        let far = self
            .landed
            .first()
            .is_some_and(|a| (at.0 - a.0).hypot(at.1 - a.1) > th::TWO_FINGER_TAP_APART_PX);
        self.down.push((id, at));
        self.landed.push(at);
        self.spoilt |= !ok || far || self.landed.len() > 2;
    }

    pub fn motion(&mut self, id: u64, at: (f32, f32)) {
        if let Some((_, from)) = self.down.iter().find(|f| f.0 == id) {
            self.spoilt |= (at.0 - from.0).hypot(at.1 - from.1) > th::TWO_FINGER_TAP_SLOP_PX;
        }
    }

    pub fn up(&mut self, id: u64, time: u32) -> Tapped {
        self.down.retain(|f| f.0 != id);
        self.spoilt |=
            self.landed.len() != 2 || time.wrapping_sub(self.since) > th::TWO_FINGER_TAP_MS;
        match (self.spoilt, self.down.is_empty()) {
            (true, _) => Tapped::No,
            (false, false) => Tapped::Lifting,
            (false, true) => {
                let (a, b) = (self.landed[0], self.landed[1]);
                Tapped::At(((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0))
            }
        }
    }

    pub fn cancel(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn three() -> Fingers {
        let mut f = Fingers::default();
        f.down(0, (100.0, 100.0), true);
        f.down(1, (200.0, 100.0), true);
        f.down(2, (300.0, 100.0), true);
        f
    }

    #[test]
    fn exactly_the_asked_number_of_fingers_gathers() {
        let mut f = Fingers::default();
        f.down(0, (100.0, 100.0), true);
        f.down(1, (200.0, 100.0), true);
        assert!(!f.gathered(3));
        f.down(2, (300.0, 100.0), true);
        assert!(f.gathered(3));
        f.down(3, (400.0, 100.0), true);
        assert!(!f.gathered(3));
    }

    #[test]
    fn a_finger_down_elsewhere_keeps_the_rest_from_gathering() {
        let mut f = Fingers::default();
        f.down(0, (100.0, 100.0), true);
        f.down(1, (200.0, 100.0), false);
        f.down(2, (300.0, 100.0), true);
        assert!(!f.gathered(3));
        f.up(1);
        f.down(3, (400.0, 100.0), true);
        assert!(f.gathered(3));
    }

    #[test]
    fn a_finger_that_is_its_own_keeps_its_motion() {
        let mut f = three();
        assert!(!f.motion(0, (150.0, 100.0), 10));
        assert_eq!(f.take_moved(), None);
        assert_eq!(f.at(0), Some((150.0, 100.0)));
        assert_eq!(f.up(0), Lift::Free);
        assert_eq!(f.at(0), None);
    }

    #[test]
    fn a_swipe_goes_as_far_as_its_fingers_do_between_them() {
        let mut f = three();
        f.motion(0, (130.0, 100.0), 5);
        f.begin();
        assert!(f.motion(0, (160.0, 100.0), 10));
        assert!(f.motion(1, (230.0, 106.0), 10));
        assert!(f.motion(2, (330.0, 100.0), 11));
        assert_eq!(f.take_moved(), Some(((30.0, 2.0), 11)));
        assert_eq!(f.take_moved(), None);
    }

    #[test]
    fn the_first_finger_to_lift_ends_the_swipe_and_the_rest_are_spent() {
        let mut f = three();
        f.begin();
        assert_eq!(f.up(1), Lift::Swiping);
        assert!(!f.swiping());
        assert!(f.motion(0, (150.0, 100.0), 10));
        assert_eq!(f.take_moved(), None);
        assert_eq!(f.up(0), Lift::Spent);
        assert_eq!(f.up(2), Lift::Spent);
    }

    #[test]
    fn a_finger_that_lands_during_a_swipe_has_no_part_in_it() {
        let mut f = three();
        f.begin();
        f.down(3, (400.0, 100.0), true);
        assert!(f.motion(3, (700.0, 100.0), 10));
        assert_eq!(f.take_moved(), None);
        assert_eq!(f.up(3), Lift::Spent);
        assert!(f.swiping());
    }

    #[test]
    fn spent_fingers_do_not_gather_into_another_swipe() {
        let mut f = three();
        f.begin();
        f.up(2);
        f.down(2, (300.0, 100.0), true);
        assert!(!f.gathered(3));
        f.up(0);
        f.up(1);
        f.up(2);
        f.down(0, (100.0, 100.0), true);
        f.down(1, (200.0, 100.0), true);
        f.down(2, (300.0, 100.0), true);
        assert!(f.gathered(3));
    }

    #[test]
    fn a_cancel_lets_every_finger_go() {
        let mut f = three();
        f.begin();
        f.cancel();
        assert!(f.is_empty());
        assert!(!f.swiping());
        assert!(!f.motion(0, (150.0, 100.0), 10));
        assert_eq!(f.up(0), Lift::Free);
    }

    #[test]
    fn fingers_that_travel_together_have_not_spread() {
        let mut f = three();
        f.begin();
        f.motion(0, (100.0, 180.0), 10);
        f.motion(1, (200.0, 180.0), 10);
        f.motion(2, (300.0, 180.0), 10);
        assert_eq!(f.spread(), 0.0);
        let (travel, _) = f.take_moved().unwrap();
        assert_eq!(moving(travel, f.spread(), 80.0), Moving::Swiping);
    }

    #[test]
    fn fingers_that_part_spread_by_how_far_each_goes_from_their_middle() {
        let mut f = three();
        f.begin();
        f.motion(0, (40.0, 100.0), 10);
        f.motion(2, (360.0, 100.0), 10);
        assert_eq!(f.spread(), 40.0);
        f.motion(0, (160.0, 100.0), 20);
        f.motion(2, (240.0, 100.0), 20);
        assert_eq!(f.spread(), -40.0);
    }

    #[test]
    fn a_thumb_that_parts_from_two_fingers_spreads_though_their_middle_moves() {
        let mut f = Fingers::default();
        f.down(0, (0.0, 0.0), true);
        f.down(1, (200.0, -200.0), true);
        f.down(2, (260.0, -180.0), true);
        f.begin();
        f.motion(0, (-70.0, 70.0), 10);
        f.motion(1, (306.0, -306.0), 10);
        f.motion(2, (366.0, -286.0), 10);
        let (travel, _) = f.take_moved().unwrap();
        assert!(travel.0.hypot(travel.1) > 60.0);
        assert_eq!(moving(travel, f.spread(), 80.0), Moving::Spreading);
    }

    #[test]
    fn fingers_settling_as_they_land_have_not_spread_and_may_yet_swipe() {
        assert_eq!(moving((3.0, 4.0), 16.0, 80.0), Moving::Unsettled);
        assert_eq!(moving((3.0, 4.0), -16.0, 80.0), Moving::Unsettled);
        assert_eq!(moving((30.0, 40.0), 16.0, 80.0), Moving::Swiping);
        assert_eq!(moving((30.0, 40.0), -90.0, 80.0), Moving::Spreading);
    }

    fn two_down() -> TwoFingerTap {
        let mut t = TwoFingerTap::default();
        t.down(0, (500.0, 400.0), 1000, true);
        t.down(1, (560.0, 420.0), 1030, true);
        t
    }

    #[test]
    fn two_fingers_down_and_up_tap_midway_between_them() {
        let mut t = two_down();
        t.motion(0, (504.0, 398.0));
        assert_eq!(t.up(1, 1100), Tapped::Lifting);
        assert_eq!(t.up(0, 1120), Tapped::At((530.0, 410.0)));
    }

    #[test]
    fn one_finger_does_not_tap_for_two() {
        let mut t = TwoFingerTap::default();
        t.down(0, (500.0, 400.0), 1000, true);
        assert_eq!(t.up(0, 1050), Tapped::No);
    }

    #[test]
    fn fingers_that_stay_down_too_long_do_not_tap() {
        let mut t = two_down();
        assert_eq!(t.up(1, 1100), Tapped::Lifting);
        assert_eq!(t.up(0, 1000 + th::TWO_FINGER_TAP_MS + 1), Tapped::No);
        let mut t = two_down();
        assert_eq!(t.up(1, 1000 + th::TWO_FINGER_TAP_MS + 1), Tapped::No);
        assert_eq!(t.up(0, 1000 + th::TWO_FINGER_TAP_MS + 2), Tapped::No);
    }

    #[test]
    fn a_finger_that_moves_does_not_tap() {
        let mut t = two_down();
        t.motion(1, (560.0, 420.0 + th::TWO_FINGER_TAP_SLOP_PX + 1.0));
        assert_eq!(t.up(1, 1100), Tapped::No);
        assert_eq!(t.up(0, 1120), Tapped::No);
    }

    #[test]
    fn a_third_finger_spoils_the_tap() {
        let mut t = two_down();
        t.down(2, (620.0, 400.0), 1040, true);
        assert_eq!(t.up(2, 1080), Tapped::No);
        assert_eq!(t.up(1, 1100), Tapped::No);
        assert_eq!(t.up(0, 1120), Tapped::No);
        let mut t = two_down();
        assert_eq!(t.up(1, 1100), Tapped::Lifting);
        t.down(1, (560.0, 420.0), 1150, true);
        assert_eq!(t.up(1, 1200), Tapped::No);
        assert_eq!(t.up(0, 1220), Tapped::No);
    }

    #[test]
    fn a_finger_on_what_takes_no_click_spoils_the_tap() {
        let mut t = TwoFingerTap::default();
        t.down(0, (500.0, 400.0), 1000, true);
        t.down(1, (560.0, 420.0), 1030, false);
        assert_eq!(t.up(1, 1100), Tapped::No);
        assert_eq!(t.up(0, 1120), Tapped::No);
    }

    #[test]
    fn two_hands_far_apart_do_not_tap() {
        let mut t = TwoFingerTap::default();
        t.down(0, (200.0, 400.0), 1000, true);
        t.down(
            1,
            (200.0 + th::TWO_FINGER_TAP_APART_PX + 1.0, 400.0),
            1030,
            true,
        );
        assert_eq!(t.up(1, 1100), Tapped::No);
        assert_eq!(t.up(0, 1120), Tapped::No);
    }

    #[test]
    fn a_tap_follows_a_spoilt_one_once_every_finger_has_lifted() {
        let mut t = two_down();
        t.motion(0, (900.0, 400.0));
        assert_eq!(t.up(0, 1100), Tapped::No);
        assert_eq!(t.up(1, 1120), Tapped::No);
        t.down(0, (500.0, 400.0), 2000, true);
        t.down(1, (560.0, 420.0), 2030, true);
        assert_eq!(t.up(0, 2100), Tapped::Lifting);
        assert_eq!(t.up(1, 2120), Tapped::At((530.0, 410.0)));
    }
}
