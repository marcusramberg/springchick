//! What the system bus says, as the tool needs it: one reading of UPower's
//! battery, power-profiles-daemon's profiles and logind's inhibitors.

use sc_controls_model::Point;

/// UPower's `State`.
pub const UNKNOWN: u32 = 0;
pub const CHARGING: u32 = 1;
pub const DISCHARGING: u32 = 2;
pub const FULL: u32 = 4;
/// Plugged in, and not charging.
pub const PENDING: u32 = 5;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// None on a computer without one.
    pub battery: Option<Battery>,
    /// None with no power-profiles-daemon to ask.
    pub profiles: Option<Profiles>,
    /// What others hold against sleeping or idling. Not the tool's own.
    pub inhibitors: Vec<Inhibitor>,
    /// The charge over the last day, oldest first: see [`history`].
    pub history: Vec<Point>,
    /// The clock on the wall here, in seconds east of UTC.
    pub offset: i32,
}

/// UPower's `DisplayDevice`, which is every battery in the machine as one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Battery {
    /// 0 to 100.
    pub percent: f64,
    /// UPower's `State`.
    pub state: u32,
    /// Nothing is plugged in.
    pub on_battery: bool,
    /// Seconds until empty and until full. 0 is not known yet.
    pub to_empty: u64,
    pub to_full: u64,
    pub health: Option<Health>,
    pub critical: Option<Critical>,
}

/// What the battery still holds of what it was made to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Health {
    /// 0 to 100.
    pub capacity: f64,
    /// Watt-hours when full now, and when new.
    pub full: f64,
    pub design: f64,
}

/// What UPower does when the battery is nearly empty.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Critical {
    /// The charge it acts at, 0 to 100.
    pub percent: f64,
    /// `GetCriticalAction`: `HybridSleep`, `Hibernate`, `PowerOff`.
    pub action: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profiles {
    /// `ActiveProfile`: `balanced`.
    pub active: String,
    /// The ones this machine has, in power-profiles-daemon's order.
    pub offered: Vec<String>,
    /// Why performance is held back, or empty: `high-operating-temperature`,
    /// `lap-detected`.
    pub degraded: String,
    pub holds: Vec<Hold>,
}

/// A profile some application asked for, for as long as it needs it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hold {
    pub profile: String,
    /// Its `ApplicationId`: `com.valvesoftware.Steam`.
    pub app: String,
    pub reason: String,
}

/// One of logind's `block` inhibitors.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Inhibitor {
    /// What it holds off, colon-separated: `sleep`, `idle`.
    pub what: String,
    pub who: String,
    pub why: String,
}

/// One entry of UPower's charge history.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// Seconds since 1970.
    pub at: u64,
    pub percent: f64,
    /// UPower's `State` then. [`UNKNOWN`] is UPower starting: nothing is
    /// known of the time before it.
    pub state: u32,
}

/// The chart has a reading for each quarter of an hour, and a day of them.
const QUARTER: u64 = 900;
const QUARTERS: u64 = 96;
/// UPower writes the charge down only when it changes. Two readings this
/// close have nothing between them because nothing happened, not because
/// nobody was looking.
const STEADY: f64 = 1.5;

