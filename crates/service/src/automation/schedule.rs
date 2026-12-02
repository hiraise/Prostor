//! Scheduled rules (step 2.3 §7.1–§7.2, AUT-005, AUT-006; D-074). [`tick`] is the scheduler's
//! step. `scheduled_runs` keeps one row per attached, enabled scheduled module and project —
//! created and dropped here, so no attach path has to remember it — and a row whose time has
//! come queues a job of kind `automation.schedule` and moves on to its next time in the same
//! transaction. Runs of one rule in one project never overlap (one queued or running job per
//! pair, by the job's unique key), and a period missed while the server was down is one
//! catch-up run, not one per period: the next time counts from now, never from the time that
//! was missed. [`run`] is the job: the rule's query names the issues, each gets a transaction
//! of its own, and one failure costs its issue alone.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use prostor_domain::access::Access;
use prostor_domain::{Actor, IssueId, ProjectId};
use prostor_script::{self as script, Host as ScriptHost, Limits};
use prostor_store::PgPool;
use prostor_store::automation::scheduled_state as row_state;
use prostor_store::automation::{self as store, ScheduledPair};
use prostor_store::jobs::{self, Enqueue, JobContext, JobError, JobKind};
use prostor_store::projects as store_projects;
use prostor_store::settings as store_settings;
use prostor_store::users;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::engine::{self, Label, Line, QueryHost, Rule};
use super::{Traces, compile_of};
use crate::Error;
use crate::access;
use crate::search::{self, SearchInput};

/// How often the scheduler's task takes a step (§7.2).
pub const TICK: Duration = Duration::from_secs(30);

/// Rows one step takes; the rest wait for the next.
const DUE_MAX: i64 = 500;

/// Issues one page of the walk reads: one search page.
const PAGE: u32 = search::LIMIT_MAX;

/// Issues one progress report covers: one database write per batch, not per issue.
const REPORT: usize = 10;

/// Failures kept whole in the job's results; the count keeps the rest.
const FAILURES_MAX: usize = 100;

/// The payload of `automation.schedule`: one run of one scheduled module in one project. `due`
/// is the time the run was owed — a whole downtime in the past for a catch-up run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleRun {
    pub module: i64,
    pub project: ProjectId,
    pub due: OffsetDateTime,
}

impl JobKind for ScheduleRun {
    const KIND: &'static str = "automation.schedule";
    const CANCELLABLE: bool = true;
}

/// One queued or running job per module and project: the key that keeps runs from overlapping.
fn unique_key(module: i64, project: ProjectId) -> String {
    format!("automation.schedule:{module}:{project}")
}

/// What a schedule says about the moment after now.
#[derive(Debug, PartialEq)]
enum Next {
    /// It fires then.
    At(OffsetDateTime),
    /// It parses, and nothing comes within the search window.
    Never,
    /// It does not parse, or the rule declares none.
    Broken(String),
}

