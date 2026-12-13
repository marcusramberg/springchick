//! The drawer under the rail's clock: the time with its seconds, this
//! month's calendar and the time elsewhere. No tool is behind it. Its
//! layout and drawing are the controls crates', as the other drawers' are,
//! and here is what only the shell knows: the day the locale's week starts
//! on, `[clock] zones`, and what systemd-timedated says of the time zone
//! and of whether the clock is synced. Opened, closed and drawn by
//! `drawer.rs`.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::Connection;
use dbus::message::MatchRule;
use sc_config::style::rail;
use sc_controls_shell::clock::{Clock, Face, Layout, Moment, Setup, Weekday, Zone};
use sc_controls_shell::Measure;
use sc_layout::Rect;
use tracing::warn;

/// The name the clock's drawer is asked for by, as a tool's is.
pub(crate) const CLOCK: &str = "clock";

/// The lit patch behind the clock while its drawer is open: its two lines,
/// logical px.
const LIT: (f32, f32) = (26.0, 2.0 * rail::LINE);

const TIMEDATE: &str = "org.freedesktop.timedate1";
const TIMEDATE_PATH: &str = "/org/freedesktop/timedate1";
const TIMEOUT: Duration = Duration::from_secs(2);

/// What systemd-timedated has to say.
enum News {
    /// One of its properties changed: the time zone, or whether NTP is on.
    Changed,
    /// Its `NTPSynchronized`, or `None` when it didn't answer.
    Synced(Option<bool>),
}

/// The two threads that listen to timedated and ask it: it sends no signal
/// for `NTPSynchronized`, so that is asked for.
struct Timedate {
    news: Receiver<News>,
    ask: Sender<()>,
}

impl Timedate {
    fn watch() -> Timedate {
        let (tell, news) = mpsc::channel();
        let (ask, asked) = mpsc::channel::<()>();
        let changed = tell.clone();
        thread::spawn(move || {
            let Ok(bus) = Connection::new_system() else {
                return;
            };
            let mut rule =
                MatchRule::new_signal("org.freedesktop.DBus.Properties", "PropertiesChanged");
            rule.path = Some(TIMEDATE_PATH.into());
            let _ = bus.add_match(rule, move |_: (), _, _| changed.send(News::Changed).is_ok());
            while bus.process(Duration::from_secs(3600)).is_ok() {}
        });
        thread::spawn(move || {
            let bus = Connection::new_system().ok();
            // Asking starts timedated; without it there is no answer, and
            // no line about the clock.
            let read = || {
                let timedate = bus.as_ref()?.with_proxy(TIMEDATE, TIMEDATE_PATH, TIMEOUT);
                timedate.get::<bool>(TIMEDATE, "NTPSynchronized").ok()
            };
            while asked.recv().is_ok() {
                asked.try_iter().for_each(drop);
                if tell.send(News::Synced(read())).is_err() {
                    break;
                }
            }
        });
        Timedate { news, ask }
    }
}

pub(crate) struct ClockState {
    /// The open drawer.
    pub open: Option<Clock>,
    setup: Setup,
    /// As timedated last had it. `None` until it answers.
    synced: Option<bool>,
    /// From when the rail first shows.
    timedate: Option<Timedate>,
    /// The second the drawer last showed.
    shown: i64,
}

impl Default for ClockState {
    fn default() -> Self {
        ClockState::new(&sc_config::Clock::default())
    }
}

impl ClockState {
    pub fn new(config: &sc_config::Clock) -> Self {
        ClockState {
            open: None,
            setup: setup(config),
            synced: None,
            timedate: None,
            shown: 0,
        }
    }

    /// `[clock]` as the file has it now.
    pub fn configure(&mut self, config: &sc_config::Clock) {
        self.setup = setup(config);
    }

    /// Opens the drawer, and asks whether the clock is synced.
    pub fn open(&mut self) {
        self.open = Some(Clock::default());
        self.ask();
    }

    fn ask(&self) {
        if let Some(timedate) = &self.timedate {
            let _ = timedate.ask.send(());
        }
    }

