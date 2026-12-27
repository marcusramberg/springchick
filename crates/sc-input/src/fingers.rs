//! The fingers down on a touchscreen, and the swipe several make together.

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
}
