//! Timed transitions (§7.3, AUT-011): a transition declared with `after` fires by itself once
//! its source state has held that long — a persistent timer per module, issue and transition,
//! started when the state is entered (re-started, which is the periodic reminder of a
//! self-transition), cancelled when it is left, kept across restarts. The scheduler's ticker
//! of §7.2 queues the due ones as jobs of kind `automation.timer`; the job re-checks the
//! firing against the current definition — the transition gone, the issue moved or no longer
//! in a source state drops it — and applies it as the automation account, in one transaction
//! with the machine's hooks and the on-change cascade.

use prostor_domain::ProjectId;
use prostor_domain::access::Access;
use prostor_domain::automation::names;
use prostor_domain::issues::values::Value;
use prostor_store::PgPool;
use prostor_store::automation as store;
use prostor_store::jobs::{Enqueue, JobContext, JobError, JobKind};
use prostor_store::projects as store_projects;
use prostor_store::users;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::engine::{Label, Rule};
use super::{compile_of, machines};
use crate::Error;
use crate::access;
use crate::live::Batch;

/// How many due timers one step takes (§7.2's `DUE_MAX` answers the same for schedules).
const DUE_MAX: i64 = 1000;

/// The payload of `automation.timer`: one firing of one timer row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimerFire {
    pub timer: i64,
}

impl JobKind for TimerFire {
    const KIND: &'static str = "automation.timer";
    const CANCELLABLE: bool = true;
}

/// The scheduler's half (§7.2): the due timers of machines still attached and enabled become
/// jobs, each under its own unique key — a job still queued or running keeps the key, so a
/// firing never overlaps itself. The row stays until the job's transaction owns it; a crash
/// before that leaves it due, and the next step tries again.
pub async fn step(conn: &mut PgConnection, now: OffsetDateTime) -> Result<usize, Error> {
    store::prune_timers(conn).await?;
    let mut queued = 0;
    for due in store::timers_due(conn, now, DUE_MAX).await? {
        let fire = TimerFire { timer: due.id };
        let options = Enqueue {
            initiator: prostor_domain::Actor::System,
            unique_key: Some(format!("automation.timer:{}", due.id)),
            ..Enqueue::default()
        };
        if prostor_store::jobs::enqueue(conn, &fire, options)
            .await?
            .created
        {
            queued += 1;
        }
    }
    Ok(queued)
}

/// The job: applies the transition the timer waited for, as the automation account, in the
/// issue's own transaction — the value write, the machine's hooks and the on-change cascade
/// all inside it (§7.2's per-issue answer). A timer whose firing no longer holds is dropped
/// with a line in the rule log; the log lines of the run itself land as any rule's do.
pub async fn run(pool: &PgPool, ctx: &JobContext, job: TimerFire) -> Result<(), JobError> {
    let _ = ctx;
    fn retry<E: std::fmt::Display>(error: E) -> JobError {
        JobError::Retry(error.to_string())
    }
    let mut held = pool.acquire().await.map_err(retry)?;
    let conn = &mut *held;
    let Some(timer) = store::timer_of(&mut *conn, job.timer)
        .await
        .map_err(retry)?
    else {
        return Ok(());
    };
    let rule = Rule {
        set: timer.set_id,
        module: timer.module_id,
        name: timer.module_name.clone(),
        project: Some(timer.project_id),
        label: Label {
            set: timer.set_machine_name.clone(),
            module: timer.module_name.clone(),
        },
    };
    // Still attached, enabled and compiled: a machine gone or broken has nothing to fire.
    let attached = store::machine_modules(&mut *conn, timer.project_id)
        .await
        .map_err(retry)?
        .iter()
        .any(|row| row.module_id == timer.module_id);
    if !attached {
        store::delete_timer(&mut *conn, job.timer)
            .await
            .map_err(retry)?;
        return Ok(());
    }
    let rows = store::modules(&mut *conn, rule.set).await.map_err(retry)?;
    let outcome = compile_of(rule.set, &rows);
    let Some(machine) = outcome
        .declarations
        .get(&rule.name)
        .and_then(|declaration| declaration.machine.clone())
    else {
        return Err(dropped(
            pool,
            &rule,
            "its set no longer declares the machine",
            job.timer,
        )
        .await);
    };
    let Some(account) = users::find_by_login(&mut *conn, super::SYSTEM_LOGIN)
        .await
        .map_err(retry)?
    else {
        return Err(JobError::Fail(
            "the automation account is missing".to_owned(),
        ));
    };
    let system = access::compile(&mut *conn, &account.user)
        .await
        .map_err(retry)?;
    fired(
        pool,
        &rule,
        &machine,
        timer.project_id,
        timer.issue_id,
        timer.transition.clone(),
        &system,
        job.timer,
    )
    .await
    .map_err(retry)
}