/// The next time an expression fires in a zone, strictly after `now` (§7.1). The expression
/// walks the zone's own clock, and the answer is the instant that clock shows it: at a
/// daylight-saving gap the moment just past the gap, at an overlap the first of the two.
/// `Err` when the text does not parse.
pub fn next_after(
    cron: &str,
    now: OffsetDateTime,
    zone: &jiff::tz::TimeZone,
) -> Result<Option<OffsetDateTime>, String> {
    let local = jiff::Timestamp::from_second(now.unix_timestamp())
        .map_err(|error| format!("the clock reads {error}"))?
        .to_zoned(zone.clone())
        .datetime();
    let after = script::Wall {
        year: i32::from(local.year()),
        month: u8::try_from(local.month()).unwrap_or(u8::MAX),
        day: u8::try_from(local.day()).unwrap_or(u8::MAX),
        hour: u8::try_from(local.hour()).unwrap_or(u8::MAX),
        minute: u8::try_from(local.minute()).unwrap_or(u8::MAX),
        second: u8::try_from(local.second()).unwrap_or(u8::MAX),
    };
    let Some(next) = script::schedule::next(cron, after)? else {
        return Ok(None);
    };
    let shown = jiff::civil::DateTime::new(
        next.year as i16,
        next.month as i8,
        next.day as i8,
        next.hour as i8,
        next.minute as i8,
        next.second as i8,
        0,
    )
    .map_err(|error| error.to_string())?;
    let ambiguous = zone.to_ambiguous_zoned(shown);
    let zoned = match ambiguous.offset() {
        // The clock jumps over this time: the run lands just past the gap.
        jiff::tz::AmbiguousOffset::Gap { .. } => ambiguous.later(),
        // The time comes twice: the run takes the first.
        jiff::tz::AmbiguousOffset::Fold { .. } => ambiguous.earlier(),
        jiff::tz::AmbiguousOffset::Unambiguous { .. } => ambiguous.unambiguous(),
    }
    .map_err(|error| {
        format!("no moment exists at which a clock shows {shown} in this zone: {error}")
    })?;
    let at = OffsetDateTime::from_unix_timestamp(zoned.timestamp().as_second())
        .map_err(|error| error.to_string())?;
    Ok(Some(at))
}

/// The cron expressions a step needs, read from each set's compiled declarations, once per set.
struct Crons {
    sets: HashMap<i64, Arc<script::Outcome>>,
    of_module: HashMap<i64, Option<String>>,
}

impl Crons {
    fn new() -> Self {
        Self {
            sets: HashMap::new(),
            of_module: HashMap::new(),
        }
    }

    /// The normalized cron the module declares: `None` when its set does not compile or its
    /// declaration carries none.
    async fn of(
        &mut self,
        conn: &mut PgConnection,
        pair: &ScheduledPair,
    ) -> Result<Option<String>, Error> {
        if let Some(cron) = self.of_module.get(&pair.module_id) {
            return Ok(cron.clone());
        }
        let outcome = match self.sets.entry(pair.set_id) {
            Entry::Occupied(slot) => Arc::clone(slot.get()),
            Entry::Vacant(slot) => {
                let rows = store::modules(&mut *conn, pair.set_id).await?;
                let outcome = compile_of(pair.set_id, &rows);
                slot.insert(Arc::clone(&outcome));
                outcome
            }
        };
        let cron = outcome
            .declarations
            .get(&pair.module_name)
            .and_then(|declaration| declaration.cron.clone());
        self.of_module.insert(pair.module_id, cron.clone());
        Ok(cron)
    }

    /// Why a module declares no cron: what the compile said of it — an expression that does
    /// not parse, or whatever else keeps the module from declaring itself.
    fn problem_of(&self, pair: &ScheduledPair) -> String {
        self.sets
            .get(&pair.set_id)
            .and_then(|outcome| {
                outcome
                    .problems
                    .iter()
                    .find(|problem| problem.module == pair.module_name)
            })
            .map(|problem| problem.message.clone())
            .unwrap_or_else(|| "the rule declares no cron expression".to_owned())
    }
}

/// The module's schedule after `now`.
async fn next_of(
    crons: &mut Crons,
    conn: &mut PgConnection,
    pair: &ScheduledPair,
    now: OffsetDateTime,
    zone: &jiff::tz::TimeZone,
) -> Result<Next, Error> {
    let Some(cron) = crons.of(conn, pair).await? else {
        return Ok(Next::Broken(crons.problem_of(pair)));
    };
    Ok(match next_after(&cron, now, zone) {
        Ok(Some(at)) => Next::At(at),
        Ok(None) => Next::Never,
        Err(reason) => Next::Broken(reason),
    })
}

