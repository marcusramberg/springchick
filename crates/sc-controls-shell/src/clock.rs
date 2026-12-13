//! The clock's drawer: the time with its seconds, this month with its ISO
//! weeks, and the time elsewhere. No tool is behind it: a shell draws it
//! from the clock on the wall, and it looks and opens as the others do. It
//! is there to be glanced at, so nothing in it is picked and Escape is its
//! only key.

use chrono::{DateTime, Datelike, Days, FixedOffset, Local, NaiveDate, Offset, TimeZone, Utc};
use chrono_tz::Tz;

use crate::layout::elide;
use crate::layout::metrics::{INSET, KEYS_PAD, KEYS_TOP, PAD, SMALL, SMALL_LINE, WIDTH};
use crate::{ease_out, Hint, Hit, Key, Measure, Outcome, Rect, ENTER_SECS, ENTER_SLIDE};

/// The day a week starts on.
pub use chrono::Weekday;

/// The design's sizes, where the clock has its own.
pub mod metrics {
    /// The time: medium mono with its digits a hair apart, over a gap.
    pub const TIME: f32 = 28.0;
    pub const TIME_LINE: f32 = 30.8;
    pub const TIME_SPACING: f32 = 0.28;
    pub const TIME_TOP: f32 = 2.0;
    pub const TIME_BOTTOM: f32 = 12.0;

    /// The month, in the title's face on a tighter line, with today's week
    /// in small print on its baseline.
    pub const MONTH_LINE: f32 = 18.0;
    pub const MONTH_BOTTOM: f32 = 10.0;

    /// The calendar: a column of week numbers, then seven of days.
    pub const WEEKS: f32 = 24.0;
    pub const WEEK_INSET: f32 = 2.0;
    pub const GAP: f32 = 2.0;
    /// Always this many weeks, so no month is taller than another.
    pub const ROWS: usize = 6;
    pub const CELL: f32 = 28.0;
    /// The days' names: medium sans in capitals, spaced out.
    pub const DAY_NAME: f32 = 10.0;
    pub const DAY_NAME_SPACING: f32 = 0.8;
    pub const DAY_NAME_BOTTOM: f32 = 8.0;

    /// Small print on a line of its own height, as the week's number and
    /// the warning are.
    pub const NOTE_LINE: f32 = 14.3;
    pub const NOTE_TOP: f32 = 8.0;

    /// The time elsewhere: under a rule, a place to a line.
    pub const ZONES_TOP: f32 = 8.0;
    pub const ZONES_PAD: f32 = 6.0;
    pub const ZONE: f32 = 12.0;
    pub const ZONE_LINE: f32 = 15.6;
    pub const ZONE_PAD_Y: f32 = 2.0;
    pub const ZONE_GAP: f32 = 8.0;
}

use metrics::*;

const NOT_SYNCED: &str = "clock not synced";
const DAY_NAMES: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A moment by the clock on the wall here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moment {
    /// Seconds since 1970.
    pub unix: i64,
    /// How far east of UTC local time is just now, in seconds.
    pub offset: i32,
}

impl Moment {
    /// Now, in the system's time zone.
    pub fn now() -> Moment {
        let now = Local::now();
        Moment {
            unix: now.timestamp(),
            offset: now.offset().local_minus_utc(),
        }
    }

    fn local(&self) -> Option<DateTime<FixedOffset>> {
        let offset = FixedOffset::east_opt(self.offset)?;
        offset.timestamp_opt(self.unix, 0).single()
    }
}

/// Somewhere else to tell the time of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    tz: Tz,
    pub name: String,
}

impl Zone {
    /// The zone the tz database calls `id`, as `Asia/Tokyo`, or `None` for
    /// a name it doesn't have. Without a `name` it goes by its city.
    pub fn new(id: &str, name: Option<&str>) -> Option<Zone> {
        let tz = id.parse().ok()?;
        let city = || id.rsplit('/').next().unwrap_or(id).replace('_', " ");
        Some(Zone {
            tz,
            name: name.map_or_else(city, str::to_string),
        })
    }
}

