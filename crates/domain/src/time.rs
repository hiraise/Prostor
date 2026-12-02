//! Time tracking (TIME, plan step 2.4): the work schedule durations are read and shown with,
//! working minutes (TIME-058), the aggregates of estimation and spent time (TIME-042), the
//! rights on entries (ACC-040) and the lists an entry may carry (TIME-017…TIME-021). Entries are
//! the truth; a spent-time field only mirrors their sum (D-077).

pub mod aggregate;
pub mod attributes;
pub mod entries;
pub mod rights;
pub mod schedule;

use jiff::Zoned;

pub use crate::duration::DurationFormat;
pub use aggregate::{Measured, Totals};
pub use entries::{NewRecord, TimeEntryKind, TimeRefusal};
pub use schedule::WorkSchedule;

/// The working minutes from `start` to `end` (TIME-058), both in the acting person's zone. For
/// each calendar day of the interval in that zone: a working day contributes the minutes of the
/// interval inside that local day, at most one work day; another day contributes nothing. Whole
/// minutes, floored; an end not after the start gives 0. The day's bounds come from the zone, so
/// a day of a clock change counts right.
pub fn working_minutes(schedule: &WorkSchedule, start: &Zoned, end: &Zoned) -> i64 {
    if end <= start {
        return 0;
    }
    let zone = start.time_zone();
    let end = end.with_time_zone(zone.clone());
    let start_at = start.timestamp().as_second();
    let end_at = end.timestamp().as_second();
    let mut day = start.date();
    let mut minutes = 0;
    while day <= end.date() {
        // The day after this one; past the last date there is none, and nothing follows it.
        let next = day.tomorrow().ok();
        let weekday = u8::try_from(day.weekday().to_monday_one_offset()).unwrap_or(0);
        if schedule.is_working_day(weekday)
            && let Some(next) = next
        {
            // The first moment of the day and of the next one, in this zone.
            if let (Ok(from), Ok(to)) = (day.to_zoned(zone.clone()), next.to_zoned(zone.clone())) {
                let low = from.timestamp().as_second().max(start_at);
                let high = to.timestamp().as_second().min(end_at);
                if high > low {
                    minutes += (high - low).div_euclid(60).min(schedule.day_minutes);
                }
            }
        }
        match next {
            Some(next) => day = next,
            None => break,
        }
    }
    minutes
}

#[cfg(test)]
mod tests {
    use jiff::civil::DateTime;
    use jiff::tz::TimeZone;

    use super::*;
    use crate::duration::{self, Schedule};
    use crate::settings::{self, WORK_SCHEDULE};

    fn in_zone(text: &str) -> Zoned {
        let civil: DateTime = text.parse().unwrap();
        civil.in_tz("Europe/Berlin").unwrap()
    }

    #[test]
    fn time_058_working_minutes_a_plain_day() {
        let schedule = WorkSchedule::default();
        // Monday, noon to midnight: 12 hours, one day at most 8.
        assert_eq!(
            working_minutes(
                &schedule,
                &in_zone("2026-11-23 12:00"),
                &in_zone("2026-11-24 00:00")
            ),
            8 * 60
        );
        // The same Monday, 09:00 to 12:30.
        assert_eq!(
            working_minutes(
                &schedule,
                &in_zone("2026-11-23 09:00"),
                &in_zone("2026-11-23 12:30")
            ),
            3 * 60 + 30
        );
        // Seconds are floored.
        assert_eq!(
            working_minutes(
                &schedule,
                &in_zone("2026-11-23 09:00:00"),
                &in_zone("2026-11-23 09:01:59")
            ),
            1
        );
    }

    #[test]
    fn time_058_working_minutes_a_weekend() {
        let schedule = WorkSchedule::default();
        // Saturday and Sunday give nothing.
        assert_eq!(
            working_minutes(
                &schedule,
                &in_zone("2026-11-28 00:00"),
                &in_zone("2026-11-30 00:00")
            ),
            0
        );
        // From Saturday to Monday noon: Monday's morning.
        assert_eq!(
            working_minutes(
                &schedule,
                &in_zone("2026-11-28 00:00"),
                &in_zone("2026-11-30 12:00")
            ),
            8 * 60
        );
    }