/// The instance's zone (`default_time_zone`): UTC when none is set or the name is unknown.
async fn zone_of(conn: &mut PgConnection) -> jiff::tz::TimeZone {
    let name = store_settings::value(conn, "default_time_zone")
        .await
        .ok()
        .flatten()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "UTC".to_owned());
    jiff::tz::TimeZone::get(&name).unwrap_or_else(|error| {
        tracing::warn!(
            %name,
            %error,
            "the instance's time zone is unknown: the scheduler runs in UTC"
        );
        jiff::tz::TimeZone::UTC
    })
}

/// One step of the scheduler (§7.2), in a transaction of its own: the rows of pairs no longer
/// attached go, pairs without a row start at their next time, and every row whose time has
/// come queues its job and moves on. A schedule that does not work — an expression that does
/// not parse, or never comes — is reported in the rule log once and read again every step, so
/// a fix takes effect at once. Answers how many jobs the step queued.
pub async fn tick(pool: &PgPool, now: OffsetDateTime) -> Result<usize, Error> {
    let mut tx = pool.begin().await?;
    store::prune_scheduled(&mut tx).await?;
    let mut queued = super::timers::step(&mut tx, now).await?;
    let zone = zone_of(&mut tx).await;
    let mut crons = Crons::new();
    for pair in store::unscheduled(&mut *tx).await? {
        // A schedule that does not work starts due: the loop below reports it.
        let start = match next_of(&mut crons, &mut tx, &pair, now, &zone).await? {
            Next::At(at) => at,
            _ => now,
        };
        store::insert_scheduled(&mut tx, pair.module_id, pair.project_id, start).await?;
    }
    for due in store::scheduled_due(&mut tx, now, DUE_MAX).await? {
        let pair = &due.pair;
        match next_of(&mut crons, &mut tx, pair, now, &zone).await? {
            Next::At(next) => {
                // A row parked as invalid is not owed a run for the time it stood broken: it
                // starts afresh at its next time.
                if due.last_state == row_state::INVALID {
                    store::set_scheduled_state(
                        &mut *tx,
                        pair.module_id,
                        pair.project_id,
                        row_state::IDLE,
                    )
                    .await?;
                } else {
                    let run = ScheduleRun {
                        module: pair.module_id,
                        project: pair.project_id,
                        due: due.next_run_at,
                    };
                    let options = Enqueue {
                        initiator: Actor::System,
                        unique_key: Some(unique_key(pair.module_id, pair.project_id)),
                        ..Enqueue::default()
                    };
                    // A job of this pair still queued or running keeps the key: the run waits
                    // for it, and a later step finds the row due again.
                    if jobs::enqueue(&mut tx, &run, options).await?.created {
                        store::set_scheduled_state(
                            &mut *tx,
                            pair.module_id,
                            pair.project_id,
                            row_state::RUNNING,
                        )
                        .await?;
                        queued += 1;
                    }
                }
                store::advance_scheduled(
                    &mut tx,
                    pair.module_id,
                    pair.project_id,
                    due.next_run_at,
                    next,
                )
                .await?;
            }
            Next::Never => {
                parked(
                    &mut tx,
                    pair,
                    &due.last_state,
                    "its cron expression never fires",
                )
                .await?;
            }
            Next::Broken(reason) => {
                parked(&mut tx, pair, &due.last_state, &reason).await?;
            }
        }
    }
    tx.commit().await?;
    Ok(queued)
}

/// Reports a schedule that does not work, once, and parks its row: the row stays due, so every
/// step reads the declaration again.
async fn parked(
    conn: &mut PgConnection,
    pair: &ScheduledPair,
    last_state: &str,
    reason: &str,
) -> Result<(), Error> {
    if last_state != row_state::INVALID {
        store::append_log(
            &mut *conn,
            pair.set_id,
            pair.module_id,
            Some(pair.project_id),
            "error",
            &format!(
                "the scheduled rule {}.{} does not run: {reason}",
                pair.set_machine_name, pair.module_name
            ),
        )
        .await?;
    }
    store::set_scheduled_state(
        &mut *conn,
        pair.module_id,
        pair.project_id,
        row_state::INVALID,
    )
    .await?;
    Ok(())
}

