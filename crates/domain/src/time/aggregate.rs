//! The aggregates of estimation and spent time (TIME-042), shared by boards (BRD-067) and the
//! issue page. A parent's values are its own: what its subtasks add is summed here when read.

/// One issue's estimation and spent time, in minutes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Measured {
    /// The estimation field's value; `None` when the issue has none.
    pub estimation: Option<i64>,
    /// The spent time: the sum of the issue's live entries.
    pub spent: i64,
    pub resolved: bool,
    /// The original-estimation field's value, where a board picks one (BRD-067).
    pub original: Option<i64>,
}

impl Measured {
    /// The estimation minus the spent time of an unresolved issue, never below zero; 0 without
    /// an estimation.
    pub fn remaining(&self) -> i64 {
        if self.resolved {
            return 0;
        }
        self.estimation
            .map_or(0, |estimation| (estimation - self.spent).max(0))
    }

    /// The spent time beyond the estimation, never below zero; 0 without an estimation.
    pub fn underestimation(&self) -> i64 {
        self.estimation
            .map_or(0, |estimation| (self.spent - estimation).max(0))
    }

    /// The estimation plus the underestimation of an unresolved issue: what the issue is now
    /// expected to take. `None` without an estimation.
    pub fn actual_estimation(&self) -> Option<i64> {
        self.estimation.map(|estimation| {
            estimation
                + if self.resolved {
                    0
                } else {
                    self.underestimation()
                }
        })
    }
}

/// The sums over issues, in minutes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    /// The current estimations.
    pub estimation: i64,
    /// The actual estimations ([`Measured::actual_estimation`]).
    pub actual_estimation: i64,
    /// The original estimations; an issue without one counts its current estimation.
    pub original: i64,
    pub spent: i64,
    pub remaining: i64,
    pub underestimation: i64,
}

impl Totals {
    /// Sums the measures of the items.
    pub fn of(items: impl IntoIterator<Item = Measured>) -> Self {
        items
            .into_iter()
            .fold(Self::default(), |totals, item| Self {
                estimation: totals.estimation + item.estimation.unwrap_or(0),
                actual_estimation: totals.actual_estimation + item.actual_estimation().unwrap_or(0),
                original: totals.original + item.original.or(item.estimation).unwrap_or(0),
                spent: totals.spent + item.spent,
                remaining: totals.remaining + item.remaining(),
                underestimation: totals.underestimation + item.underestimation(),
            })
    }
}
