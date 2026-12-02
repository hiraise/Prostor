//! The time of one issue in full (TIME-041): its project's tracking, what the viewer may do
//! with its entries, and what its visible subtasks add. A parent's own values are its own:
//! nothing is written here.

use prostor_domain::access::Access;
use prostor_domain::time::rights::Abilities;
use prostor_domain::time::{Measured, Totals};
use prostor_store::issues::Issue;
use prostor_store::projects;
use prostor_store::time::Tracking;
use prostor_store::time::entries as store;
use sqlx::PgConnection;

use crate::Result;
use crate::issue_links::can_follow;

/// Subtasks one roll-up counts under an issue, at most.
pub const SUBTASKS_MAX: i64 = 200;

/// The time of an issue in full.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Time {
    pub tracking: Tracking,
    pub can: Abilities,
    /// Any entry, a deleted one included.
    pub has_entries: bool,
    /// What the issue and its visible subtasks hold together; `None` without a visible subtask.
    pub subtasks: Option<Sums>,
}

/// The sums over an issue and its visible subtasks, in minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sums {
    /// `None` when neither the issue nor a visible subtask holds an estimation.
    pub estimation: Option<i64>,
    pub spent: i64,
    pub remaining: i64,
    pub underestimation: i64,
}

/// `None` when the project does not track time and the issue has no entry: nothing to show.
pub async fn of(conn: &mut PgConnection, viewer: &Access, issue: &Issue) -> Result<Option<Time>> {
    let tracking = prostor_store::time::tracking(&mut *conn, issue.project_id).await?;
    let has_entries = store::has_entries(&mut *conn, issue.id).await?;
    if !tracking.enabled && !has_entries {
        return Ok(None);
    }
    let subtasks = sums(&mut *conn, viewer, issue).await?;
    Ok(Some(Time {
        tracking,
        can: Abilities::of(viewer, issue.project_id),
        has_entries,
        subtasks,
    }))
}

/// What the issue holds with the subtasks the viewer may follow (`can_follow`, the rule of the
/// subtask counts): one recursive query, one for their projects.
async fn sums(conn: &mut PgConnection, viewer: &Access, issue: &Issue) -> Result<Option<Sums>> {
    let found =
        store::descendants(&mut *conn, std::slice::from_ref(&issue.id), SUBTASKS_MAX).await?;
    if found.is_empty() {
        return Ok(None);
    }
    let mut project_ids: Vec<_> = found.iter().map(|d| d.issue.project_id).collect();
    project_ids.sort_unstable();
    project_ids.dedup();
    let projects = projects::get_many(&mut *conn, &project_ids).await?;
    // A subtask that hangs under the root two ways, or is the root itself in a loop, counts once.
    let mut seen: Vec<prostor_domain::IssueId> = Vec::new();
    let mut visible: Vec<Measured> = Vec::new();
    for found in found {
        if found.issue.id == issue.id || seen.contains(&found.issue.id) {
            continue;
        }
        seen.push(found.issue.id);
        if can_follow(viewer, &found.issue, &projects) {
            visible.push(Measured {
                estimation: found.estimation,
                spent: found.spent,
                resolved: found.issue.resolved_at.is_some(),
                original: None,
            });
        }
    }
    if visible.is_empty() {
        return Ok(None);
    }
    let own = match store::measure(&mut *conn, &[issue.id]).await?.first() {
        Some(found) => Measured {
            estimation: found.estimation,
            spent: found.spent.unwrap_or(0),
            resolved: issue.resolved_at.is_some(),
            original: None,
        },
        None => Measured::default(),
    };
    let totals = Totals::of(std::iter::once(own).chain(visible.iter().copied()));
    let estimated = own.estimation.is_some() || visible.iter().any(|m| m.estimation.is_some());
    Ok(Some(Sums {
        estimation: estimated.then_some(totals.estimation),
        spent: totals.spent,
        remaining: totals.remaining,
        underestimation: totals.underestimation,
    }))
}