/// The scheduler's task (§7.2): a step every [`TICK`] until `stop`, the first one at once — a
/// period missed while the server was down is caught up as soon as it is back. A failed step
/// is logged and left to the next.
pub async fn ticker(pool: PgPool, stop: impl Future<Output = ()>) {
    let mut stop = std::pin::pin!(stop);
    let mut beat = tokio::time::interval(TICK);
    beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = &mut stop => return,
            _ = beat.tick() => {}
        }
        match tick(&pool, OffsetDateTime::now_utc()).await {
            Ok(queued) if queued > 0 => {
                tracing::debug!(queued, "the scheduler queued scheduled runs");
            }
            Err(error) => tracing::warn!(%error, "the scheduler's step failed"),
            Ok(_) => {}
        }
    }
}

/// The job (§7.2): runs the rule over the issues its query names, in the project the rule is
/// attached to, as the automation account. The query is read once per run; the issues are
/// collected before the first one changes, so the rule's own writes cannot shift the walk
/// under its feet. Each issue is a transaction of its own and a failure costs that issue
/// alone — its message goes to the rule log and to the job's results. A retry of the job
/// resumes after the last issue the failed attempt finished; the batch that was running may
/// come twice, as with any job.
pub async fn run(pool: &PgPool, ctx: &JobContext, job: ScheduleRun) -> Result<(), JobError> {
    fn retry<E: std::fmt::Display>(error: E) -> JobError {
        JobError::Retry(error.to_string())
    }
    let project = job.project;
    let mut conn = pool.acquire().await.map_err(retry)?;
    let conn = &mut *conn;
    let Some(found) = store::scheduled_module(&mut *conn, job.module, project)
        .await
        .map_err(retry)?
    else {
        // Detached, switched off or deleted while the job waited: nothing runs, and no row
        // stays to say it did.
        store::forget_scheduled(&mut *conn, job.module, project)
            .await
            .map_err(retry)?;
        return Ok(());
    };
    store::set_scheduled_state(&mut *conn, job.module, project, row_state::RUNNING)
        .await
        .map_err(retry)?;
    let rule = Rule {
        set: found.set_id,
        module: found.module_id,
        name: found.module_name.clone(),
        project: Some(project),
        label: Label {
            set: found.set_machine_name.clone(),
            module: found.module_name.clone(),
        },
    };
    let rows = store::modules(&mut *conn, rule.set).await.map_err(retry)?;
    let outcome = compile_of(rule.set, &rows);
    let Some(compiled) = outcome.compiled.as_ref() else {
        let first = outcome
            .problems
            .first()
            .map(|problem| {
                format!(
                    "{} (line {:?}): {}",
                    problem.module, problem.line, problem.message
                )
            })
            .unwrap_or_default();
        return Err(refused(
            pool,
            &rule,
            Vec::new(),
            format!("the set does not compile: {first}"),
        )
        .await);
    };
    // What the project calls the fields and values the rule's requirements alias: its `query`
    // names them by that (§7.1), never by a spelling of its own.
    let names = match outcome.declarations.get(&rule.name) {
        Some(declaration) => {
            super::needs::requirement_names(&mut *conn, &declaration.requirements, project)
                .await
                .map_err(retry)?
        }
        None => Default::default(),
    };
    let Some(account) = users::find_by_login(&mut *conn, super::SYSTEM_LOGIN)
        .await
        .map_err(retry)?
    else {
        return Err(JobError::Fail(
            "the automation account is missing".to_owned(),
        ));
    };
    // Every scheduled run is the automation account (AUT-016): full permissions, and the
    // actor of the history its writes leave.
    let system = access::compile(&mut *conn, &account.user)
        .await
        .map_err(retry)?;
    let Some(own) = store_projects::get(&mut *conn, project)
        .await
        .map_err(retry)?
    else {
        return Err(refused(pool, &rule, Vec::new(), "its project is gone".to_owned()).await);
    };
    let facts = engine::Facts::load(&mut *conn, rule.set, project)
        .await
        .map_err(retry)?;
    let actor = engine::user_json(&mut *conn, &account.user)
        .await
        .map_err(JobError::Fail)?;
    let leader = users::get(&mut *conn, own.owner_id)
        .await
        .map_err(retry)?
        .map(|user| user.username);

    // The query (§7.1): the text the rule declares, or what its function answers for this
    // run's project and settings.
    let (asked, lines) = tokio::task::block_in_place(|| {
        let host = Rc::new(QueryHost::new(
            facts,
            &own,
            leader,
            Some(actor),
            names,
            OffsetDateTime::now_utc(),
        ));
        let asked = script::exec::query(
            Rc::clone(&host) as Rc<dyn ScriptHost>,
            compiled,
            &rule.name,
            Limits::default(),
        );
        (asked, host.take_lines())
    });
    if let Some(problem) = asked.problems.first() {
        return Err(refused(
            pool,
            &rule,
            lines,
            format!(
                "its query failed at line {:?}: {}",
                problem.line, problem.message
            ),
        )
        .await);
    }
    log_lines(pool, &rule, lines).await;
    let text = asked.query.clone().unwrap_or_default();
    let input = SearchInput {
        text: text.clone(),
        project: Some(project),
        limit: PAGE,
        ..SearchInput::default()
    };
    let mut ids: Vec<IssueId> = Vec::new();
    let collected = collect(pool, ctx, &system, &input, &mut ids).await;
    match collected {
        Ok(None) => {}
        Ok(Some(problem)) => {
            interrupted(pool, job.module, project).await;
            return Err(refused(
                pool,
                &rule,
                Vec::new(),
                format!("its query `{text}` does not parse: {problem}"),
            )
            .await);
        }
        Err(error) => {
            interrupted(pool, job.module, project).await;
            return Err(error);
        }
    }
    ids.sort_unstable();
    ids.dedup();
    let total = i64::try_from(ids.len()).unwrap_or(i64::MAX);
    let mut after = match ctx.attempt() {
        1 => None,
        _ => resumed(pool, ctx.id()).await.map_err(retry)?,
    };
    let declared = outcome.declarations.get(&rule.name);
    // The options of AUT-006: notifications are left unless the rule is quiet; the `updated`
    // stamp only when the rule asks for it.
    let traces = Traces {
        notify: !declared.is_some_and(|declared| declared.quiet),
        stamp: declared.is_some_and(|declared| declared.stamp_updated),
    };
    let resumed = ids
        .iter()
        .take_while(|id| after.is_some_and(|last| **id <= last))
        .count();
    let mut done = resumed as i64;
    let mut failed = 0i64;
    let mut failures: Vec<Json> = Vec::new();
    let mut stopped = Ok(());
    'walk: for batch in ids.chunks(REPORT) {
        for id in batch {
            if after.is_some_and(|last| *id <= last) {
                continue;
            }
            after = Some(*id);
            if let Err(error) = ctx.check() {
                stopped = Err(error);
                break 'walk;
            }
            done += 1;
            if let Err(message) =
                engine::scheduled(pool, &rule, project, &outcome, *id, &system, traces).await
            {
                failed += 1;
                if failures.len() < FAILURES_MAX {
                    failures.push(json!({ "issue": id, "message": message }));
                }
                log_lines(
                    pool,
                    &rule,
                    vec![("error".to_owned(), format!("issue {id}: {message}"))],
                )
                .await;
            }
        }
        let status = format!("{done} of {total}");
        if let Err(error) = ctx.progress(done, Some(total), Some(&status)).await {
            stopped = Err(error);
            break;
        }
        if let Err(error) = ctx
            .save_results(&json!({
                "done": done,
                "total": total,
                "failed": failed,
                "failures": failures,
                "after": after,
            }))
            .await
        {
            stopped = Err(error);
            break;
        }
    }
    if let Err(error) = stopped {
        interrupted(pool, job.module, project).await;
        return Err(error);
    }
    let mut conn = pool.acquire().await.map_err(retry)?;
    let conn = &mut *conn;
    if failed > 0 {
        store::append_log(
            &mut *conn,
            rule.set,
            rule.module,
            Some(project),
            "warn",
            &format!(
                "the run covered {total} issues: {} stood, {failed} failed",
                total - failed
            ),
        )
        .await
        .map_err(retry)?;
    }
    store::finish_scheduled(
        &mut *conn,
        job.module,
        project,
        if failed > 0 {
            row_state::FAILED
        } else {
            row_state::OK
        },
        OffsetDateTime::now_utc(),
    )
    .await
    .map_err(retry)?;
    Ok(())
}