/// What a shell knows that the clock on the wall doesn't.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setup {
    /// The locale's first day of the week.
    pub first: Weekday,
    /// Shown in this order, under the calendar.
    pub zones: Vec<Zone>,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            first: Weekday::Mon,
            zones: Vec::new(),
        }
    }
}

/// What the drawer says at one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Face {
    /// `14:32`, and the `:07` that follows it.
    pub time: String,
    pub seconds: String,
    /// `December 2026`.
    pub month: String,
    /// Today's: `week 50`.
    pub week: String,
    /// The days' names, from the week's first.
    pub names: [&'static str; 7],
    pub weeks: [Week; ROWS],
    /// One line, and only when there is something to say.
    pub warning: Option<&'static str>,
    pub zones: Vec<Elsewhere>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Week {
    /// By ISO 8601, whatever day the week starts on.
    pub number: u32,
    pub days: [Day; 7],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Day {
    pub day: u32,
    /// In the month before or after.
    pub out: bool,
    pub today: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Elsewhere {
    pub name: String,
    /// `22:32`.
    pub time: String,
    /// Against the time here: `+8 h`, `−6 h`, `+4:30`.
    pub ahead: String,
}

impl Face {
    /// The drawer at `now`. `synced` is what systemd-timedated says of the
    /// clock, or `None` when it says nothing.
    pub fn at(now: Moment, setup: &Setup, synced: Option<bool>) -> Face {
        let here = now.local().unwrap_or_default();
        let today = here.date_naive();
        Face {
            time: here.format("%H:%M").to_string(),
            seconds: here.format(":%S").to_string(),
            month: format!("{} {}", MONTHS[today.month0() as usize], today.year()),
            week: format!("week {}", today.iso_week().week()),
            names: std::array::from_fn(|i| {
                DAY_NAMES[(setup.first.num_days_from_monday() as usize + i) % 7]
            }),
            weeks: weeks(today, setup.first),
            warning: (synced == Some(false)).then_some(NOT_SYNCED),
            zones: setup
                .zones
                .iter()
                .map(|zone| elsewhere(zone, now))
                .collect(),
        }
    }
}

/// The six weeks that hold `today`'s month, from the one its first day is
/// in.
fn weeks(today: NaiveDate, first: Weekday) -> [Week; ROWS] {
    let month = today.with_day(1).unwrap_or(today);
    let lead = month.weekday().days_since(first);
    let start = month - Days::new(lead.into());
    std::array::from_fn(|row| {
        let day = |i: usize| start + Days::new((row * 7 + i) as u64);
        // A week is the one its Thursday is in, and of seven days in a row
        // one is a Thursday.
        let thursday = (0..7).map(day).find(|d| d.weekday() == Weekday::Thu);
        Week {
            number: thursday.map_or(0, |d| d.iso_week().week()),
            days: std::array::from_fn(|i| {
                let date = day(i);
                Day {
                    day: date.day(),
                    out: date.month() != today.month(),
                    today: date == today,
                }
            }),
        }
    })
}

fn elsewhere(zone: &Zone, now: Moment) -> Elsewhere {
    let there = Utc
        .timestamp_opt(now.unix, 0)
        .single()
        .unwrap_or_default()
        .with_timezone(&zone.tz);
    Elsewhere {
        name: zone.name.clone(),
        time: there.format("%H:%M").to_string(),
        ahead: ahead(there.offset().fix().local_minus_utc() - now.offset),
    }
}

/// `+8 h`, `−6 h`, and `+4:30` where it isn't whole hours.
fn ahead(seconds: i32) -> String {
    let sign = if seconds < 0 { '−' } else { '+' };
    let minutes = seconds.abs() / 60;
    match (minutes / 60, minutes % 60) {
        (hours, 0) => format!("{sign}{hours} h"),
        (hours, minutes) => format!("{sign}{hours}:{minutes:02}"),
    }
}

/// Where the drawer's parts sit, in logical px from its top left.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    /// The top of the time's line.
    pub time_y: f32,
    pub time: String,
    pub seconds: String,
    /// The top of the month's line, with today's week at its end.
    pub month_y: f32,
    pub month: String,
    pub week: String,
    /// The days' names, each over its column.
    pub names: Vec<(Rect, &'static str)>,
    /// Each week's number, at the left of its line.
    pub numbers: Vec<(Rect, String)>,
    pub days: Vec<DayBox>,
    /// The top of its line.
    pub warning: Option<(f32, &'static str)>,
    pub zones: Option<Zones>,
    /// The hairline over the keys.
    pub rule: f32,
    pub keys: Vec<Hint>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DayBox {
    pub rect: Rect,
    pub day: String,
    pub out: bool,
    pub today: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Zones {
    /// The hairline over them.
    pub rule: f32,
    pub lines: Vec<ZoneLine>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ZoneLine {
    /// The top of its text.
    pub y: f32,
    /// Cut to fit, with an ellipsis.
    pub name: String,
    /// `22:32 · +8 h`, at the line's end.
    pub time: String,
}

impl Layout {
    /// What is at a point, from the drawer's top left: the drawer, where a
    /// click does nothing, or not.
    pub fn hit(&self, x: f32, y: f32) -> Hit {
        if x < 0.0 || y < 0.0 || x >= self.width || y >= self.height {
            return Hit::Outside;
        }
        Hit::Inside
    }
}

/// One open clock drawer. A drawer opened again starts from a new one.
#[derive(Debug, Default)]
pub struct Clock {
    age: f32,
}

impl Clock {
    /// A key with no modifier held: Escape closes, and no other does
    /// anything.
    pub fn key(&mut self, key: Key) -> Outcome {
        Outcome {
            close: key == Key::Escape,
            handled: true,
            ..Outcome::default()
        }
    }

    /// A click or tap at `hit`: one outside closes.
    pub fn click(&mut self, hit: &Hit) -> Outcome {
        Outcome {
            close: *hit == Hit::Outside,
            handled: true,
            ..Outcome::default()
        }
    }

    /// Moves time on by `dt` seconds. True while the drawer is on its way
    /// in; the seconds are the shell's to draw as they pass.
    pub fn tick(&mut self, dt: f32) -> bool {
        self.age += dt;
        self.age < ENTER_SECS
    }

    /// How far the opening has come: its offset along x, and its opacity.
    pub fn entering(&self) -> (f32, f32) {
        let t = ease_out((self.age / ENTER_SECS).clamp(0.0, 1.0));
        (-ENTER_SLIDE * (1.0 - t), t)
    }

    /// Where everything sits. The drawer is as tall in every month.
    pub fn layout(&self, face: &Face, measure: &dyn Measure) -> Layout {
        let inner = WIDTH - 2.0 * PAD;
        let time_y = PAD + TIME_TOP;
        let month_y = time_y + TIME_LINE + TIME_BOTTOM;
        let grid = month_y + MONTH_LINE + MONTH_BOTTOM;

        let column = (inner - WEEKS - 7.0 * GAP) / 7.0;
        let x = |i: usize| PAD + WEEKS + GAP + i as f32 * (column + GAP);
        let names = face.names.iter().enumerate().map(|(i, name)| {
            let rect = Rect {
                x: x(i),
                y: grid,
                w: column,
                h: DAY_NAME,
            };
            (rect, *name)
        });
        let top = |row: usize| grid + DAY_NAME + DAY_NAME_BOTTOM + GAP + row as f32 * (CELL + GAP);
        let numbers = face.weeks.iter().enumerate().map(|(row, week)| {
            let rect = Rect {
                x: PAD,
                y: top(row),
                w: WEEKS,
                h: CELL,
            };
            (rect, week.number.to_string())
        });
        let days = face.weeks.iter().enumerate().flat_map(|(row, week)| {
            week.days.iter().enumerate().map(move |(i, day)| DayBox {
                rect: Rect {
                    x: x(i),
                    y: top(row),
                    w: column,
                    h: CELL,
                },
                day: day.day.to_string(),
                out: day.out,
                today: day.today,
            })
        });
        let mut y = top(ROWS - 1) + CELL;

        let warning = face.warning.map(|says| {
            let at = y + NOTE_TOP;
            y = at + NOTE_LINE;
            (at, says)
        });
        let zones = (!face.zones.is_empty()).then(|| {
            let rule = y + ZONES_TOP;
            y = rule + 1.0 + ZONES_PAD;
            let lines = face.zones.iter().map(|zone| {
                let time = format!("{} · {}", zone.time, zone.ahead);
                let room = inner - 2.0 * INSET - ZONE_GAP - measure.mono(&time, SMALL);
                let at = y + ZONE_PAD_Y;
                y = at + ZONE_LINE + ZONE_PAD_Y;
                ZoneLine {
                    y: at,
                    name: elide(measure, &zone.name, ZONE, room),
                    time,
                }
            });
            Zones {
                rule,
                lines: lines.collect(),
            }
        });

        let rule = y + KEYS_TOP;
        let keys_y = rule + 1.0 + KEYS_PAD;
        Layout {
            width: WIDTH,
            height: keys_y + SMALL_LINE + PAD,
            time_y,
            time: face.time.clone(),
            seconds: face.seconds.clone(),
            month_y,
            month: face.month.clone(),
            week: face.week.clone(),
            names: names.collect(),
            numbers: numbers.collect(),
            days: days.collect(),
            warning,
            zones,
            rule,
            keys: vec![Hint {
                x: PAD,
                y: keys_y,
                key: "esc".into(),
                label: "close".into(),
            }],
        }
    }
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

    /// A moment on a day in Oslo, by its own clock.
    fn oslo(date: (i32, u32, u32), time: (u32, u32, u32)) -> Moment {
        let zone: Tz = "Europe/Oslo".parse().unwrap();
        let at = zone
            .with_ymd_and_hms(date.0, date.1, date.2, time.0, time.1, time.2)
            .unwrap();
        Moment {
            unix: at.timestamp(),
            offset: at.offset().fix().local_minus_utc(),
        }
    }

    /// The spec's own moment: 14:32:07 on Saturday 12 December 2026.
    fn spec() -> Moment {
        oslo((2026, 12, 12), (14, 32, 7))
    }

    fn starting(first: Weekday) -> Setup {
        Setup {
            first,
            ..Setup::default()
        }
    }

    fn face(now: Moment) -> Face {
        Face::at(now, &Setup::default(), None)
    }

    fn numbers(face: &Face) -> Vec<u32> {
        face.weeks.iter().map(|week| week.number).collect()
    }

    fn firsts(face: &Face) -> Vec<u32> {
        face.weeks.iter().map(|week| week.days[0].day).collect()
    }

    #[test]
    fn the_time_has_its_seconds_and_the_month_today_s_week() {
        let face = face(spec());
        assert_eq!(
            (face.time.as_str(), face.seconds.as_str()),
            ("14:32", ":07")
        );
        assert_eq!(face.month, "December 2026");
        assert_eq!(face.week, "week 50");
        assert_eq!(face.names, ["MO", "TU", "WE", "TH", "FR", "SA", "SU"]);
        assert!(face.warning.is_none() && face.zones.is_empty());
    }

    #[test]
    fn a_month_is_six_weeks_from_the_one_its_first_day_is_in() {
        let face = face(spec());
        // 1 December 2026 is a Tuesday.
        assert_eq!(firsts(&face), [30, 7, 14, 21, 28, 4]);
        assert_eq!(numbers(&face), [49, 50, 51, 52, 53, 1]);
        let days = face.weeks.iter().flat_map(|week| week.days);
        let today: Vec<Day> = days.clone().filter(|day| day.today).collect();
        assert_eq!(
            today,
            [Day {
                day: 12,
                out: false,
                today: true
            }]
        );
        // November's last day before it, and ten of January's after.
        let out: Vec<u32> = days.filter(|d| d.out).map(|d| d.day).collect();
        assert_eq!(out, [30, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);

        // A month that starts on the week's first day starts the grid, and
        // February's four weeks are still six.
        let february = Face::at(oslo((2027, 2, 14), (9, 0, 0)), &Setup::default(), None);
        assert_eq!(firsts(&february), [1, 8, 15, 22, 1, 8]);
        assert_eq!(numbers(&february), [5, 6, 7, 8, 9, 10]);
    }

    #[test]
    fn a_week_that_starts_on_sunday_keeps_its_iso_number() {
        let face = Face::at(spec(), &starting(Weekday::Sun), None);
        assert_eq!(face.names, ["SU", "MO", "TU", "WE", "TH", "FR", "SA"]);
        assert_eq!(firsts(&face), [29, 6, 13, 20, 27, 3]);
        assert_eq!(numbers(&face), [49, 50, 51, 52, 53, 1]);
        assert_eq!(face.week, "week 50");
        // And on Saturday, as in Egypt.
        let face = Face::at(spec(), &starting(Weekday::Sat), None);
        assert_eq!(face.names[0], "SA");
        assert_eq!(firsts(&face), [28, 5, 12, 19, 26, 2]);
        assert_eq!(numbers(&face), [49, 50, 51, 52, 53, 1]);
        assert!(face.weeks[2].days[0].today);
    }

    /// The Monday the first ISO week of 2026 starts on: 29 December 2025.
    /// 2026 has 53 weeks and 2027 has 52, so 2027's starts 53 weeks later
    /// and 2028's 52 after that.
    #[test]
    fn the_week_s_number_is_iso_8601_s_for_every_day_of_2026_and_2027() {
        let first = NaiveDate::from_ymd_opt(2025, 12, 29).unwrap();
        let mut seen = 0;
        for day in 0..(53 + 52) * 7 {
            let date = first + Days::new(day);
            let week = match day / 7 {
                week @ 0..53 => week + 1,
                week => week - 53 + 1,
            } as u32;
            let noon = oslo((date.year(), date.month(), date.day()), (12, 0, 0));
            for start in [Weekday::Mon, Weekday::Sun] {
                let face = Face::at(noon, &starting(start), None);
                assert_eq!(face.week, format!("week {week}"), "{date}");
                // The number beside a week is its Monday's.
                let row = face.weeks.iter().find(|w| w.days.iter().any(|d| d.today));
                let monday = date.weekday() == Weekday::Mon;
                if monday || start == Weekday::Mon {
                    assert_eq!(row.unwrap().number, week, "{date} from {start}");
                }
            }
            seen += usize::from(date.year() == 2026 || date.year() == 2027);
        }
        assert_eq!(seen, 365 + 365);
        // The days the year turns on.
        let week = |date| face(oslo(date, (12, 0, 0))).week;
        assert_eq!(week((2026, 1, 1)), "week 1");
        assert_eq!(week((2026, 12, 31)), "week 53");
        assert_eq!(week((2027, 1, 1)), "week 53");
        assert_eq!(week((2027, 1, 4)), "week 1");
        assert_eq!(week((2027, 12, 31)), "week 52");
    }

    #[test]
    fn midnight_moves_today_and_the_turn_of_a_month_the_grid() {
        let before = face(oslo((2026, 12, 31), (23, 59, 59)));
        assert_eq!(before.month, "December 2026");
        assert_eq!(before.seconds, ":59");
        let today = |face: &Face| {
            let days = face.weeks.iter().flat_map(|week| week.days);
            days.filter(|d| d.today).map(|d| d.day).collect::<Vec<_>>()
        };
        assert_eq!(today(&before), [31]);
        let mut after = oslo((2026, 12, 31), (23, 59, 59));
        after.unix += 1;
        let after = face(after);
        assert_eq!(
            (after.time.as_str(), after.seconds.as_str()),
            ("00:00", ":00")
        );
        assert_eq!(after.month, "January 2027");
        assert_eq!(after.week, "week 53");
        assert_eq!(today(&after), [1]);
        assert_eq!(firsts(&after), [28, 4, 11, 18, 25, 1]);
        assert_eq!(numbers(&after), [53, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn the_clock_is_local_time_whatever_the_zone_is_called() {
        // The same second, read in Tokyo: already Sunday.
        let tokyo = Moment {
            unix: oslo((2026, 12, 12), (16, 0, 0)).unix,
            offset: 9 * 3600,
        };
        let face = face(tokyo);
        assert_eq!(face.time, "00:00");
        assert_eq!(face.week, "week 50");
        assert!(face.weeks[1].days[6].today);
        // An offset no zone has is no moment at all, and still a drawer.
        let odd = Moment {
            unix: 0,
            offset: 100 * 3600,
        };
        assert_eq!(Face::at(odd, &Setup::default(), None).month, "January 1970");
    }

    #[test]
    fn only_a_clock_that_is_known_not_to_be_synced_says_so() {
        let says = |synced| Face::at(spec(), &Setup::default(), synced).warning;
        assert_eq!(says(Some(false)), Some("clock not synced"));
        assert_eq!(says(Some(true)), None);
        // systemd-timedated isn't running.
        assert_eq!(says(None), None);
    }

    fn zones(ids: &[&str]) -> Setup {
        Setup {
            zones: ids.iter().filter_map(|id| Zone::new(id, None)).collect(),
            ..Setup::default()
        }
    }

    fn lines(now: Moment, setup: &Setup) -> Vec<String> {
        let face = Face::at(now, setup, None);
        let line = |zone: &Elsewhere| format!("{} · {} · {}", zone.name, zone.time, zone.ahead);
        face.zones.iter().map(line).collect()
    }

    #[test]
    fn a_zone_goes_by_its_city_unless_it_is_given_a_name() {
        let setup = zones(&["America/New_York", "Asia/Tokyo"]);
        assert_eq!(
            lines(spec(), &setup),
            ["New York · 08:32 · −6 h", "Tokyo · 22:32 · +8 h"]
        );
        let named = Zone::new("America/Argentina/Buenos_Aires", Some("the office")).unwrap();
        assert_eq!(named.name, "the office");
        let unnamed = Zone::new("America/Argentina/Buenos_Aires", None).unwrap();
        assert_eq!(unnamed.name, "Buenos Aires");
        assert_eq!(Zone::new("UTC", None).unwrap().name, "UTC");
        // A name the tz database doesn't have is no zone.
        assert_eq!(Zone::new("Europe/Fjordane", None), None);
        assert_eq!(Zone::new("", None), None);
        assert_eq!(zones(&["Mars/Olympus", "Asia/Tokyo"]).zones.len(), 1);
    }

    #[test]
    fn the_offset_follows_daylight_saving_on_both_sides() {
        let setup = zones(&["America/New_York", "Asia/Tokyo", "Asia/Kolkata"]);
        let at = |date| lines(oslo(date, (12, 0, 0)), &setup);
        // The United States change on 8 March 2026 and Europe on the 29th:
        // for three weeks New York is an hour nearer.
        assert_eq!(
            at((2026, 3, 7)),
            [
                "New York · 06:00 · −6 h",
                "Tokyo · 20:00 · +8 h",
                "Kolkata · 16:30 · +4:30"
            ]
        );
        assert_eq!(at((2026, 3, 10))[0], "New York · 07:00 · −5 h");
        assert_eq!(at((2026, 3, 28))[0], "New York · 07:00 · −5 h");
        assert_eq!(
            at((2026, 3, 30)),
            [
                "New York · 06:00 · −6 h",
                "Tokyo · 19:00 · +7 h",
                "Kolkata · 15:30 · +3:30"
            ]
        );
        // And in the autumn Europe is first, on 25 October, a week before.
        assert_eq!(at((2026, 10, 24))[0], "New York · 06:00 · −6 h");
        assert_eq!(at((2026, 10, 27))[0], "New York · 07:00 · −5 h");
        assert_eq!(at((2026, 11, 2))[0], "New York · 06:00 · −6 h");

        assert_eq!(ahead(0), "+0 h");
        assert_eq!(ahead(-12_600), "−3:30");
        assert_eq!(ahead(45_900), "+12:45");
        // Here is one of the zones.
        assert_eq!(
            lines(spec(), &zones(&["Europe/Oslo"])),
            ["Oslo · 14:32 · +0 h"]
        );
    }

    fn laid(face: &Face) -> Layout {
        Clock::default().layout(face, &Mono)
    }

    #[test]
    fn the_drawer_is_the_time_the_month_the_calendar_and_the_way_out() {
        let layout = laid(&face(spec()));
        assert_eq!(layout.width, 312.0);
        assert_eq!(layout.time_y, 10.0 + 2.0);
        let month = 12.0 + 30.8 + 12.0;
        assert!((layout.month_y - month).abs() < 0.01);
        // The names, then six rows of cells with a gap over each.
        let grid = month + 18.0 + 10.0;
        let foot = grid + 10.0 + 8.0 + 6.0 * (2.0 + 28.0);
        assert_eq!(layout.names.len(), 7);
        assert_eq!((layout.numbers.len(), layout.days.len()), (6, 42));
        assert!((layout.names[0].0.y - grid).abs() < 0.01);
        assert!((layout.days[0].rect.y - (grid + 20.0)).abs() < 0.01);
        assert!((layout.days[41].rect.bottom() - foot).abs() < 0.01);
        // Seven columns share what the week numbers leave.
        let column = (292.0 - 24.0 - 7.0 * 2.0) / 7.0;
        assert_eq!(layout.numbers[0].0.x, 10.0);
        assert!((layout.days[0].rect.x - 36.0).abs() < 0.01);
        assert!((layout.days[0].rect.w - column).abs() < 0.01);
        assert!((layout.days[6].rect.right() - 302.0).abs() < 0.01);
        assert_eq!(layout.names[6].0.x, layout.days[41].rect.x);
        assert_eq!(layout.numbers[5].1, "1");
        let today: Vec<&DayBox> = layout.days.iter().filter(|day| day.today).collect();
        assert_eq!(today.len(), 1);
        assert_eq!(today[0].day, "12");
        assert_eq!(today[0].rect.x, layout.names[5].0.x);

        // With nothing more to say, the keys follow the calendar.
        assert!(layout.warning.is_none() && layout.zones.is_none());
        assert!((layout.rule - (foot + 8.0)).abs() < 0.01);
        let keys = [Hint {
            x: 10.0,
            y: layout.rule + 1.0 + 8.0,
            key: "esc".into(),
            label: "close".into(),
        }];
        assert_eq!(layout.keys, keys);
        assert!((layout.height - (layout.keys[0].y + 15.4 + 10.0)).abs() < 0.01);
    }

    #[test]
    fn the_drawer_is_as_tall_in_every_month() {
        let height = laid(&face(spec())).height;
        for year in [2026, 2027] {
            for month in 1..=12 {
                for start in [Weekday::Mon, Weekday::Sun] {
                    let face = Face::at(oslo((year, month, 1), (8, 0, 0)), &starting(start), None);
                    assert_eq!(laid(&face).height, height, "{month} {year}");
                    // No month runs past the grid.
                    let last = face.weeks[5].days[6];
                    assert!(last.out, "{month} {year}");
                }
            }
        }
    }

    #[test]
    fn a_warning_and_the_zones_each_take_their_lines_and_no_more() {
        let plain = laid(&face(spec()));
        let grid = plain.rule - 8.0;
        let setup = zones(&["America/New_York", "Asia/Tokyo"]);

        let warned = laid(&Face::at(spec(), &Setup::default(), Some(false)));
        let (y, says) = warned.warning.unwrap();
        assert_eq!(says, "clock not synced");
        assert!((y - (grid + 8.0)).abs() < 0.01);
        assert!((warned.height - plain.height - (8.0 + 14.3)).abs() < 0.01);

        let zoned = laid(&Face::at(spec(), &setup, None));
        let zones = zoned.zones.unwrap();
        assert!((zones.rule - (grid + 8.0)).abs() < 0.01);
        assert!((zones.lines[0].y - (zones.rule + 1.0 + 6.0 + 2.0)).abs() < 0.01);
        assert!((zones.lines[1].y - zones.lines[0].y - (15.6 + 2.0 + 2.0)).abs() < 0.01);
        assert_eq!(zones.lines[1].name, "Tokyo");
        assert_eq!(zones.lines[1].time, "22:32 · +8 h");
        let block = 8.0 + 1.0 + 6.0 + 2.0 * 19.6;
        assert!((zoned.height - plain.height - block).abs() < 0.01);

        // Both: the warning first.
        let both = laid(&Face::at(spec(), &setup, Some(false)));
        let rule = both.zones.as_ref().unwrap().rule;
        assert!((rule - (both.warning.unwrap().0 + 14.3 + 8.0)).abs() < 0.01);
        assert!((both.height - plain.height - block - 22.3).abs() < 0.01);
    }

    #[test]
    fn a_long_name_makes_room_for_the_time() {
        let name = "the office on the other side of the world";
        let setup = Setup {
            zones: vec![Zone::new("Pacific/Auckland", Some(name)).unwrap()],
            ..Setup::default()
        };
        let layout = laid(&Face::at(spec(), &setup, None));
        let line = &layout.zones.unwrap().lines[0];
        assert_eq!(line.time, "02:32 · +12 h");
        assert!(line.name.ends_with('…'));
        let room = 292.0 - 8.0 - 8.0 - Mono.mono(&line.time, 11.0);
        assert!(Mono.mono(&line.name, 12.0) <= room);
    }

    #[test]
    fn escape_is_its_only_key_and_only_a_click_outside_closes() {
        let mut clock = Clock::default();
        let keys = [
            Key::Char('j'),
            Key::Char('k'),
            Key::Char('t'),
            Key::Enter,
            Key::Up,
            Key::Down,
            Key::Backspace,
        ];
        for key in keys {
            let out = clock.key(key);
            assert!(!out.close && out.handled, "{key:?}");
            assert!(out.messages.is_empty() && out.shell.is_empty());
        }
        assert!(clock.key(Key::Escape).close);

        let layout = laid(&face(spec()));
        // A day is not a button.
        let today = layout.days.iter().find(|day| day.today).unwrap().rect;
        let on = layout.hit(today.x + 4.0, today.y + 4.0);
        assert_eq!(on, Hit::Inside);
        assert!(!clock.click(&on).close);
        assert_eq!(layout.hit(-1.0, 20.0), Hit::Outside);
        assert_eq!(layout.hit(20.0, layout.height), Hit::Outside);
        assert!(clock.click(&Hit::Outside).close);
    }

    #[test]
    fn it_opens_as_the_other_drawers_do() {
        let mut clock = Clock::default();
        assert_eq!(clock.entering(), (-ENTER_SLIDE, 0.0));
        assert!(clock.tick(ENTER_SECS / 2.0));
        let (dx, alpha) = clock.entering();
        assert!(dx > -ENTER_SLIDE / 2.0 && alpha > 0.5);
        assert!(!clock.tick(ENTER_SECS));
        assert_eq!(clock.entering(), (0.0, 1.0));
    }

    #[test]
    fn now_is_a_moment_here() {
        let now = Moment::now();
        assert!(now.unix > 1_700_000_000);
        assert!(now.offset.abs() <= 14 * 3600);
        assert_eq!(Face::at(now, &Setup::default(), None).time.len(), 5);
    }
}