/// UPower's history as a chart's series: a reading each quarter of an hour
/// back from `now`, for the quarters the computer was awake in, and what
/// the battery says `current`ly as the last. Time asleep or switched off
/// has none: the charge is another when it ends, or UPower has started
/// since, or it is in `asleep`, the sleeps seen from here as when each began
/// and ended.
pub fn history(
    readings: &[Reading],
    asleep: &[(u64, u64)],
    now: u64,
    current: Option<(f64, bool)>,
) -> Vec<Point> {
    let mut readings: Vec<&Reading> = readings.iter().filter(|r| r.at <= now).collect();
    readings.sort_by_key(|r| r.at);
    // Which quarter a moment is in, counting back from now.
    let quarter = |at: u64| (now - at) / QUARTER;
    let slept = |quarter: u64| {
        let middle = now.saturating_sub(quarter * QUARTER + QUARTER / 2);
        asleep
            .iter()
            .any(|(from, to)| (*from..*to).contains(&middle))
    };
    let mut quarters: Vec<Option<(f64, bool)>> = vec![None; QUARTERS as usize + 1];
    // The quarters with no reading between two that are near enough the same.
    let steady = |quarters: &mut Vec<Option<(f64, bool)>>, from: &Reading, to: u64| {
        let value = (from.percent, from.state == CHARGING);
        for between in quarter(to) + 1..quarter(from.at).min(QUARTERS + 1) {
            if !slept(between) {
                quarters[between as usize].get_or_insert(value);
            }
        }
    };
    let mut last: Option<&Reading> = None;
    for reading in readings {
        if reading.state == UNKNOWN {
            last = None;
            continue;
        }
        if let Some(before) = last.filter(|b| (b.percent - reading.percent).abs() <= STEADY) {
            steady(&mut quarters, before, reading.at);
        }
        if let Some(slot) = quarters.get_mut(quarter(reading.at) as usize) {
            *slot = Some((reading.percent, reading.state == CHARGING));
        }
        last = Some(reading);
    }
    if let Some((percent, _)) = current {
        if let Some(before) = last.filter(|b| (b.percent - percent).abs() <= STEADY) {
            steady(&mut quarters, before, now);
        }
        quarters[0] = current;
    }
    let points = quarters.iter().enumerate().rev();
    points
        .filter_map(|(back, reading)| {
            let (percent, charging) = (*reading)?;
            Some(Point(now - back as u64 * QUARTER, percent as f32, charging))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_797_080_400;

    /// A reading `minutes` ago.
    fn at(minutes: u64, percent: f64, state: u32) -> Reading {
        Reading {
            at: NOW - minutes * 60,
            percent,
            state,
        }
    }

    /// How long ago each point is, in minutes, with its charge.
    fn ago(points: &[Point]) -> Vec<(u64, f32)> {
        points.iter().map(|p| ((NOW - p.0) / 60, p.1)).collect()
    }

    #[test]
    fn a_battery_running_down_has_a_reading_each_quarter_and_now_last() {
        // A percent every five minutes for an hour.
        let readings: Vec<Reading> = (1..=12)
            .map(|i| at(i * 5, 60.0 + i as f64, DISCHARGING))
            .collect();
        let points = history(&readings, &[], NOW, Some((60.0, false)));
        // The latest in each quarter, and what it is now.
        assert_eq!(
            ago(&points),
            [(60, 72.0), (45, 69.0), (30, 66.0), (15, 63.0), (0, 60.0)]
        );
        assert!(points.iter().all(|p| !p.2));
    }

    #[test]
    fn a_night_asleep_on_battery_has_no_readings() {
        let readings = [
            at(600, 80.0, DISCHARGING),
            at(590, 79.0, DISCHARGING),
            // Eight hours later it is five percent down.
            at(100, 74.0, DISCHARGING),
            at(90, 73.0, DISCHARGING),
        ];
        let points = history(&readings, &[], NOW, Some((66.0, false)));
        assert_eq!(
            ago(&points),
            [(600, 80.0), (585, 79.0), (90, 73.0), (0, 66.0)]
        );
    }

    #[test]
    fn a_charge_that_held_still_is_there_for_all_the_time_it_did() {
        // Full at the wall for an hour: UPower wrote it down once.
        let readings = [at(70, 99.0, CHARGING), at(60, 100.0, FULL)];
        let points = history(&readings, &[], NOW, Some((100.0, false)));
        assert_eq!(
            ago(&points),
            [
                (60, 100.0),
                (45, 100.0),
                (30, 100.0),
                (15, 100.0),
                (0, 100.0)
            ]
        );
    }

    #[test]
    fn time_asleep_at_the_wall_is_skipped_when_the_sleep_was_seen() {
        let readings = [at(240, 100.0, FULL)];
        // Asleep from three hours ago to one hour ago.
        let asleep = [(NOW - 180 * 60, NOW - 60 * 60)];
        let points = history(&readings, &asleep, NOW, Some((100.0, false)));
        let minutes: Vec<u64> = ago(&points).into_iter().map(|(m, _)| m).collect();
        assert_eq!(minutes, [240, 225, 210, 195, 180, 45, 30, 15, 0]);
    }

    #[test]
    fn nothing_is_known_of_the_time_before_upower_started() {
        let readings = [
            at(300, 100.0, FULL),
            // Switched off, and on again two hours ago.
            at(120, 0.0, UNKNOWN),
            at(119, 100.0, FULL),
        ];
        let points = history(&readings, &[], NOW, Some((100.0, false)));
        let minutes: Vec<u64> = ago(&points).into_iter().map(|(m, _)| m).collect();
        assert_eq!(minutes, [300, 105, 90, 75, 60, 45, 30, 15, 0]);
    }

    #[test]
    fn charging_is_said_of_the_readings_it_was_true_of() {
        let readings = [
            at(40, 40.0, DISCHARGING),
            at(25, 50.0, CHARGING),
            at(10, 60.0, CHARGING),
        ];
        let points = history(&readings, &[], NOW, Some((62.0, true)));
        let charging: Vec<bool> = points.iter().map(|p| p.2).collect();
        assert_eq!(charging, [false, true, true]);
    }

    #[test]
    fn only_a_day_is_kept_and_nothing_from_the_future() {
        let readings = [
            at(25 * 60, 50.0, DISCHARGING),
            at(24 * 60, 49.0, DISCHARGING),
            Reading {
                at: NOW + 60,
                percent: 10.0,
                state: DISCHARGING,
            },
        ];
        let points = history(&readings, &[], NOW, Some((40.0, false)));
        assert_eq!(ago(&points), [(24 * 60, 49.0), (0, 40.0)]);
        // With nothing from the battery there is nothing to chart.
        assert!(history(&readings[..1], &[], NOW, None).is_empty());
        assert_eq!(history(&[], &[], NOW, Some((40.0, true))).len(), 1);
    }
}
