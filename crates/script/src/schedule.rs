//! When a cron expression fires next (§7.1, AUT-005). The [`cron`] crate parses the Quartz
//! fields — seconds to year, the day of week 1–7 with 1 = Sunday or `SUN`–`SAT`, the day of the
//! month and the day of the week both holding when neither is `?` — and this module walks them
//! itself: the crate's own search runs on through the years without an end, so an expression
//! that parses but never fires — the 30th of February — would never answer. Wall-clock only:
//! the service places the answer in the instance zone, where the daylight-saving rules live.

use std::str::FromStr;

use cron::TimeUnitSpec;

use crate::declare::normalize_cron;

/// How many years ahead an expression is searched before it counts as never firing.
const YEARS_AHEAD: i32 = 100;

/// A moment as a clock shows it: no zone and no instant behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Wall {
    pub year: i32,
    /// 1–12.
    pub month: u8,
    /// 1–31.
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// The next time the expression fires, strictly after `after`: `Err` when the text does not
/// parse, `None` when nothing fires within the search window. The search is bounded whatever
/// the expression says, so a rule whose day never comes costs a moment, not the ticker.
pub fn next(raw: &str, after: Wall) -> Result<Option<Wall>, String> {
    let schedule = cron::Schedule::from_str(&normalize_cron(raw))
        .map_err(|_| format!("the cron expression `{raw}` does not parse"))?;
    let from = after.year;
    let until = from.saturating_add(YEARS_AHEAD);
    // Years never wrap around; the other fields do, once the day, hour or minute is past.
    for year in schedule.years().iter() {
        let year = year as i32;
        if year < from {
            continue;
        }
        if year > until {
            break;
        }
        for month in schedule.months().iter() {
            let month = month as u8;
            if year == from && month < after.month {
                continue;
            }
            let this_month = year == from && month == after.month;
            for day in schedule.days_of_month().iter() {
                let day = day as u8;
                // The days of this month that are over, and the 31st of a thirty-day month.
                if this_month && day < after.day || day > days_in_month(year, month) {
                    continue;
                }
                if !schedule.days_of_week().is_all()
                    && !schedule.days_of_week().includes(weekday(year, month, day))
                {
                    continue;
                }
                let today = this_month && day == after.day;
                for hour in schedule.hours().iter() {
                    let hour = hour as u8;
                    if today && hour < after.hour {
                        continue;
                    }
                    let this_hour = today && hour == after.hour;
                    for minute in schedule.minutes().iter() {
                        let minute = minute as u8;
                        if this_hour && minute < after.minute {
                            continue;
                        }
                        let this_minute = this_hour && minute == after.minute;
                        for second in schedule.seconds().iter() {
                            let second = second as u8;
                            if this_minute && second <= after.second {
                                continue;
                            }
                            return Ok(Some(Wall {
                                year,
                                month,
                                day,
                                hour,
                                minute,
                                second,
                            }));
                        }
                    }
                }
            }
        }
    }
    Ok(None)
}

/// The days of the month, with the Gregorian leap rule.
fn days_in_month(year: i32, month: u8) -> u8 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match (month, leap) {
        (2, true) => 29,
        (2, false) => 28,
        (4 | 6 | 9 | 11, _) => 30,
        _ => 31,
    }
}