    #[test]
    fn time_058_working_minutes_three_days_at_most_one_day_each() {
        let schedule = WorkSchedule::default();
        let day = schedule.day_minutes;
        assert_eq!(
            working_minutes(
                &schedule,
                &in_zone("2026-11-23 00:00"),
                &in_zone("2026-11-26 00:00")
            ),
            3 * day
        );
        // A shorter work day counts the same three days, shorter.
        let short = WorkSchedule {
            day_minutes: 240,
            ..schedule
        };
        assert_eq!(
            working_minutes(
                &short,
                &in_zone("2026-11-23 00:00"),
                &in_zone("2026-11-26 00:00")
            ),
            3 * 240
        );
    }

    #[test]
    fn time_058_working_minutes_a_day_of_a_clock_change() {
        // Every day works and a day holds all of its real minutes.
        let whole = WorkSchedule {
            day_minutes: 1440,
            days: vec![1, 2, 3, 4, 5, 6, 7],
            week_start: 1,
        };
        // Berlin, 2026: the 29th of March has 23 hours.
        assert_eq!(
            working_minutes(
                &whole,
                &in_zone("2026-03-29 00:00"),
                &in_zone("2026-03-30 00:00")
            ),
            23 * 60
        );
        // The 25th of October has 25, capped at one day.
        assert_eq!(
            working_minutes(
                &whole,
                &in_zone("2026-10-25 00:00"),
                &in_zone("2026-10-26 00:00")
            ),
            24 * 60
        );
        // One to four on the long day: four real hours, three on the wall clock.
        assert_eq!(
            working_minutes(
                &whole,
                &in_zone("2026-10-25 01:00"),
                &in_zone("2026-10-25 04:00")
            ),
            4 * 60
        );
        // One to four on the short day: two real hours.
        assert_eq!(
            working_minutes(
                &whole,
                &in_zone("2026-03-29 01:00"),
                &in_zone("2026-03-29 04:00")
            ),
            2 * 60
        );
    }

    #[test]
    fn time_058_working_minutes_the_end_before_the_start() {
        let schedule = WorkSchedule::default();
        let start = in_zone("2026-11-23 09:00");
        assert_eq!(working_minutes(&schedule, &start, &start), 0);
        assert_eq!(
            working_minutes(&schedule, &start, &in_zone("2026-11-23 08:00")),
            0
        );
        assert_eq!(
            working_minutes(&schedule, &start, &in_zone("2026-11-20 08:00")),
            0
        );
    }

    #[test]
    fn time_058_working_minutes_a_day_off_at_the_start() {
        let schedule = WorkSchedule::default();
        // From Friday 18:00 to Monday 12:00: Friday gives 6 hours, Monday 8 at most 8.
        assert_eq!(
            working_minutes(
                &schedule,
                &in_zone("2026-11-27 18:00"),
                &in_zone("2026-11-30 12:00")
            ),
            6 * 60 + 8 * 60
        );
        // The same moments in a zone where they fall on Saturday and Sunday: nothing.
        let kiritimati = TimeZone::get("Pacific/Kiritimati").unwrap();
        let saturday = in_zone("2026-11-27 18:00").with_time_zone(kiritimati.clone());
        let sunday = in_zone("2026-11-28 12:00").with_time_zone(kiritimati);
        assert_eq!(working_minutes(&schedule, &saturday, &sunday), 0);
    }

