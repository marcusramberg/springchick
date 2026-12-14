//! One swapchain's flip in flight, kept in step with smithay's own
//! (`GbmBufferedSurface::pending_fb`). It is only cleared together with a
//! `frame_submitted`, so a buffer is never queued behind an unretired flip.

use std::time::{Duration, Instant};

/// A flip with no event after this long counts as landed.
pub const LOST: Duration = Duration::from_millis(500);

/// What `frame_submitted` answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    Retired,
    Nothing,
    /// A flip was retired, and the buffer queued behind it was refused.
    Failed,
}

impl Said {
    pub fn of<U, E>(answer: &Result<Option<U>, E>) -> Self {
        match answer {
            Ok(Some(_)) => Self::Retired,
            Ok(None) => Self::Nothing,
            Err(_) => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Landed {
    /// Not ours: a swapchain since let go.
    Ignored,
    /// The frame is on screen; its presentation feedback is due.
    Shown,
    /// The frame never reached the screen: discard its feedback and repaint.
    Dropped,
}

#[derive(Debug, Default)]
pub struct Flip {
    queued_at: Option<Instant>,
    /// Events stamped before this belong to a flip already given up on.
    stale_before: Option<Duration>,
}

impl Flip {
    pub fn in_flight(&self) -> bool {
        self.queued_at.is_some()
    }

    pub fn queued(&mut self, now: Instant) {
        self.queued_at = Some(now);
    }

    /// How long the flip has been out, once that is past [`LOST`].
    pub fn overdue(&self, now: Instant) -> Option<Duration> {
        let out = now.saturating_duration_since(self.queued_at?);
        (out >= LOST).then_some(out)
    }

    /// The caller has retired the flip itself (lost, or its CRTC went off) at
    /// `at` on the monotonic clock.
    pub fn forget(&mut self, at: Duration) {
        self.queued_at = None;
        self.stale_before = Some(at);
    }

    /// The swapchain is gone, and its flip with it.
    pub fn let_go(&mut self) {
        self.queued_at = None;
    }

    /// `stamp` is the event's time, when the kernel gave a monotonic one.
    pub fn is_stale(&self, stamp: Option<Duration>) -> bool {
        matches!((stamp, self.stale_before), (Some(stamp), Some(before)) if stamp < before)
    }

    pub fn landed(&mut self, said: Said) -> Landed {
        let was = self.queued_at.take().is_some();
        match said {
            Said::Failed => Landed::Dropped,
            Said::Retired => Landed::Shown,
            Said::Nothing if was => Landed::Shown,
            Said::Nothing => Landed::Ignored,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_queued_flip_is_in_flight_until_it_lands() {
        let mut flip = Flip::default();
        assert!(!flip.in_flight());
        flip.queued(Instant::now());
        assert!(flip.in_flight());
        assert_eq!(flip.landed(Said::Retired), Landed::Shown);
        assert!(!flip.in_flight());
    }

    #[test]
    fn an_event_with_nothing_in_flight_is_ignored() {
        let mut flip = Flip::default();
        assert_eq!(flip.landed(Said::Nothing), Landed::Ignored);
    }

    #[test]
    fn a_flip_the_swapchain_knows_but_we_do_not_is_shown() {
        let mut flip = Flip::default();
        assert_eq!(flip.landed(Said::Retired), Landed::Shown);
    }

    #[test]
    fn a_flip_the_swapchain_forgot_still_releases_the_loop() {
        let mut flip = Flip::default();
        flip.queued(Instant::now());
        assert_eq!(flip.landed(Said::Nothing), Landed::Shown);
        assert!(!flip.in_flight());
    }

    #[test]
    fn a_refused_buffer_is_dropped() {
        let mut flip = Flip::default();
        flip.queued(Instant::now());
        assert_eq!(flip.landed(Said::Failed), Landed::Dropped);
        assert!(!flip.in_flight());
    }

    #[test]
    fn overdue_only_past_the_limit() {
        let mut flip = Flip::default();
        let start = Instant::now();
        assert_eq!(flip.overdue(start + LOST), None);
        flip.queued(start);
        assert_eq!(flip.overdue(start + LOST / 2), None);
        assert_eq!(flip.overdue(start + LOST), Some(LOST));
    }

    #[test]
    fn forgetting_frees_the_loop_and_marks_older_events_stale() {
        let mut flip = Flip::default();
        flip.queued(Instant::now());
        flip.forget(Duration::from_secs(10));
        assert!(!flip.in_flight());
        assert!(flip.is_stale(Some(Duration::from_secs(9))));
        assert!(!flip.is_stale(Some(Duration::from_secs(10))));
        assert!(!flip.is_stale(Some(Duration::from_secs(11))));
        assert!(!flip.is_stale(None));
    }

    #[test]
    fn nothing_is_stale_before_a_flip_was_forgotten() {
        let flip = Flip::default();
        assert!(!flip.is_stale(Some(Duration::ZERO)));
    }

    #[test]
    fn letting_go_keeps_the_stale_mark() {
        let mut flip = Flip::default();
        flip.forget(Duration::from_secs(10));
        flip.queued(Instant::now());
        flip.let_go();
        assert!(!flip.in_flight());
        assert!(flip.is_stale(Some(Duration::from_secs(9))));
    }

    #[test]
    fn said_reads_the_swapchain_answer() {
        assert_eq!(Said::of::<(), ()>(&Ok(Some(()))), Said::Retired);
        assert_eq!(Said::of::<(), ()>(&Ok(None)), Said::Nothing);
        assert_eq!(Said::of::<(), ()>(&Err(())), Said::Failed);
    }
}