/// The day of the week as the Quartz fields number it: 1 is Sunday, 7 is Saturday.
fn weekday(year: i32, month: u8, day: u8) -> u32 {
    // Days since 1970-01-01, a Thursday (Howard Hinnant's `days_from_civil`).
    let year = i64::from(year) - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted_month = (i64::from(month) + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    (days + 4).rem_euclid(7) as u32 + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Thursday.
    const THURSDAY: Wall = Wall {
        year: 2026,
        month: 11,
        day: 19,
        hour: 9,
        minute: 0,
        second: 0,
    };

    fn wall(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Option<Wall> {
        Some(Wall {
            year,
            month,
            day,
            hour,
            minute,
            second,
        })
    }

    #[test]
    fn the_day_of_week_is_numbered_as_quartz_numbers_it() {
        // 1 is Sunday and 7 is Saturday; the names say the same.
        assert_eq!(
            next("0 0 9 * * 1", THURSDAY).unwrap(),
            wall(2026, 11, 22, 9, 0, 0)
        );
        assert_eq!(
            next("0 0 9 ? * SUN", THURSDAY).unwrap(),
            wall(2026, 11, 22, 9, 0, 0)
        );
        assert_eq!(
            next("0 0 9 * * SAT", THURSDAY).unwrap(),
            wall(2026, 11, 21, 9, 0, 0)
        );
        assert_eq!(
            next("0 0 9 * * 7", THURSDAY).unwrap(),
            wall(2026, 11, 21, 9, 0, 0)
        );
        assert_eq!(
            next("0 0 9 * * MON-FRI", THURSDAY).unwrap(),
            wall(2026, 11, 20, 9, 0, 0)
        );
    }

    #[test]
    fn the_next_time_is_strictly_after() {
        // The moment itself does not count, the next day does.
        assert_eq!(
            next("0 0 9 * * *", THURSDAY).unwrap(),
            wall(2026, 11, 20, 9, 0, 0)
        );
        // A second later it is due again.
        let mut later = THURSDAY;
        later.second = 1;
        assert_eq!(
            next("* * * * * *", later).unwrap(),
            wall(2026, 11, 19, 9, 0, 2)
        );
        // Past the minute of a step: the next step of the same hour.
        let mut evening = THURSDAY;
        evening.hour = 18;
        evening.minute = 20;
        assert_eq!(
            next("0 */15 8-18 * * *", evening).unwrap(),
            wall(2026, 11, 19, 18, 30, 0)
        );
        // Past the last step of the last hour: the next day's first.
        evening.minute = 50;
        assert_eq!(
            next("0 */15 8-18 * * *", evening).unwrap(),
            wall(2026, 11, 20, 8, 0, 0)
        );
    }

    #[test]
    fn the_day_of_month_and_the_day_of_week_both_hold() {
        // The first of a month that is a Sunday: neither field alone.
        assert_eq!(
            next("0 0 9 1 * SUN", THURSDAY).unwrap(),
            wall(2027, 8, 1, 9, 0, 0)
        );
        // With `?` the day of the week stops counting.
        assert_eq!(
            next("0 0 9 1 * ?", THURSDAY).unwrap(),
            wall(2026, 12, 1, 9, 0, 0)
        );
        // Lists, ranges and a step over the days of the month.
        assert_eq!(
            next("0 0 0 1,15/5 * *", THURSDAY).unwrap(),
            wall(2026, 11, 20, 0, 0, 0)
        );
    }

    #[test]
    fn the_month_and_the_year_wrap() {
        assert_eq!(
            next("0 30 23 31 12 * 2026", THURSDAY).unwrap(),
            wall(2026, 12, 31, 23, 30, 0)
        );
        // A year that is over: nothing left.
        assert_eq!(next("0 0 0 1 1 * 2025", THURSDAY).unwrap(), None);
        // February the 29th waits for a leap year.
        assert_eq!(
            next("0 0 12 29 2 *", THURSDAY).unwrap(),
            wall(2028, 2, 29, 12, 0, 0)
        );
    }

    #[test]
    fn an_expression_that_never_fires_answers_none() {
        assert_eq!(next("0 0 0 30 2 *", THURSDAY).unwrap(), None);
        assert_eq!(next("0 0 0 31 4 *", THURSDAY).unwrap(), None);
    }

    #[test]
    fn a_broken_expression_does_not_parse() {
        let problem = next("when the mood strikes", THURSDAY).unwrap_err();
        assert!(problem.contains("does not parse"), "{problem}");
        assert!(next("0 0 25 * * *", THURSDAY).is_err());
    }
}
