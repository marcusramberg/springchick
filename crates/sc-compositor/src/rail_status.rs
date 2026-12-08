//! What the rail shows besides the workspaces: the clock, and the battery
//! and radios from `sc_status`'s D-Bus thread, drained once a tick. The
//! thread starts when the rail first shows, so a phone never runs it.

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use sc_status::Status;

/// The charging dot's fade is slow; a few steps a second do.
const FADE_STEP: Duration = Duration::from_millis(1000 / 15);

pub struct RailStatus {
    updates: Option<Receiver<Status>>,
    pub status: Status,
    /// `HH:MM`, local time.
    pub clock: String,
    next_minute: Instant,
    next_fade: Instant,
    epoch: Instant,
    /// `[bar] reduce_motion`: the charging dot holds still.
    pub reduce_motion: bool,
}

impl RailStatus {
    pub fn new(reduce_motion: bool) -> Self {
        let now = Instant::now();
        let (clock, left) = clock();
        RailStatus {
            updates: None,
            status: Status::default(),
            clock,
            next_minute: now + left,
            next_fade: now,
            epoch: now,
            reduce_motion,
        }
    }

    /// Takes what changed since the last tick; `true` when the rail, if
    /// `shown`, looks different now.
    pub fn poll(&mut self, now: Instant, shown: bool) -> bool {
        if !shown {
            return false;
        }
        let updates = self.updates.get_or_insert_with(|| {
            let (tx, updates) = mpsc::channel();
            sc_status::bus::watch(move |status| {
                let _ = tx.send(status);
            });
            updates
        });
        let mut changed = false;
        for status in updates.try_iter() {
            changed |= status != self.status;
            self.status = status;
        }
        if now >= self.next_minute {
            let (clock, left) = clock();
            changed |= clock != self.clock;
            self.clock = clock;
            self.next_minute = now + left;
        }
        if self.fading() && now >= self.next_fade {
            self.next_fade = now + FADE_STEP;
            changed = true;
        }
        changed
    }

    fn fading(&self) -> bool {
        !self.reduce_motion && self.status.charging()
    }

    /// The charging dot's opacity now.
    pub fn fade(&self, now: Instant) -> f32 {
        if self.fading() {
            sc_status::dots::fade(now.duration_since(self.epoch).as_secs_f64())
        } else {
            1.0
        }
    }
}

/// `HH:MM` in local time, and how long until it changes.
fn clock() -> (String, Duration) {
    extern "C" {
        fn tzset();
    }
    // SAFETY: plain libc calls on a zeroed out-struct. tzset because
    // localtime_r alone never notices the zone changing.
    let tm = unsafe {
        let mut tm = std::mem::zeroed::<libc::tm>();
        tzset();
        libc::localtime_r(&libc::time(std::ptr::null_mut()), &mut tm);
        tm
    };
    let left = Duration::from_secs(60 - tm.tm_sec.clamp(0, 59) as u64);
    (format!("{:02}:{:02}", tm.tm_hour, tm.tm_min), left)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rail(status: Status) -> (RailStatus, mpsc::Sender<Status>) {
        let (tx, updates) = mpsc::channel();
        let now = Instant::now();
        let rail = RailStatus {
            updates: Some(updates),
            status,
            clock: "08:48".into(),
            next_minute: now + Duration::from_secs(3600),
            next_fade: now,
            epoch: now,
            reduce_motion: false,
        };
        (rail, tx)
    }

    #[test]
    fn only_news_asks_for_a_frame() {
        let (mut rail, tx) = rail(Status::default());
        let now = Instant::now();
        assert!(!rail.poll(now, true));
        tx.send(Status::default()).unwrap();
        assert!(!rail.poll(now, true));
        let wifi = Status {
            wifi: Some(60),
            ..Status::default()
        };
        tx.send(wifi.clone()).unwrap();
        assert!(rail.poll(now, true));
        assert_eq!(rail.status, wifi);
    }

    #[test]
    fn a_charging_battery_steps_its_fade_unless_motion_is_reduced() {
        let charging = Status {
            battery: Some((50.0, true)),
            ..Status::default()
        };
        let (mut rail, _tx) = rail(charging);
        let now = Instant::now();
        assert!(rail.poll(now, true));
        assert!(!rail.poll(now, true));
        assert!(rail.poll(now + FADE_STEP, true));
        rail.reduce_motion = true;
        assert!(!rail.poll(now + 2 * FADE_STEP, true));
        assert_eq!(rail.fade(now + Duration::from_secs(1)), 1.0);
    }

    #[test]
    fn the_clock_reads_hours_and_minutes() {
        let (clock, left) = clock();
        assert_eq!(clock.len(), 5);
        assert_eq!(&clock[2..3], ":");
        assert!((1..=60).contains(&left.as_secs()));
    }
}
