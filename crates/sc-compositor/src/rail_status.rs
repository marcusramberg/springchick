//! What the rail shows besides the workspaces: the clock, the displays as
//! the compositor drives them, the robot, the rune and the speaker as their
//! tools have them, and the rest from `sc_status`'s thread, drained once a
//! tick. The thread starts when the rail first shows.

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use sc_status::{Agents, Bluetooth, Displays, Sound, Status};

/// The charging dot's fade and a connection's steps are slow; a few
/// frames a second do.
const FADE_STEP: Duration = Duration::from_millis(1000 / 15);

pub struct RailStatus {
    updates: Option<Receiver<Status>>,
    pub status: Status,
    /// `HH:MM`, local time.
    pub clock: String,
    next_minute: Instant,
    next_fade: Instant,
    epoch: Instant,
    /// `[bar] reduce_motion`: the icons hold still.
    pub reduce_motion: bool,
    /// `[bar] rail`.
    pub order: Option<Vec<sc_config::RailIcon>>,
    /// The displays as the backend drives them, and as the Displays tool
    /// says: `Some(None)` from a tool with nothing to change, which hides
    /// the icon. The tool's word goes first.
    displays: Option<Displays>,
    told_displays: Option<Option<Displays>>,
    agents: Option<Agents>,
    bluetooth: Option<Bluetooth>,
    sound: Option<Sound>,
    switches: bool,
}

impl RailStatus {
    pub fn new(reduce_motion: bool, order: Option<Vec<sc_config::RailIcon>>) -> Self {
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
            order,
            displays: None,
            told_displays: None,
            agents: None,
            bluetooth: None,
            sound: None,
            switches: false,
        }
    }

    fn shown_displays(&self) -> Option<Displays> {
        self.told_displays.unwrap_or(self.displays)
    }

    /// The speaker as the Sound tool last had it, or as the keys just set
    /// it: `None` hides it.
    pub fn set_sound(&mut self, sound: Option<Sound>) -> bool {
        self.sound = sound;
        let changed = self.status.sound != sound;
        self.status.sound = sound;
        changed
    }

    pub fn set_displays(&mut self, displays: Option<Displays>) -> bool {
        self.displays = displays;
        let shown = self.shown_displays();
        let changed = self.status.displays != shown;
        self.status.displays = shown;
        changed
    }

    /// The displays as the Displays tool has them; `None` with no tool to
    /// ask, when the backend's own reading shows.
    pub fn tell_displays(&mut self, told: Option<Option<Displays>>) -> bool {
        self.told_displays = told;
        self.set_displays(self.displays)
    }

    /// The robot as the Agents tool last had it.
    pub fn set_agents(&mut self, agents: Option<Agents>) -> bool {
        self.agents = agents;
        let changed = self.status.agents != agents;
        self.status.agents = agents;
        changed
    }

    /// The rune as the Bluetooth tool last had it.
    pub fn set_bluetooth(&mut self, bluetooth: Option<Bluetooth>) -> bool {
        self.bluetooth = bluetooth;
        let changed = self.status.bluetooth != bluetooth;
        self.status.bluetooth = bluetooth;
        changed
    }

    /// Whether the Switches tool has anything to switch.
    pub fn set_switches(&mut self, switches: bool) -> bool {
        self.switches = switches;
        let changed = self.status.switches != switches;
        self.status.switches = switches;
        changed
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
        let displays = self.told_displays.unwrap_or(self.displays);
        for status in updates.try_iter() {
            let status = Status {
                displays,
                agents: self.agents,
                bluetooth: self.bluetooth,
                sound: self.sound,
                switches: self.switches,
                ..status
            };
            changed |= status != self.status;
            self.status = status;
        }
        if now >= self.next_minute {
            changed |= self.retime(now);
        }
        if self.moving() && now >= self.next_fade {
            self.next_fade = now + FADE_STEP;
            changed = true;
        }
        changed
    }

    /// Reads the clock now and not at the minute's end: the time zone has
    /// changed, or the clock's drawer is showing the seconds go by. `true`
    /// when it reads differently.
    pub fn retime(&mut self, now: Instant) -> bool {
        let (clock, left) = clock();
        let changed = clock != self.clock;
        self.clock = clock;
        self.next_minute = now + left;
        changed
    }

    fn moving(&self) -> bool {
        !self.reduce_motion && self.status.moving()
    }

    /// The time the icons move by, `None` while they hold still.
    pub fn secs(&self, now: Instant) -> Option<f64> {
        self.moving()
            .then(|| now.duration_since(self.epoch).as_secs_f64())
    }
}

/// The time now, and as local time has it.
fn local() -> (libc::time_t, libc::tm) {
    extern "C" {
        fn tzset();
    }
    // SAFETY: plain libc calls on a zeroed out-struct. tzset because
    // localtime_r alone never notices the zone changing.
    unsafe {
        let mut tm = std::mem::zeroed::<libc::tm>();
        tzset();
        let now = libc::time(std::ptr::null_mut());
        libc::localtime_r(&now, &mut tm);
        (now, tm)
    }
}