    #[test]
    fn time_003_working_days_and_week_start_are_validated() {
        use serde_json::Value;
        use serde_json::json;

        // What a value stores: the normalized JSON, or null for the default.
        let stored = |value: serde_json::Value| {
            settings::prepare(WORK_SCHEDULE.key, Some(&value))
                .map(|change| change.value().cloned().unwrap_or(Value::Null))
        };
        let read = |value: serde_json::Value| {
            serde_json::from_value::<WorkSchedule>(stored(value).unwrap()).unwrap()
        };
        // The days are stored ascending; the week may start on any day, working or not.
        assert_eq!(
            read(json!({ "day_minutes": 450, "days": [5, 1, 3], "week_start": 7 })),
            WorkSchedule {
                day_minutes: 450,
                days: vec![1, 3, 5],
                week_start: 7
            }
        );
        // A week has as many days as work in it.
        let three_days: Schedule =
            read(json!({ "day_minutes": 450, "days": [5, 1, 3], "week_start": 7 })).into();
        assert_eq!(duration::parse("1w", three_days), Ok(3 * 450));
        assert_eq!(Schedule::default(), WorkSchedule::default().into());
        // The default in any order is not stored: it is the same as no row.
        assert!(
            stored(json!({ "day_minutes": 480, "days": [5, 4, 3, 2, 1], "week_start": 1 }))
                .unwrap()
                .is_null()
        );

        let day = "must be a day of the week, 1 (Monday) to 7 (Sunday)";
        for (value, reason) in [
            (
                json!({ "day_minutes": 29, "days": [1], "week_start": 1 }),
                "must be from 30 to 1440",
            ),
            (
                json!({ "day_minutes": 1441, "days": [1], "week_start": 1 }),
                "must be from 30 to 1440",
            ),
            (
                json!({ "day_minutes": 480, "days": [], "week_start": 1 }),
                "choose at least one working day",
            ),
            (
                json!({ "day_minutes": 480, "days": [1, 2, 2], "week_start": 1 }),
                "a day of the week is named twice",
            ),
            (
                json!({ "day_minutes": 480, "days": [0, 1], "week_start": 1 }),
                "days of the week are 1 (Monday) to 7 (Sunday)",
            ),
            (
                json!({ "day_minutes": 480, "days": [8], "week_start": 1 }),
                "days of the week are 1 (Monday) to 7 (Sunday)",
            ),
            (
                json!({ "day_minutes": 480, "days": [1], "week_start": 0 }),
                day,
            ),
            (
                json!({ "day_minutes": 480, "days": [1], "week_start": 8 }),
                day,
            ),
        ] {
            match settings::prepare(WORK_SCHEDULE.key, Some(&value)) {
                Err(settings::SettingError::Invalid { message, .. }) => {
                    assert_eq!(message, reason, "{value}")
                }
                other => panic!("{value}: {other:?}"),
            }
        }
    }

    #[test]
    fn time_042_the_aggregates() {
        use aggregate::{Measured, Totals};

        let none = Measured::default();
        assert_eq!(
            (
                none.remaining(),
                none.underestimation(),
                none.actual_estimation()
            ),
            (0, 0, None)
        );

        // Over the estimation: nothing remains, the overrun counts, the actual estimate grows.
        let over = Measured {
            estimation: Some(480),
            spent: 600,
            resolved: false,
            original: None,
        };
        assert_eq!(
            (
                over.remaining(),
                over.underestimation(),
                over.actual_estimation()
            ),
            (0, 120, Some(600))
        );

        let under = Measured {
            estimation: Some(480),
            spent: 120,
            resolved: false,
            original: None,
        };
        assert_eq!(
            (
                under.remaining(),
                under.underestimation(),
                under.actual_estimation()
            ),
            (360, 0, Some(480))
        );

        // A resolved issue has nothing remaining, and its overrun moves no actual estimate.
        let resolved = Measured {
            resolved: true,
            ..over
        };
        assert_eq!(
            (
                resolved.remaining(),
                resolved.underestimation(),
                resolved.actual_estimation()
            ),
            (0, 120, Some(480))
        );

        let original = Measured {
            original: Some(240),
            ..under
        };
        assert_eq!(
            Totals::of([none, over, under, resolved, original]),
            Totals {
                estimation: 4 * 480,
                actual_estimation: 600 + 3 * 480,
                // The original estimation of an issue without one is its current one.
                original: 3 * 480 + 240,
                spent: 2 * (600 + 120),
                remaining: 2 * 360,
                underestimation: 2 * 120,
            }
        );
        assert_eq!(Totals::of([]), Totals::default());
    }
}
