//! The background work of time tracking. `time.purge` takes a deleted attribute, or one of its
//! values, off the entries in batches (TIME-021, TIME-025): each batch is its own transaction and
//! the work is idempotent, so a job interrupted anywhere runs again safely. `time.setup` converts
//! a project whose tracking was switched on (TIME-011).

use prostor_domain::Actor;
use prostor_domain::ProjectId;
use prostor_domain::UserId;
use prostor_domain::access::Access;
use prostor_store::issues;
use prostor_store::jobs::{self, Enqueue, Enqueued, JobContext, JobError, JobKind};
use prostor_store::time::entries::{self, SETUP_BATCH};
use prostor_store::time::{self as store, PURGE_BATCH};
use prostor_store::{PgConnection, PgPool};
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Takes a deleted attribute, or one of its values, off the entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Purge {
    pub attribute: i64,
    /// `None`: the whole attribute.
    pub value: Option<i64>,
}

impl JobKind for Purge {
    const KIND: &'static str = "time.purge";
    const CANCELLABLE: bool = false;
    const MAX_ATTEMPTS: i32 = 3;
}

/// Queues the purge as part of the caller's transaction; at most one runs at a time for an
/// attribute and a value.
pub(crate) async fn enqueue_purge(
    conn: &mut PgConnection,
    actor: &Access,
    job: Purge,
) -> Result<Enqueued, Error> {
    Ok(jobs::enqueue(
        conn,
        &job,
        Enqueue {
            initiator: Actor::User(actor.user()),
            unique_key: Some(format!(
                "{}:{}:{}",
                Purge::KIND,
                job.attribute,
                job.value.unwrap_or(0)
            )),
            ..Enqueue::default()
        },
    )
    .await?)
}

/// Converts a project for tracking (TIME-011, plan §7.1). Phase one makes one opening-balance
/// entry for each issue that holds a value in the spent field and has no entry — when the
/// field held any; phase two recomputes every sum of the project from its entries. Each batch
/// is its own transaction, so logging stays open meanwhile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setup {
    pub project: ProjectId,
    /// The spent field held values when the job was queued.
    pub balance: bool,
    /// Who switched tracking on: the author and the creator of the opening balances.
    pub initiator: UserId,
}

impl JobKind for Setup {
    const KIND: &'static str = "time.setup";
    const CANCELLABLE: bool = true;
    const MAX_ATTEMPTS: i32 = 3;
}

/// Queues the conversion as part of the caller's transaction; at most one is queued or runs for
/// a project, and a later request keeps the job that is already there.
pub(crate) async fn enqueue_setup(
    conn: &mut PgConnection,
    actor: &Access,
    job: Setup,
) -> Result<Enqueued, Error> {
    Ok(jobs::enqueue(
        conn,
        &job,
        Enqueue {
            initiator: Actor::User(actor.user()),
            unique_key: Some(format!("{}:{}", Setup::KIND, job.project)),
            ..Enqueue::default()
        },
    )
    .await?)
}

/// Runs the purge to the end.
pub async fn run(pool: &PgPool, ctx: &JobContext, job: Purge) -> Result<(), JobError> {
    // A whole attribute is offered nowhere from now on; its values stay on the entries until
    // their batch comes (TIME-024).
    if job.value.is_none() {
        let mut tx = pool.begin().await?;
        store::detach_everywhere(&mut tx, job.attribute).await?;
        tx.commit().await?;
    }
    let total = remaining(pool, job).await?;
    let mut done = 0;
    loop {
        ctx.check()?;
        let mut tx = pool.begin().await?;
        let touched = match job.value {
            Some(value) => {
                // Only a value of the built-in work type types entries; for any other value the
                // second statement touches nothing.
                store::purge_value_rows(&mut tx, value, PURGE_BATCH).await?
                    + store::untype(&mut tx, value, PURGE_BATCH).await?
            }
            None => store::purge_attribute_rows(&mut tx, job.attribute, PURGE_BATCH).await?,
        };
        tx.commit().await?;
        if touched == 0 {
            break;
        }
        // An entry logged meanwhile makes the work longer than the count at the start.
        done = (done + i64::try_from(touched).unwrap_or(i64::MAX)).min(total);
        ctx.progress(done, Some(total), None).await?;
    }
    // What came after the last batch goes by cascade. An entry typed with the value in that
    // moment refuses the delete, and the job runs again: the type is the first thing to go.
    let mut tx = pool.begin().await?;
    match job.value {
        Some(value) => store::delete_value(&mut tx, value).await?,
        None => store::delete_attribute(&mut tx, job.attribute).await?,
    }
    tx.commit().await?;
    ctx.progress(total, Some(total), None).await
}

async fn remaining(pool: &PgPool, job: Purge) -> Result<i64, JobError> {
    match job.value {
        Some(value) => store::value_remaining(pool, value).await,
        None => store::attribute_remaining(pool, job.attribute).await,
    }
    .map_err(Into::into)
}

/// Runs the conversion of the project to the end. Each batch of issues is its own transaction,
/// with the locks the writers take, so logging stays open between batches; a batch interrupted
/// anywhere runs again safely, since a value becomes a balance only on an issue without a live
/// entry, and a sum is the same however often it is recomputed. The project's `setup_job_id`
/// clears at the end.
pub async fn run_setup(pool: &PgPool, ctx: &JobContext, job: Setup) -> Result<(), JobError> {
    let mut conn = pool.acquire().await?;
    let total = entries::count_issues(&mut *conn, job.project).await?;
    drop(conn);
    let mut after = 0;
    let mut converted: i64 = 0;
    let mut resynced: i64 = 0;
    loop {
        ctx.check()?;
        let mut tx = pool.begin().await?;
        let batch = issues::ids_of_project(&mut *tx, job.project, after, SETUP_BATCH).await?;
        if batch.is_empty() {
            break;
        }
        entries::lock_issues(&mut tx, &batch).await?;
        let tracking = store::tracking(&mut *tx, job.project).await?;
        let mut balances = Vec::new();
        if job.balance
            && let Some(spent) = tracking.spent_field_id
        {
            let made = crate::time::entries::opening_balances(
                &mut tx,
                job.project,
                spent,
                &batch,
                job.initiator,
            )
            .await
            .map_err(retry)?;
            converted += i64::try_from(made.len()).unwrap_or(i64::MAX);
            balances = made;
        }
        entries::resync(&mut tx, &batch).await?;
        // Each balance reaches its issue's history as a silent record (TIME-011) and its topic
        // as an event (TIME-064); the issue's sums do not move, so the issue itself stays.
        let mut events = crate::live::Batch::new();
        crate::time::entries::balance_history(&mut tx, &mut events, &balances, job.initiator)
            .await
            .map_err(retry)?;
        events.publish(&mut tx).await.map_err(retry)?;
        tx.commit().await?;
        // The loop ends on an empty batch, so a batch has a last issue.
        let Some(last) = batch.last() else {
            break;
        };
        after = *last;
        resynced += i64::try_from(batch.len()).unwrap_or(i64::MAX);
        ctx.progress(resynced, Some(total), None).await?;
    }
    let mut tx = pool.begin().await?;
    store::set_setup_job(&mut tx, job.project, None).await?;
    tx.commit().await?;
    ctx.save_results(&serde_json::json!({ "converted": converted, "resynced": resynced }))
        .await
}

fn retry(error: crate::Error) -> JobError {
    JobError::Retry(error.to_string())
}