    /// Takes timedated's news, listening from when the rail first shows so
    /// that a phone never does. `true` when the time zone may have changed.
    pub fn poll(&mut self, rail_shown: bool) -> bool {
        if self.timedate.is_none() && rail_shown {
            self.timedate = Some(Timedate::watch());
        }
        let Some(timedate) = &self.timedate else {
            return false;
        };
        let mut changed = false;
        for news in timedate.news.try_iter() {
            match news {
                News::Changed => changed = true,
                News::Synced(synced) => self.synced = synced,
            }
        }
        if changed {
            self.ask();
        }
        changed
    }

    /// Whether the open drawer shows a second that has passed, at `unix`.
    pub fn stale(&self, unix: i64) -> bool {
        self.open.is_some() && unix != self.shown
    }

    /// The open drawer at the moment `wall` reads, after `dt` more seconds:
    /// where its parts sit, how far in it is, and whether it is still on
    /// its way. As each minute turns it asks again whether the clock is
    /// synced.
    pub fn view(
        &mut self,
        (unix, offset): (i64, i32),
        dt: f32,
        measure: &dyn Measure,
    ) -> Option<(Layout, (f32, f32), bool)> {
        let clock = self.open.as_mut()?;
        let moving = clock.tick(dt);
        let face = Face::at(Moment { unix, offset }, &self.setup, self.synced);
        let layout = clock.layout(&face, measure);
        let entering = clock.entering();
        if unix != self.shown && unix % 60 == 0 {
            self.ask();
        }
        self.shown = unix;
        Some((layout, entering, moving))
    }
}

/// The patch behind the clock on a rail `width` wide, physical px.
pub(crate) fn lit(width: f32, scale: f32) -> Rect {
    let (w, h) = (LIT.0 * scale, LIT.1 * scale);
    Rect {
        x: ((width - w) / 2.0).round(),
        y: (rail::PAD * scale).round(),
        w,
        h,
    }
}

/// How far down the rail a press is still on the clock, logical px: its
/// two lines and half the gap to the first dot.
pub(crate) const REACH: f32 = rail::DOTS_TOP - rail::GAP / 2.0;

/// What the drawer needs that the clock on the wall doesn't say. A zone the
/// tz database doesn't have is left out, and said once.
fn setup(config: &sc_config::Clock) -> Setup {
    let zone = |(id, name): &(String, Option<String>)| {
        let zone = Zone::new(id, name.as_deref());
        if zone.is_none() {
            warn!(zone = id, "unknown time zone in [clock] zones, ignored");
        }
        zone
    };
    Setup {
        first: first_weekday(),
        zones: config.zones.iter().filter_map(zone).collect(),
    }
}

/// The day the locale's week starts on: `LC_TIME`'s `first_weekday`.
/// Monday with no locale named, since C's Sunday is nobody's choice, and
/// where libc doesn't say.
fn first_weekday() -> Weekday {
    let set = |name: &&str| std::env::var(name).ok().filter(|v| !v.is_empty());
    match ["LC_ALL", "LC_TIME", "LANG"]
        .iter()
        .find_map(set)
        .as_deref()
    {
        None | Some("C" | "POSIX") => Weekday::Mon,
        Some(_) => langinfo().unwrap_or(Weekday::Mon),
    }
}

/// `LC_TIME`'s week, as glibc keeps it.
#[cfg(target_env = "gnu")]
fn langinfo() -> Option<Weekday> {
    /// `_NL_TIME_WEEK_1STDAY` and `_NL_TIME_FIRST_WEEKDAY` of glibc's
    /// `<langinfo.h>`, which the libc crate leaves out.
    const WEEK_1STDAY: libc::nl_item = 0x2_0066;
    const FIRST_WEEKDAY: libc::nl_item = 0x2_0068;
    // SAFETY: a locale object of its own, so no other thread's `setlocale`
    // is disturbed; the strings are read before it is freed. The first
    // item is a number in a pointer's place, and the second one byte.
    unsafe {
        let locale = libc::newlocale(libc::LC_TIME_MASK, c"".as_ptr(), std::ptr::null_mut());
        if locale.is_null() {
            return None;
        }
        let origin = libc::nl_langinfo_l(WEEK_1STDAY, locale) as usize as u32;
        let first = *libc::nl_langinfo_l(FIRST_WEEKDAY, locale) as u8;
        libc::freelocale(locale);
        Some(week_start(origin, first))
    }
}