/// `HH:MM` in local time, and how long until it changes.
fn clock() -> (String, Duration) {
    let (_, tm) = local();
    let left = Duration::from_secs(60 - tm.tm_sec.clamp(0, 59) as u64);
    (format!("{:02}:{:02}", tm.tm_hour, tm.tm_min), left)
}

/// Seconds since 1970 and how far east of UTC local time is, in seconds:
/// the reading the rail's clock is made from, for the drawer under it.
pub fn wall() -> (i64, i32) {
    let (now, tm) = local();
    // `time_t` is not as wide everywhere.
    #[allow(clippy::unnecessary_cast)]
    (now as i64, tm.tm_gmtoff as i32)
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
            order: None,
            displays: None,
            told_displays: None,
            agents: None,
            bluetooth: None,
            sound: None,
            switches: false,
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
            wifi: Some(sc_status::Wifi::Searching),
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
        assert_eq!(rail.secs(now + Duration::from_secs(1)), None);
    }

    #[test]
    fn the_displays_outlast_the_threads_news() {
        let (mut rail, tx) = rail(Status::default());
        let now = Instant::now();
        assert!(rail.set_displays(Some(Displays::EXTERNAL)));
        assert!(!rail.set_displays(Some(Displays::EXTERNAL)));
        tx.send(Status::default()).unwrap();
        assert!(!rail.poll(now, true));
        assert_eq!(rail.status.displays, Some(Displays::EXTERNAL));
    }

    #[test]
    fn the_displays_tool_s_word_goes_before_the_backend_s() {
        use sc_status::Alert;
        let (mut rail, tx) = rail(Status::default());
        rail.set_displays(Some(Displays::BUILT_IN));
        let waiting = Displays {
            external: true,
            alert: Some(Alert::Attention),
        };
        assert!(rail.tell_displays(Some(Some(waiting))));
        // The backend's news doesn't undo it, nor the thread's.
        assert!(!rail.set_displays(Some(Displays::EXTERNAL)));
        tx.send(Status::default()).unwrap();
        rail.poll(Instant::now(), true);
        assert_eq!(rail.status.displays, Some(waiting));
        // Nothing to change: no icon at all.
        assert!(rail.tell_displays(Some(None)));
        assert_eq!(rail.status.displays, None);
        // The tool gone, the backend's reading is back.
        assert!(rail.tell_displays(None));
        assert_eq!(rail.status.displays, Some(Displays::EXTERNAL));
    }

    #[test]
    fn the_robot_outlasts_the_threads_news() {
        let (mut rail, tx) = rail(Status::default());
        let robot = sc_status::Agents {
            lit: true,
            antenna: Some(sc_status::Antenna::NeedsYou),
        };
        assert!(rail.set_agents(Some(robot)));
        assert!(!rail.set_agents(Some(robot)));
        tx.send(Status::default()).unwrap();
        assert!(!rail.poll(Instant::now(), true));
        assert_eq!(rail.status.agents, Some(robot));
        assert!(rail.set_agents(None));
    }

    #[test]
    fn the_rune_outlasts_the_threads_news() {
        let (mut rail, tx) = rail(Status::default());
        let rune = Bluetooth {
            radio: sc_status::Radio::Connected,
            status: Some(sc_status::Alert::Attention),
        };
        assert!(rail.set_bluetooth(Some(rune)));
        assert!(!rail.set_bluetooth(Some(rune)));
        tx.send(Status::default()).unwrap();
        assert!(!rail.poll(Instant::now(), true));
        assert_eq!(rail.status.bluetooth, Some(rune));
        assert!(rail.set_bluetooth(None));
    }

    #[test]
    fn the_speaker_outlasts_the_threads_news() {
        let (mut rail, tx) = rail(Status::default());
        let speaker = Sound {
            volume: 0.58,
            muted: false,
            failed: false,
        };
        assert!(rail.set_sound(Some(speaker)));
        assert!(!rail.set_sound(Some(speaker)));
        tx.send(Status::default()).unwrap();
        assert!(!rail.poll(Instant::now(), true));
        assert_eq!(rail.status.sound, Some(speaker));
        // PipeWire gone, the speaker goes.
        assert!(rail.set_sound(None));
    }

    #[test]
    fn the_clock_reads_hours_and_minutes() {
        let (clock, left) = clock();
        assert_eq!(clock.len(), 5);
        assert_eq!(&clock[2..3], ":");
        assert!((1..=60).contains(&left.as_secs()));
    }

    #[test]
    fn the_clock_read_again_is_the_time_now() {
        let (mut rail, _tx) = rail(Status::default());
        let now = Instant::now();
        rail.retime(now);
        assert_eq!(rail.clock.len(), 5);
        assert!(rail.next_minute > now && rail.next_minute <= now + Duration::from_secs(60));
        // The drawer's reading is the rail's: the same hour and minute,
        // unless the minute turned between the two.
        let (unix, offset) = wall();
        let minutes = (unix + i64::from(offset)).rem_euclid(86_400) / 60;
        let reads = format!("{:02}:{:02}", minutes / 60, minutes % 60);
        assert!(rail.clock == reads || clock().0 == reads);
    }
}
