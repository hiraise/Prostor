//! The work schedule (TIME-001…TIME-003): one setting of the instance, for input and display
//! only. Stored minutes never change with it (architecture.md §9.12).

use serde::{Deserialize, Serialize};

use crate::duration::Schedule;

/// The work schedule durations are read and shown with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkSchedule {
    /// Minutes in a work day, 30–1440.
    pub day_minutes: i64,
    /// The working days of the week, 1 = Monday … 7 = Sunday; at least one, stored ascending.
    pub days: Vec<u8>,
    /// The day weeks are counted from for display, 1 = Monday … 7 = Sunday.
    pub week_start: u8,
}

impl Default for WorkSchedule {
    fn default() -> Self {
        Self {
            day_minutes: 8 * 60,
            days: vec![1, 2, 3, 4, 5],
            week_start: 1,
        }
    }
}

impl WorkSchedule {
    /// Whether the day of the week (1 = Monday … 7 = Sunday) is a working one.
    pub fn is_working_day(&self, day: u8) -> bool {
        self.days.contains(&day)
    }

    /// The checked form to store, the days ascending; or an English reason.
    pub fn normalized(self) -> Result<Self, String> {
        if !(30..=1440).contains(&self.day_minutes) {
            return Err("must be from 30 to 1440".to_owned());
        }
        if !(1..=7).contains(&self.week_start) {
            return Err("must be a day of the week, 1 (Monday) to 7 (Sunday)".to_owned());
        }
        let mut days = self.days;
        days.sort_unstable();
        if days.is_empty() {
            return Err("choose at least one working day".to_owned());
        }
        if days.iter().any(|day| !(1..=7).contains(day)) {
            return Err("days of the week are 1 (Monday) to 7 (Sunday)".to_owned());
        }
        if days.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err("a day of the week is named twice".to_owned());
        }
        Ok(Self {
            day_minutes: self.day_minutes,
            days,
            week_start: self.week_start,
        })
    }
}

impl From<WorkSchedule> for Schedule {
    fn from(schedule: WorkSchedule) -> Self {
        Self {
            day: schedule.day_minutes,
            week_days: schedule.days.len() as i64,
        }
    }
}