/// One firing's transaction: lock the issue, own the timer row, re-check the transition
/// against the issue as it stands, then write the target state as a trusted write and let the
/// engine's pass run the hooks, the cascade and the re-arm (§7.3).
#[allow(clippy::too_many_arguments)]
async fn fired(
    pool: &PgPool,
    rule: &Rule,
    machine: &prostor_script::Machine,
    project: ProjectId,
    issue: prostor_domain::IssueId,
    transition: String,
    system: &Access,
    timer: i64,
) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    // A drop the current state of things no longer holds: reported once, the row deleted, the
    // transaction still commits — the log line stays.
    macro_rules! drop_timer {
        ($why:expr) => {{
            store::append_log(
                &mut tx,
                rule.set,
                rule.module,
                Some(project),
                "error",
                &format!(
                    "a timer of the machine {}.{} was dropped: {}",
                    rule.label.set, rule.label.module, $why
                ),
            )
            .await?;
            store::delete_timer(&mut *tx, timer).await?;
            tx.commit().await?;
            return Ok(());
        }};
    }
    let Some(row) = prostor_store::issues::lock(&mut tx, issue).await? else {
        // The issue is gone; the foreign key already dropped the row with it.
        tx.commit().await?;
        return Ok(());
    };
    let issue = row;
    if issue.project_id != project {
        drop_timer!("the issue moved to another project");
    }
    if store_projects::get(&mut *tx, project)
        .await?
        .is_some_and(|found| found.is_archived())
    {
        drop_timer!("the project is archived");
    }
    // The firing belongs to this transaction from here: a rollback gives the row back.
    store::delete_timer(&mut *tx, timer).await?;
    let fields = crate::issues::values::of_project(&mut tx, project).await?;
    let Some(field) = fields
        .0
        .iter()
        .find(|field| machines::governs(machine, field))
        .cloned()
    else {
        drop_timer!("its field is no longer governed");
    };
    let held = machines::held_names(&mut tx, &issue, &fields).await?;
    let shape = machines::shape_of(machine, &held);
    let Some(declared) = shape
        .transitions
        .iter()
        .find(|found| found.name == transition)
    else {
        drop_timer!("the transition is gone from the machine");
    };
    let current = held
        .iter()
        .find(|(name, _)| names::eq_own(name, &field.field.name))
        .map(|(_, value)| value.clone());
    let in_source = current.as_deref().is_some_and(|value| {
        declared
            .from
            .iter()
            .any(|source| names::eq_own(source, value))
    });
    if !in_source {
        drop_timer!("the issue is no longer in the transition's source state");
    }
    let Some(value) = machines::value_of(&mut tx, &field, &declared.to).await? else {
        drop_timer!("the target state has no value in the field's set");
    };
    let mut journal = super::Journal::new();
    let mut batch = Batch::new();
    let mut messages = Vec::new();
    super::engine::write(
        pool,
        &mut tx,
        &mut batch,
        &mut journal,
        system,
        &issue,
        &field,
        Some(&Value::Refs(vec![value])),
        &rule.label,
    )
    .await?;
    // The machine's hooks and the on-change rules of the project, to a fixpoint (§6.2).
    super::run(
        pool,
        &mut tx,
        &mut batch,
        &mut journal,
        system,
        &mut messages,
    )
    .await?;
    for message in &messages {
        let params = message
            .params
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join(" ");
        store::append_log(
            &mut tx,
            rule.set,
            rule.module,
            Some(project),
            "info",
            &format!("{} ({params})", message.code),
        )
        .await?;
    }
    batch.publish(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Reports a timer the current definition no longer holds, and drops it.
async fn dropped(pool: &PgPool, rule: &Rule, why: &str, timer: i64) -> JobError {
    let Ok(mut conn) = pool.acquire().await else {
        return JobError::Fail("no connection for the rule log".to_owned());
    };
    let _ = store::append_log(
        &mut conn,
        rule.set,
        rule.module,
        rule.project,
        "error",
        &format!(
            "a timer of the machine {}.{} was dropped: {why}",
            rule.label.set, rule.label.module
        ),
    )
    .await;
    let _ = store::delete_timer(&mut *conn, timer).await;
    JobError::Fail(format!(
        "the timer of the machine {}.{} was dropped: {why}",
        rule.label.set, rule.label.module
    ))
}
