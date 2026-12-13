//! What a row shows of a number: how full its meter is, in which of the
//! status icons' colours, and a series as a chart of the time it has
//! readings for.

use chrono::{DateTime, Local, TimeZone};
use sc_controls_model::Point;

/// A stretch between two readings this many times the shortest is time
/// with no readings in it.
const SKIPPED: f32 = 1.5;

/// How many of a battery grid's nine dots `level`, from 0 to 1, lights: one
/// at least, unless it is empty.
pub fn ninths(level: f32) -> usize {
    if level <= 0.0 {
        return 0;
    }
    ((level * 9.0).round() as usize).clamp(1, 9)
}

/// A level's colour, as the battery's grid has it: red on its last dot,
/// amber on its last three, and green above.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grade {
    Low,
    Fair,
    Good,
}

impl Grade {
    pub fn of(level: f32) -> Grade {
        match ninths(level) {
            ..=1 => Grade::Low,
            2..=3 => Grade::Fair,
            _ => Grade::Good,
        }
    }
}

/// A series, ready to draw: its readings spaced evenly, so that only the
/// time there are readings for takes up room.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chart {
    /// Each reading: how far along and how high, both from 0 to 1, and
    /// whether it was on its way up.
    pub points: Vec<(f32, f32, bool)>,
    /// How far along time was skipped: asleep, or switched off.
    pub skips: Vec<f32>,
    /// When the first reading is from, for under its left end.
    pub since: String,
}

impl Chart {
    /// `series`, as the clock on the wall here has it.
    pub fn new(series: &[Point]) -> Chart {
        Chart::at(series, Local::now())
    }

    fn at<Tz: TimeZone>(series: &[Point], now: DateTime<Tz>) -> Chart {
        let last = series.len().saturating_sub(1).max(1) as f32;
        // One reading is where the chart ends.
        let along = |i: usize| match series.len() {
            ..=1 => 1.0,
            _ => i as f32 / last,
        };
        let points = series.iter().enumerate();
        let points =
            points.map(|(i, point)| (along(i), (point.1 / 100.0).clamp(0.0, 1.0), point.2));
        let gaps = || {
            series
                .windows(2)
                .map(|pair| pair[1].0.saturating_sub(pair[0].0))
        };
        let step = gaps().min().unwrap_or(0) as f32;
        let skips = gaps().enumerate();
        let skips = skips.filter(|(_, gap)| *gap as f32 > step * SKIPPED);
        Chart {
            points: points.collect(),
            skips: skips.map(|(i, _)| along(i + 1)).collect(),
            since: series
                .first()
                .map_or(String::new(), |first| since(first.0, &now)),
        }
    }
}

/// `since 08:40`, or `since yesterday 18:20` for a time before today.
fn since<Tz: TimeZone>(first: u64, now: &DateTime<Tz>) -> String {
    let Some(first) = now.timezone().timestamp_opt(first as i64, 0).single() else {
        return String::new();
    };
    let clock = first.naive_local().format("%H:%M");
    match first.date_naive() == now.date_naive() {
        true => format!("since {clock}"),
        false => format!("since yesterday {clock}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    /// 12 December 2026, 14:00 in Oslo.
    const NOW: i64 = 1_797_080_400;

    fn oslo() -> DateTime<FixedOffset> {
        let zone = FixedOffset::east_opt(3600).unwrap();
        zone.timestamp_opt(NOW, 0).unwrap()
    }

    /// A reading every quarter of an hour, `back` of them ago.
    fn reading(back: i64, percent: f32, charging: bool) -> Point {
        Point((NOW - back * 900) as u64, percent, charging)
    }

    #[test]
    fn a_level_lights_a_ninth_at_a_time_and_is_never_dark_with_charge_in_it() {
        let lit: Vec<usize> = [0.0, 0.01, 0.06, 0.16, 0.22, 0.39, 0.64, 0.95, 1.0]
            .map(ninths)
            .into();
        assert_eq!(lit, [0, 1, 1, 1, 2, 4, 6, 9, 9]);
        assert_eq!(Grade::of(0.0), Grade::Low);
        assert_eq!(Grade::of(0.16), Grade::Low);
        assert_eq!(Grade::of(0.22), Grade::Fair);
        assert_eq!(Grade::of(0.38), Grade::Fair);
        assert_eq!(Grade::of(0.39), Grade::Good);
        assert_eq!(Grade::of(1.0), Grade::Good);
    }

    #[test]
    fn readings_are_spaced_evenly_whatever_time_lies_between_them() {
        let series = [
            reading(40, 80.0, false),
            reading(39, 78.0, false),
            // A night asleep.
            reading(3, 70.0, true),
            reading(2, 86.0, true),
            reading(0, 84.0, false),
        ];
        let chart = Chart::at(&series, oslo());
        let along: Vec<f32> = chart.points.iter().map(|p| p.0).collect();
        assert_eq!(along, [0.0, 0.25, 0.5, 0.75, 1.0]);
        assert_eq!(chart.points[1], (0.25, 0.78, false));
        assert_eq!(chart.points[2], (0.5, 0.7, true));
        // The night and the half hour are both more than a step.
        assert_eq!(chart.skips, [0.5, 1.0]);
        // Forty quarters before two in the afternoon.
        assert_eq!(chart.since, "since 04:00");
    }

    #[test]
    fn readings_a_step_apart_skip_nothing() {
        let series: Vec<Point> = (0..8).rev().map(|i| reading(i, 50.0, false)).collect();
        assert!(Chart::at(&series, oslo()).skips.is_empty());
    }

    #[test]
    fn a_first_reading_before_midnight_is_yesterday_s() {
        let series = [reading(60, 100.0, false), reading(0, 64.0, false)];
        assert_eq!(Chart::at(&series, oslo()).since, "since yesterday 23:00");
        // And midnight itself is today's.
        let series = [reading(56, 100.0, false), reading(0, 64.0, false)];
        assert_eq!(Chart::at(&series, oslo()).since, "since 00:00");
    }

    #[test]
    fn one_reading_is_where_the_chart_ends_and_none_is_nothing() {
        let chart = Chart::at(&[reading(0, 64.0, true)], oslo());
        assert_eq!(chart.points, [(1.0, 0.64, true)]);
        assert!(chart.skips.is_empty());
        assert_eq!(Chart::at(&[], oslo()), Chart::default());
        // A reading off the scale stays on the chart.
        let chart = Chart::at(&[reading(1, 140.0, false), reading(0, -3.0, false)], oslo());
        assert_eq!((chart.points[0].1, chart.points[1].1), (1.0, 0.0));
    }
}