#[cfg(not(target_env = "gnu"))]
fn langinfo() -> Option<Weekday> {
    None
}

/// glibc counts `first_weekday` from 1 on the day of the week `week-1stday`
/// fell on: 19971130 was a Sunday, 19971201 a Monday.
#[cfg_attr(not(target_env = "gnu"), allow(dead_code))]
fn week_start(origin: u32, first: u8) -> Weekday {
    // Days after Monday, as `Weekday` counts them.
    let origin = if origin == 19_971_201 { 0 } else { 6 };
    let day = (origin + u32::from(first.clamp(1, 7)) - 1) % 7;
    Weekday::try_from(day as u8).unwrap_or(Weekday::Mon)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plex Mono's advance, near enough.
    struct Mono;

    impl Measure for Mono {
        fn mono(&self, text: &str, size: f32) -> f32 {
            text.chars().count() as f32 * size * 0.6
        }
    }

    #[test]
    fn the_week_starts_where_the_locale_says() {
        // nb_NO and en_GB, en_DK, en_US, ar_EG.
        assert_eq!(week_start(19_971_201, 1), Weekday::Mon);
        assert_eq!(week_start(19_971_130, 2), Weekday::Mon);
        assert_eq!(week_start(19_971_130, 1), Weekday::Sun);
        assert_eq!(week_start(19_971_130, 7), Weekday::Sat);
        assert_eq!(week_start(19_971_201, 7), Weekday::Sun);
        // Nonsense is still a day.
        assert_eq!(week_start(0, 0), Weekday::Sun);
        assert_eq!(week_start(19_971_201, 200), Weekday::Sun);
    }

    #[test]
    fn a_zone_the_tz_database_lacks_is_left_out() {
        let zone = |id: &str, name: Option<&str>| (id.to_string(), name.map(String::from));
        let config = sc_config::Clock {
            zones: vec![
                zone("America/New_York", None),
                zone("Europe/Fjordane", None),
                zone("Asia/Tokyo", Some("the office")),
            ],
        };
        let names = |setup: &Setup| -> Vec<String> {
            setup.zones.iter().map(|zone| zone.name.clone()).collect()
        };
        assert_eq!(names(&setup(&config)), ["New York", "the office"]);
        let mut clock = ClockState::default();
        assert!(names(&clock.setup).is_empty());
        clock.configure(&config);
        assert_eq!(names(&clock.setup).len(), 2);
    }

    #[test]
    fn the_open_drawer_is_stale_a_second_later_and_says_only_what_it_knows() {
        // 14:32:07 on 12 December 2026, in Oslo.
        let wall = (1_797_082_327, 3600);
        let mut clock = ClockState::default();
        assert!(!clock.stale(wall.0));
        assert!(clock.view(wall, 0.0, &Mono).is_none());

        clock.open();
        assert!(clock.stale(wall.0));
        let (layout, entering, moving) = clock.view(wall, 0.0, &Mono).unwrap();
        assert_eq!(
            (layout.time.as_str(), layout.seconds.as_str()),
            ("14:32", ":07")
        );
        assert_eq!(layout.month, "December 2026");
        // Timedated hasn't answered: no line about the clock.
        assert!(layout.warning.is_none());
        assert!(moving && entering.1 == 0.0);
        assert!(!clock.stale(wall.0));
        assert!(clock.stale(wall.0 + 1));

        clock.synced = Some(false);
        let (warned, _, moving) = clock.view((wall.0 + 1, wall.1), 1.0, &Mono).unwrap();
        assert_eq!(warned.seconds, ":08");
        assert_eq!(
            warned.warning.map(|(_, says)| says),
            Some("clock not synced")
        );
        assert!(!moving && warned.height > layout.height);
        clock.synced = Some(true);
        let (synced, ..) = clock.view(wall, 0.0, &Mono).unwrap();
        assert_eq!(synced.height, layout.height);
    }

    #[test]
    fn the_clock_s_patch_is_its_two_lines_and_a_press_reaches_half_way_to_the_dots() {
        let patch = lit(32.0 * 2.0, 2.0);
        assert_eq!((patch.x, patch.y), (6.0, 16.0));
        assert_eq!((patch.w, patch.h), (52.0, 80.0));
        assert_eq!(REACH, 52.0);
    }
}