/// The issues the query names, in keyset pages. `Ok(Some(..))` says why the query does not
/// parse; the job then fails for good instead of retrying.
async fn collect(
    pool: &PgPool,
    ctx: &JobContext,
    system: &Access,
    input: &SearchInput,
    ids: &mut Vec<IssueId>,
) -> Result<Option<String>, JobError> {
    let mut cursor = None;
    loop {
        ctx.check()?;
        let mut page_input = input.clone();
        page_input.cursor = cursor;
        let page = match search::search(pool, system, page_input).await {
            Ok(page) => page,
            Err(Error::InvalidQuery(problems)) => {
                let said: Vec<String> = problems
                    .iter()
                    .map(|problem| {
                        format!(
                            "{:?} at {}..{}",
                            problem.code, problem.span.start, problem.span.end
                        )
                    })
                    .collect();
                return Ok(Some(said.join("; ")));
            }
            Err(other) => return Err(JobError::Retry(other.to_string())),
        };
        ids.extend(page.issues.issues.iter().map(|view| view.issue.id));
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => return Ok(None),
        }
    }
}

/// Where a retry resumes: after the last issue the failed attempt finished, as its results say.
async fn resumed(pool: &PgPool, id: i64) -> Result<Option<IssueId>, sqlx::Error> {
    let Some(previous) = jobs::get(pool, id).await? else {
        return Ok(None);
    };
    Ok(previous
        .payload
        .get("results")
        .and_then(|results| results.get("after"))
        .and_then(Json::as_i64))
}

