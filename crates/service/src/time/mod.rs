//! Time tracking (TIME, plan step 2.4): the work schedule durations are read with, the lists
//! a time entry may carry — global, and as each project offers them — and tracking as a setting
//! of a project, the time entries of issues and the sums they make.

pub mod attributes;
pub mod entries;
pub mod jobs;
pub mod project;
pub mod rollup;
pub mod tracking;

use prostor_domain::duration::Schedule;
use prostor_domain::settings::{Definition, WORK_SCHEDULE};
use prostor_domain::time::WorkSchedule;
use prostor_store::settings as store_settings;
use sqlx::PgConnection;

use crate::Result;

/// The work schedule durations are read with: the stored setting, else the default — and the
/// default again for a stored value that no longer validates, as with every setting. One read by
/// primary key; no second cache.
pub async fn schedule(conn: &mut PgConnection) -> Result<Schedule> {
    Ok(work_schedule(conn).await?.into())
}

/// The work schedule under its own type, as the working minutes read it (TIME-058) and as
/// [`schedule`] answers durations with.
pub async fn work_schedule(conn: &mut PgConnection) -> Result<WorkSchedule> {
    let stored = store_settings::value(conn, WORK_SCHEDULE.key).await?;
    let parsed = stored
        .and_then(|value| Definition::parse(&WORK_SCHEDULE, &value).ok())
        .and_then(|value| serde_json::from_value::<WorkSchedule>(value).ok());
    Ok(parsed.unwrap_or_default())
}
