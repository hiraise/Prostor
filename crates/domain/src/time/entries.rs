//! The rules of a time entry that need no database (TIME-014, TIME-027, TIME-028): the minutes,
//! the date, the description and one value per list. What depends on the project — the type of
//! work and the lists it offers — the service checks with the store.

use time::Date;

use crate::comments;
use crate::duration::DURATION_MAX;
use crate::validation::{Problem, Rejection};

/// Records one request logs at most (TIME-029: several records are one request).
pub const RECORDS_MAX: usize = 100;

/// Why a write on the entries of a project is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeRefusal {
    /// The project does not track time, or its spent field is not chosen: the code
    /// `time_tracking_off`.
    TrackingOff,
}

impl TimeRefusal {
    pub fn message(self) -> &'static str {
        match self {
            TimeRefusal::TrackingOff => "the project does not track time",
        }
    }
}

/// Why an entry is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimeEntryKind {
    /// Time that was logged.
    Work,
    /// A value moved from the spent field when the project began tracking (TIME-011).
    Balance,
}

impl TimeEntryKind {
    pub fn key(self) -> &'static str {
        match self {
            TimeEntryKind::Work => "work",
            TimeEntryKind::Balance => "balance",
        }
    }

    /// The kind a stored row names.
    pub fn parse(key: &str) -> Option<Self> {
        match key {
            "work" => Some(Self::Work),
            "balance" => Some(Self::Balance),
            _ => None,
        }
    }
}

/// A record to log, through the rules of this module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRecord {
    pub date: Date,
    pub minutes: i32,
    /// A value of the work type the project offers.
    pub r#type: Option<i64>,
    /// One value per list the project offers: `(attribute, value)`.
    pub attributes: Vec<(i64, i64)>,
    /// Markdown; blank is none.
    pub description: Option<String>,
}

/// The minutes of an entry: 1…[`DURATION_MAX`].
pub fn minutes(raw: i32) -> Result<i32, Rejection> {
    if raw < 1 {
        return Err(Rejection::new(
            Problem::OutOfRange,
            "minutes is less than 1",
        ));
    }
    if i64::from(raw) > DURATION_MAX {
        return Err(Rejection::new(
            Problem::OutOfRange,
            format!("minutes is more than {DURATION_MAX}"),
        ));
    }
    Ok(raw)
}

/// The day the time was spent: a calendar day of years 1–9999 (a later year does not parse).
pub fn date(raw: Date) -> Result<Date, Rejection> {
    if raw.year() < 1 {
        return Err(Rejection::new(
            Problem::OutOfRange,
            "the date is before year 1",
        ));
    }
    Ok(raw)
}

/// The description: Markdown through the rule comments use, at most 64 KiB; blank is none.
pub fn description(raw: Option<&str>) -> Result<Option<String>, Rejection> {
    raw.map(|raw| comments::text(raw, true))
        .transpose()
        .map(|text| text.filter(|text| !text.is_empty()))
}

/// The first pair whose list an earlier pair already named, if any.
pub fn repeated_attribute(pairs: &[(i64, i64)]) -> Option<usize> {
    pairs
        .iter()
        .enumerate()
        .find(|(index, (attribute, _))| pairs[..*index].iter().any(|p| &p.0 == attribute))
        .map(|(index, _)| index)
}

#[cfg(test)]
mod tests {
    use time::Date;
    use time::Month;

    use super::*;

    #[test]
    fn time_028_the_rules_of_a_record() {
        use crate::duration::DURATION_MAX;

        assert_eq!(minutes(1), Ok(1));
        assert_eq!(
            minutes(i32::try_from(DURATION_MAX).unwrap()),
            Ok(1_000_000_000)
        );
        for raw in [0, -5, i32::MAX] {
            let found = minutes(raw).unwrap_err();
            assert_eq!(
                (found.problem, found.message.as_str()),
                (Problem::OutOfRange, {
                    if raw == i32::MAX {
                        "minutes is more than 1000000000"
                    } else {
                        "minutes is less than 1"
                    }
                }),
                "{raw}"
            );
        }

        let day = Date::from_calendar_date(2026, Month::November, 28).unwrap();
        assert_eq!(date(day), Ok(day));
        assert_eq!(date(Date::MIN).unwrap_err().problem, Problem::OutOfRange);

        assert_eq!(description(None), Ok(None));
        assert_eq!(description(Some("   ")), Ok(None));
        assert_eq!(
            description(Some("  fixed the ring  ")),
            Ok(Some("  fixed the ring".to_owned()))
        );
        let long = "a".repeat(comments::TEXT_MAX + 1);
        assert_eq!(
            description(Some(&long)).unwrap_err().problem,
            Problem::TooLong
        );
        // The limit itself is fine.
        assert_eq!(
            description(Some(&"a".repeat(comments::TEXT_MAX)))
                .unwrap()
                .map(|d| d.len()),
            Some(comments::TEXT_MAX)
        );

        assert_eq!(repeated_attribute(&[(1, 2), (3, 4)]), None);
        assert_eq!(repeated_attribute(&[(1, 2), (3, 4), (1, 5)]), Some(2));
        assert_eq!(repeated_attribute(&[]), None);
        assert_eq!(
            TimeEntryKind::parse("balance"),
            Some(TimeEntryKind::Balance)
        );
        assert_eq!(TimeEntryKind::parse("other"), None);
        assert_eq!(TimeEntryKind::Work.key(), "work");
        assert_eq!(RECORDS_MAX, 100);
    }
}