/// Ends a run that could not start: the lines and the reason reach the rule log, the row says
/// the run failed, and the job fails without another attempt — the next scheduled run is its
/// retry, and an administrator sees the failure among the jobs.
async fn refused(pool: &PgPool, rule: &Rule, mut lines: Vec<Line>, message: String) -> JobError {
    lines.push(("error".to_owned(), message.clone()));
    log_lines(pool, rule, lines).await;
    if let Some(project) = rule.project {
        let _ = store::finish_scheduled(
            pool,
            rule.module,
            project,
            row_state::FAILED,
            OffsetDateTime::now_utc(),
        )
        .await;
    }
    JobError::Fail(format!(
        "the scheduled rule {} did not run: {message}",
        rule.label
    ))
}

/// Notes a run that stopped before its end — cancelled, shut down, or a failure the job
/// retries — so the row does not keep saying it runs.
async fn interrupted(pool: &PgPool, module: i64, project: ProjectId) {
    let _ = store::set_scheduled_state(pool, module, project, row_state::STOPPED).await;
}

/// Writes console lines of a run to the rule log. Best effort: a logging failure never hides
/// the run's own outcome.
async fn log_lines(pool: &PgPool, rule: &Rule, lines: Vec<Line>) {
    let Ok(mut conn) = pool.acquire().await else {
        return;
    };
    for (level, message) in lines {
        let _ = store::append_log(
            &mut conn,
            rule.set,
            rule.module,
            rule.project,
            &level,
            &message,
        )
        .await;
    }
}
