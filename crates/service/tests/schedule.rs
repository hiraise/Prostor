//! Scheduled rules (step 2.3 §7.1–§7.2): the cron in the instance zone, the scheduler's step
//! and its job (AUT-005), and the two options a rule declares (AUT-006). The tests drive the
//! step with a clock of their own and run the job through a real runner.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use prostor_domain::automation::ModuleKind;
use prostor_domain::issues::history::Origin;
use prostor_domain::projects::Template;
use prostor_domain::settings::Language;
use prostor_domain::{IssueId, ProjectId, access::Access};
use prostor_service::access;
use prostor_service::automation::{self as aut};
use prostor_service::issues::{self, NewIssue};
use prostor_service::projects::{self, NewProjectInput};
use prostor_service::setup::{self, Setup};
use prostor_store::PgPool;
use prostor_store::automation as store_aut;
use prostor_store::automation::scheduled_state as row_state;
use prostor_store::issue_history;
use prostor_store::jobs::{Handlers, JobState, Runner, RunnerConfig};
use prostor_store::sessions::Origin as SessionOrigin;
use prostor_store::users;
use prostor_testkit::TestDb;
use sqlx::PgConnection;
use time::OffsetDateTime;
use time::macros::datetime;

/// A Thursday morning; the instance of the tests runs in UTC.
const T0: OffsetDateTime = datetime!(2026-11-05 09:00 UTC);
const DAY: time::Duration = time::Duration::days(1);
const MINUTE: time::Duration = time::Duration::minutes(1);

fn passwords() -> prostor_service::Passwords {
    prostor_service::Passwords::new(4)
}

async fn set_up(pool: &PgPool) {
    setup::prepare(pool, Some("TEST-CODE-2345")).await.unwrap();
    setup::run(
        pool,
        &passwords(),
        Setup {
            code: "TEST-CODE-2345".to_owned(),
            username: "admin".to_owned(),
            full_name: "Anna Admin".to_owned(),
            email: "anna@example.com".to_owned(),
            password: "correct horse".to_owned(),
            system_language: "en".to_owned(),
            base_url: None,
            time_zone: "UTC".to_owned(),
        },
        T0,
        &SessionOrigin::default(),
    )
    .await
    .unwrap();
    // The server's startup creates the automation account; a test does it itself.
    aut::ensure_system(pool).await.unwrap();
}

async fn admin(pool: &PgPool) -> Access {
    let mut conn = pool.acquire().await.unwrap();
    let signed_in = users::find_by_login(&mut conn, "admin")
        .await
        .unwrap()
        .expect("the setup creates the administrator")
        .user;
    access::compile(&mut conn, &signed_in).await.unwrap()
}

async fn project(pool: &PgPool, actor: &Access, key: &str, name: &str) -> ProjectId {
    projects::create(
        pool,
        actor,
        NewProjectInput {
            template: Template::Blank,
            name: name.to_owned(),
            key: Some(key.to_owned()),
            first_number: None,
            description: String::new(),
        },
        Language::En,
    )
    .await
    .unwrap()
    .project
    .id
}

async fn new_issue(pool: &PgPool, actor: &Access, project: ProjectId, summary: &str) -> IssueId {
    issues::create(
        pool,
        actor,
        Origin::Web,
        NewIssue {
            project,
            summary: summary.to_owned(),
            description: "The body".to_owned(),
            publish: true,
            ..NewIssue::default()
        },
    )
    .await
    .unwrap()
    .done
    .0
    .issue
    .id
}

/// Attaches a set with one scheduled rule and answers the rule's module id.
async fn scheduled_set(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    machine_name: &str,
    text: &str,
) -> i64 {
    let set = aut::create(pool, actor.user(), actor, machine_name, "Sweeper")
        .await
        .unwrap();
    aut::put_module(
        pool,
        actor.user(),
        actor,
        set.row.id,
        "sweep",
        ModuleKind::OnSchedule,
        text,
    )
    .await
    .unwrap();
    aut::attach(pool, actor.user(), actor, set.row.id, project)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query_scalar::<_, i64>("select id from rule_modules where rule_set_id = $1")
        .bind(set.row.id)
        .fetch_one(&mut *conn)
        .await
        .unwrap()
}

/// A rule that signs the summary of every issue its query names, once a day at nine.
fn daily(query: &str, extra: &str) -> String {
    format!(
        "import {{ onSchedule }} from 'prostor';
export default onSchedule({{
  title: 'Sweeps',
  schedule: {{ cron: '0 0 9 ? * *' }},
  query: '{query}',{extra}
  run(ctx) {{
    if (!ctx.issue.summary.endsWith(' [swept]')) {{
      ctx.issue.summary = ctx.issue.summary + ' [swept]';
    }}
  }},
}});
"
    )
}

async fn summary(pool: &PgPool, actor: &Access, issue: IssueId) -> String {
    issues::get(pool, actor, issue)
        .await
        .unwrap()
        .0
        .issue
        .summary
}

async fn scheduled(pool: &PgPool, module: i64, project: ProjectId) -> store_aut::ScheduledRun {
    store_aut::scheduled_run(pool, module, project)
        .await
        .unwrap()
        .expect("the scheduler keeps a row for the pair")
}

/// The jobs of the scheduled kind there are.
async fn jobs(pool: &PgPool) -> Vec<prostor_store::jobs::Job> {
    let mut conn = pool.acquire().await.unwrap();
    let ids: Vec<i64> =
        sqlx::query_scalar("select id from jobs where kind = 'automation.schedule' order by id")
            .fetch_all(&mut *conn)
            .await
            .unwrap();
    let mut found = Vec::new();
    for id in ids {
        found.push(prostor_store::jobs::get(pool, id).await.unwrap().unwrap());
    }
    found
}

/// A runner of one worker with the scheduled kind's handler, as the server registers it.
fn runner(pool: &PgPool) -> Runner {
    let own = pool.clone();
    let pool = pool.clone();
    let mut handlers = Handlers::new();
    handlers.add::<aut::ScheduleRun, _, _>(move |context, job| {
        let pool = pool.clone();
        async move { aut::run_scheduled(&pool, &context, job).await }
    });
    let config = RunnerConfig {
        workers: 1,
        poll_interval: Duration::from_millis(50),
        lease: Duration::from_secs(30),
        retry_base: Duration::from_millis(100),
        ..RunnerConfig::default()
    };
    Runner::start(own, handlers, config, None)
}

/// Waits until the pair's run ended, one way or another, and answers its row.
async fn wait_run(pool: &PgPool, module: i64, project: ProjectId) -> store_aut::ScheduledRun {
    for _ in 0..600 {
        let row = scheduled(pool, module, project).await;
        if !matches!(
            row.last_state.as_str(),
            row_state::IDLE | row_state::RUNNING
        ) {
            return row;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the scheduled run did not end");
}

async fn log(pool: &PgPool, actor: &Access, module: i64) -> Vec<(String, String)> {
    let mut conn = pool.acquire().await.unwrap();
    let set: i64 = sqlx::query_scalar("select rule_set_id from rule_modules where id = $1")
        .bind(module)
        .fetch_one(&mut *conn)
        .await
        .unwrap();
    aut::log(pool, actor, set, None, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.level, row.message))
        .collect()
}

async fn pending(pool: &PgPool, issue: IssueId) -> i64 {
    sqlx::query_scalar::<_, i64>("select count(*) from notification_pending where issue_id = $1")
        .bind(issue)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn automation_id(conn: &mut PgConnection) -> i64 {
    users::find_by_login(conn, aut::SYSTEM_LOGIN)
        .await
        .unwrap()
        .expect("the automation account exists")
        .user
        .id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_005_a_scheduled_rule_runs_over_its_query_as_the_system_user() {
    let db = TestDb::new().await;
    let pool = db.pool();
    set_up(pool).await;
    let actor = admin(pool).await;
    let project = project(pool, &actor, "SWEEP", "SWEEP").await;
    let swept = new_issue(pool, &actor, project, "sweep me").await;
    let left = new_issue(pool, &actor, project, "leave me").await;
    let module = scheduled_set(pool, &actor, project, "sweeper", &daily("sweep", "")).await;

    // Attaching starts the schedule at its next time, with no run for the attach itself.
    assert_eq!(aut::tick(pool, T0).await.unwrap(), 0);
    let row = scheduled(pool, module, project).await;
    assert_eq!(row.next_run_at, T0 + DAY);
    assert_eq!(row.last_state, row_state::IDLE);
    assert!(row.last_run_at.is_none());

    // The time comes: one job, queued as the server's own work.
    assert_eq!(aut::tick(pool, T0 + DAY).await.unwrap(), 1);
    let runner = runner(pool);
    let row = wait_run(pool, module, project).await;
    runner.shutdown().await;

    assert_eq!(row.last_state, row_state::OK);
    assert_eq!(
        row.next_run_at,
        T0 + 2 * DAY,
        "the next run counts from the schedule"
    );
    assert!(row.last_run_at.is_some());
    // Only the issues of the attached project the query names got the rule.
    assert_eq!(summary(pool, &actor, swept).await, "sweep me [swept]");
    assert_eq!(summary(pool, &actor, left).await, "leave me");

    // The automation account made the change, as a rule.
    let mut conn = pool.acquire().await.unwrap();
    let automation = automation_id(&mut conn).await;
    let records = issue_history::all_of(&mut *conn, swept).await.unwrap();
    drop(conn);
    let made: Vec<_> = records
        .iter()
        .filter(|record| record.origin == "rule")
        .collect();
    assert_eq!(made.len(), 1, "{records:?}");
    assert_eq!(made[0].author_id, automation);

    // The job tells what it did.
    let jobs = jobs(pool).await;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].state, JobState::Finished);
    assert_eq!(jobs[0].initiator_id, None);
    let key = format!("automation.schedule:{module}:{project}");
    assert_eq!(jobs[0].unique_key.as_deref(), Some(key.as_str()));
    assert_eq!(jobs[0].payload["results"]["total"], 1);
    assert_eq!(jobs[0].payload["results"]["done"], 1);
    assert_eq!(jobs[0].payload["results"]["failed"], 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_005_a_period_missed_while_the_server_was_down_is_one_catch_up_run() {
    let db = TestDb::new().await;
    let pool = db.pool();
    set_up(pool).await;
    let actor = admin(pool).await;
    let project = project(pool, &actor, "DOWN", "DOWN").await;
    let module = scheduled_set(pool, &actor, project, "down", &daily("sweep", "")).await;
    aut::tick(pool, T0).await.unwrap();
    assert_eq!(scheduled(pool, module, project).await.next_run_at, T0 + DAY);

    // Three days of downtime: the runs of the 6th, the 7th and the 8th were missed.
    sqlx::query(
        "update scheduled_runs set next_run_at = next_run_at - interval '3 days' \
         where module_id = $1",
    )
    .bind(module)
    .execute(pool)
    .await
    .unwrap();

    // Back on the 8th: one run catches the whole period up, and the next one is tomorrow's —
    // counted from now, not from the time that was missed.
    let back = T0 + 3 * DAY;
    assert_eq!(aut::tick(pool, back).await.unwrap(), 1);
    let row = scheduled(pool, module, project).await;
    assert_eq!(row.next_run_at, back + DAY);
    assert_eq!(aut::tick(pool, back + MINUTE).await.unwrap(), 0);
    assert_eq!(jobs(pool).await.len(), 1);

    // The runner of the job is free to be slow: the step never queues a second run of a pair
    // whose job still waits.
    assert_eq!(
        aut::tick(pool, back + 2 * DAY).await.unwrap(),
        0,
        "the first job still waits"
    );
    assert_eq!(jobs(pool).await.len(), 1);
    assert_eq!(
        scheduled(pool, module, project).await.next_run_at,
        back + 3 * DAY
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_005_an_invalid_cron_is_reported_in_the_rule_log_once() {
    let db = TestDb::new().await;
    let pool = db.pool();
    set_up(pool).await;
    let actor = admin(pool).await;
    let project = project(pool, &actor, "BROKEN", "BROKEN").await;
    let module = scheduled_set(pool, &actor, project, "broken", &daily("sweep", "")).await;
    aut::tick(pool, T0).await.unwrap();

    // Saving refuses an expression that does not parse (AUT-014); a shipped text or a hand in
    // the database can still put one there.
    sqlx::query(
        "update rule_modules set text = replace(text, '0 0 9 ? * *', 'never ever') where id = $1",
    )
    .bind(module)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("update scheduled_runs set next_run_at = $2 where module_id = $1")
        .bind(module)
        .bind(T0)
        .execute(pool)
        .await
        .unwrap();

    assert_eq!(aut::tick(pool, T0 + MINUTE).await.unwrap(), 0);
    assert_eq!(
        scheduled(pool, module, project).await.last_state,
        row_state::INVALID
    );
    let lines = log(pool, &actor, module).await;
    let said: Vec<&(String, String)> = lines
        .iter()
        .filter(|(level, message)| level == "error" && message.contains("does not parse"))
        .collect();
    assert_eq!(said.len(), 1, "{lines:?}");
    assert!(
        said[0]
            .1
            .starts_with("the scheduled rule broken.sweep does not run:"),
        "{}",
        said[0].1
    );

    // The broken schedule is read again every step, and reported no second time.
    assert_eq!(aut::tick(pool, T0 + 2 * MINUTE).await.unwrap(), 0);
    assert_eq!(
        log(pool, &actor, module)
            .await
            .iter()
            .filter(|(level, _)| level == "error")
            .count(),
        1
    );

    // Fixed: the schedule starts afresh at its next time, with no run for the time it stood
    // broken.
    sqlx::query(
        "update rule_modules set text = replace(text, 'never ever', '0 0 9 ? * *') where id = $1",
    )
    .bind(module)
    .execute(pool)
    .await
    .unwrap();
    let fixed_at = T0 + 3 * MINUTE;
    assert_eq!(aut::tick(pool, fixed_at).await.unwrap(), 0);
    let row = scheduled(pool, module, project).await;
    assert_eq!(row.last_state, row_state::IDLE);
    assert_eq!(row.next_run_at, T0 + DAY);
    assert!(jobs(pool).await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_005_a_cron_that_never_fires_is_reported_too() {
    let db = TestDb::new().await;
    let pool = db.pool();
    set_up(pool).await;
    let actor = admin(pool).await;
    let project = project(pool, &actor, "NEVER", "NEVER").await;
    // The 30th of February parses and never comes.
    let module = scheduled_set(
        pool,
        &actor,
        project,
        "never",
        &daily("sweep", "").replace("0 0 9 ? * *", "0 0 9 30 2 ?"),
    )
    .await;

    assert_eq!(aut::tick(pool, T0).await.unwrap(), 0);
    assert_eq!(
        scheduled(pool, module, project).await.last_state,
        row_state::INVALID
    );
    let lines = log(pool, &actor, module).await;
    assert!(
        lines
            .iter()
            .any(|(level, message)| level == "error" && message.contains("never fires")),
        "{lines:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_005_the_query_is_computed_once_per_run_from_the_project_and_settings() {
    let db = TestDb::new().await;
    let pool = db.pool();
    set_up(pool).await;
    let actor = admin(pool).await;
    let own = project(pool, &actor, "HRB", "harbour").await;
    let other = project(pool, &actor, "OTHER", "OTHER").await;
    let mine = new_issue(pool, &actor, own, "the harbour needs sweeping").await;
    let theirs = new_issue(pool, &actor, other, "the harbour too").await;
    let module = scheduled_set(
        pool,
        &actor,
        own,
        "harbour",
        "import { onSchedule } from 'prostor';
export default onSchedule({
  title: 'Sweeps its own project',
  schedule: { cron: '0 0 9 ? * *' },
  query(ctx) {
    console.log('sweeping ' + ctx.project.key + ' for ' + ctx.user.login);
    return ctx.project.name;
  },
  run(ctx) {
    ctx.issue.summary = ctx.issue.summary + ' [swept]';
  },
});
",
    )
    .await;

    // The first step starts the schedule; the next one finds it due.
    aut::tick(pool, T0).await.unwrap();
    assert_eq!(aut::tick(pool, T0 + DAY).await.unwrap(), 1);
    let runner = runner(pool);
    let row = wait_run(pool, module, own).await;
    runner.shutdown().await;

    assert_eq!(row.last_state, row_state::OK, "a failed run says so");
    assert_eq!(
        summary(pool, &actor, mine).await,
        "the harbour needs sweeping [swept]"
    );
    // The query names issues of the attached project only.
    assert_eq!(summary(pool, &actor, theirs).await, "the harbour too");
    let lines = log(pool, &actor, module).await;
    assert!(
        lines
            .iter()
            .any(|(level, message)| level == "info" && message == "sweeping HRB for automation"),
        "{lines:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_005_one_failing_issue_does_not_stop_the_rest() {
    let db = TestDb::new().await;
    let pool = db.pool();
    set_up(pool).await;
    let actor = admin(pool).await;
    let project = project(pool, &actor, "PART", "PART").await;
    let first = new_issue(pool, &actor, project, "sweep one").await;
    let bomb = new_issue(pool, &actor, project, "sweep the bomb").await;
    let last = new_issue(pool, &actor, project, "sweep two").await;
    let module = scheduled_set(
        pool,
        &actor,
        project,
        "parts",
        "import { onSchedule } from 'prostor';
export default onSchedule({
  title: 'Sweeps',
  schedule: { cron: '0 0 9 ? * *' },
  query: 'sweep',
  run(ctx) {
    if (ctx.issue.summary.includes('bomb')) {
      ctx.issue.summary = 'half done';
      throw new Error('it went off');
    }
    ctx.issue.summary = ctx.issue.summary + ' [swept]';
  },
});
",
    )
    .await;

    // The first step starts the schedule; the next one finds it due.
    aut::tick(pool, T0).await.unwrap();
    assert_eq!(aut::tick(pool, T0 + DAY).await.unwrap(), 1);
    let runner = runner(pool);
    let row = wait_run(pool, module, project).await;
    runner.shutdown().await;

    // The failing issue rolled back on its own; the others stand.
    assert_eq!(summary(pool, &actor, first).await, "sweep one [swept]");
    assert_eq!(summary(pool, &actor, bomb).await, "sweep the bomb");
    assert_eq!(summary(pool, &actor, last).await, "sweep two [swept]");
    assert_eq!(row.last_state, row_state::FAILED);
    let jobs = jobs(pool).await;
    assert_eq!(jobs[0].state, JobState::Finished, "the walk itself ended");
    assert_eq!(jobs[0].payload["results"]["total"], 3);
    assert_eq!(jobs[0].payload["results"]["done"], 3);
    assert_eq!(jobs[0].payload["results"]["failed"], 1);
    assert_eq!(
        jobs[0].payload["results"]["failures"][0]["issue"],
        serde_json::json!(bomb)
    );
    let lines = log(pool, &actor, module).await;
    assert!(
        lines.iter().any(|(level, message)| level == "error"
            && message.starts_with(&format!("issue {bomb}: "))
            && message.contains("it went off")),
        "{lines:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_005_the_cron_fires_in_the_instance_zone() {
    // Nine in the morning in Moscow is six in the morning in UTC.
    let moscow = jiff::tz::TimeZone::get("Europe/Moscow").unwrap();
    // Nine in Moscow is over at T0 (noon there): the next one is tomorrow's.
    assert_eq!(
        aut::next_after("0 0 9 * * *", T0, &moscow).unwrap(),
        Some(datetime!(2026-11-06 06:00 UTC))
    );
    // In New York nine is fourteen.
    let new_york = jiff::tz::TimeZone::get("America/New_York").unwrap();
    assert_eq!(
        aut::next_after("0 0 9 * * *", T0, &new_york).unwrap(),
        Some(datetime!(2026-11-05 14:00 UTC))
    );
    // The clocks spring forward on the 14th of March, 2027: two in the night does not exist,
    // and the run lands just past the gap — three o'clock, 07:00 UTC.
    let before = datetime!(2027-03-14 04:00 UTC);
    assert_eq!(
        aut::next_after("0 0 2 * * *", before, &new_york).unwrap(),
        Some(datetime!(2027-03-14 07:00 UTC)),
        "two o'clock at an hour's gap is three o'clock"
    );
    // They fall back on the 7th of November, 2027: one in the night comes twice, and the run
    // takes the first.
    let before = datetime!(2027-11-07 04:00 UTC);
    assert_eq!(
        aut::next_after("0 0 1 * * *", before, &new_york).unwrap(),
        Some(datetime!(2027-11-07 05:00 UTC))
    );

    // The scheduler places a run with the instance's zone.
    let db = TestDb::new().await;
    let pool = db.pool();
    set_up(pool).await;
    let actor = admin(pool).await;
    sqlx::query(
        "insert into settings (key, value) values ('default_time_zone', '\"Europe/Moscow\"') \
         on conflict (key) do update set value = excluded.value",
    )
    .execute(pool)
    .await
    .unwrap();
    let project = project(pool, &actor, "ZONE", "ZONE").await;
    let module = scheduled_set(pool, &actor, project, "zone", &daily("sweep", "")).await;
    assert_eq!(aut::tick(pool, T0).await.unwrap(), 0);
    assert_eq!(
        scheduled(pool, module, project).await.next_run_at,
        datetime!(2026-11-06 06:00 UTC),
        "nine in Moscow"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_006_a_quiet_run_leaves_no_notifications_and_its_emails_still_go() {
    let db = TestDb::new().await;
    let pool = db.pool();
    set_up(pool).await;
    let actor = admin(pool).await;
    let quiet = project(pool, &actor, "QUIET", "QUIET").await;
    let loud = project(pool, &actor, "LOUD", "LOUD").await;
    let quiet_issue = new_issue(pool, &actor, quiet, "sweep quietly").await;
    let loud_issue = new_issue(pool, &actor, loud, "sweep out loud").await;
    // An on-change rule beside each: the cascade of the scheduled run's changes.
    let marker = "import { onChange } from 'prostor';
export default onChange({
  title: 'Marks',
  run(ctx) {
    if (!ctx.issue.summary.endsWith(' [seen]')) ctx.issue.summary = ctx.issue.summary + ' [seen]';
  },
});
";
    let set = aut::create(pool, actor.user(), &actor, "marker", "Marker")
        .await
        .unwrap();
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        "marks",
        ModuleKind::OnChange,
        marker,
    )
    .await
    .unwrap();
    aut::attach(pool, actor.user(), &actor, set.row.id, quiet)
        .await
        .unwrap();
    aut::attach(pool, actor.user(), &actor, set.row.id, loud)
        .await
        .unwrap();
    let quiet_module = scheduled_set(pool, &actor, quiet, "quiet",
        &daily("sweep", "\n  quiet: true,")
            .replace("run(ctx) {", "run(ctx) {\n    ctx.email({ to: 'lead@example.com', subject: 'Swept', text: 'Done.' });"),
    )
    .await;
    let loud_module = scheduled_set(pool, &actor, loud, "loud", &daily("sweep", "")).await;

    let quiet_before = pending(pool, quiet_issue).await;
    let loud_before = pending(pool, loud_issue).await;
    // The first step starts the schedule; the next one finds it due.
    aut::tick(pool, T0).await.unwrap();
    assert_eq!(aut::tick(pool, T0 + DAY).await.unwrap(), 2);
    let runner = runner(pool);
    wait_run(pool, quiet_module, quiet).await;
    wait_run(pool, loud_module, loud).await;
    runner.shutdown().await;

    // Both runs changed their issue, the cascade included.
    assert_eq!(
        summary(pool, &actor, quiet_issue).await,
        "sweep quietly [swept] [seen]"
    );
    assert_eq!(
        summary(pool, &actor, loud_issue).await,
        "sweep out loud [swept] [seen]"
    );
    // A quiet run leaves no notification events for anything it changed; a loud one does.
    assert_eq!(pending(pool, quiet_issue).await, quiet_before);
    assert!(pending(pool, loud_issue).await > loud_before);
    // The email the rule asked for goes all the same, and only a quiet run sent one.
    let mut conn = pool.acquire().await.unwrap();
    let mailed: i64 = sqlx::query_scalar(
        "select count(*) from jobs where kind = 'mail.send' \
         and payload->>'to' = 'lead@example.com'",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(mailed, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_006_updated_is_stamped_only_when_the_rule_asks() {
    let db = TestDb::new().await;
    let pool = db.pool();
    set_up(pool).await;
    let actor = admin(pool).await;
    let project = project(pool, &actor, "STAMP", "STAMP").await;
    let plain = new_issue(pool, &actor, project, "sweep plain").await;
    let stamped = new_issue(pool, &actor, project, "sweep stamped").await;
    let plain_module =
        scheduled_set(pool, &actor, project, "plain", &daily("sweep plain", "")).await;
    let set = aut::create(pool, actor.user(), &actor, "stamper", "Stamper")
        .await
        .unwrap();
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        "sweep",
        ModuleKind::OnSchedule,
        &daily("sweep stamped", "\n  stampUpdated: true,"),
    )
    .await
    .unwrap();
    aut::attach(pool, actor.user(), &actor, set.row.id, project)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let stamped_module: i64 =
        sqlx::query_scalar("select id from rule_modules where rule_set_id = $1")
            .bind(set.row.id)
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    let automation = automation_id(&mut conn).await;
    drop(conn);
    let plain_before = issues::get(pool, &actor, plain).await.unwrap().0.issue;
    let stamped_before = issues::get(pool, &actor, stamped).await.unwrap().0.issue;

    // The first step starts the schedule; the next one finds it due.
    aut::tick(pool, T0).await.unwrap();
    assert_eq!(aut::tick(pool, T0 + DAY).await.unwrap(), 2);
    let runner = runner(pool);
    wait_run(pool, plain_module, project).await;
    wait_run(pool, stamped_module, project).await;
    runner.shutdown().await;

    // Both changed, and both keep a history record; the stamp is the rule's option.
    let plain_after = issues::get(pool, &actor, plain).await.unwrap().0.issue;
    let stamped_after = issues::get(pool, &actor, stamped).await.unwrap().0.issue;
    assert_eq!(plain_after.summary, "sweep plain [swept]");
    assert_eq!(stamped_after.summary, "sweep stamped [swept]");
    assert_eq!(plain_after.updated_at, plain_before.updated_at);
    assert_eq!(plain_after.updated_by, plain_before.updated_by);
    assert!(
        stamped_after.updated_at > stamped_before.updated_at,
        "before {:?}, after {:?}, by {:?}",
        stamped_before.updated_at,
        stamped_after.updated_at,
        stamped_after.updated_by
    );
    assert_eq!(stamped_after.updated_by, Some(automation));
}

// --- the scheduled built-in sets of batch 2 (2.3e-2) ---

/// Attaches a shipped set and answers the id of one named module of it.
async fn builtin_module_of(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    machine_name: &str,
    module: &str,
) -> i64 {
    aut::ensure_system(pool).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let set = store_aut::by_machine_name(&mut *conn, machine_name)
        .await
        .unwrap()
        .unwrap()
        .id;
    drop(conn);
    aut::attach(pool, actor.user(), actor, set, project)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query_scalar::<_, i64>("select id from rule_modules where rule_set_id = $1 and name = $2")
        .bind(set)
        .bind(module)
        .fetch_one(&mut *conn)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_070_the_overdue_reminder_mails_the_assignee() {
    let db = TestDb::new().await;
    let pool = db.pool();
    set_up(pool).await;
    let actor = admin(pool).await;
    let project = project(pool, &actor, "LATE", "LATE").await;
    let module = builtin_module_of(pool, &actor, project, "due-date-discipline", "remind").await;
    // The reminder wants the due date field; the set's fix attaches it.
    let set = {
        let mut conn = pool.acquire().await.unwrap();
        sqlx::query_scalar::<_, i64>("select rule_set_id from rule_modules where id = $1")
            .bind(module)
            .fetch_one(&mut *conn)
            .await
            .unwrap()
    };
    aut::fix(pool, actor.user(), &actor, set, project, None)
        .await
        .unwrap();

    // The require rule stands on submit: a draft carries the date to publication.
    let draft = issues::create(
        pool,
        &actor,
        prostor_domain::issues::history::Origin::Web,
        issues::NewIssue {
            project,
            summary: "Long overdue".to_owned(),
            description: String::new(),
            publish: false,
            ..issues::NewIssue::default()
        },
    )
    .await
    .unwrap()
    .done
    .0
    .issue;
    let field = {
        let view = issues::get(pool, &actor, draft.id).await.unwrap();
        view.0
            .fields
            .iter()
            .find(|f| f.field.field.builtin.as_deref() == Some("due_date"))
            .unwrap()
            .field
            .id()
    };
    issues::set_field(
        pool,
        &actor,
        prostor_domain::issues::history::Origin::Web,
        draft.id,
        field,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Text(
            "2020-01-01".to_owned(),
        ))),
        false,
    )
    .await
    .unwrap();
    issues::publish(
        pool,
        &actor,
        prostor_domain::issues::history::Origin::Web,
        draft.id,
    )
    .await
    .unwrap();

    // Friday ten o'clock: the assignee — the leader, none other — hears of it.
    assert_eq!(aut::tick(pool, T0).await.unwrap(), 0);
    assert_eq!(
        aut::tick(pool, T0 + DAY + time::Duration::hours(1))
            .await
            .unwrap(),
        1
    );
    let runner = runner(pool);
    let row = wait_run(pool, module, project).await;
    runner.shutdown().await;
    assert_eq!(row.last_state, row_state::OK);
    let letters: Vec<(String, String)> = sqlx::query!(
        r#"select payload->>'to' as to, payload->>'subject' as subject
           from jobs where kind = 'mail.send' order by id"#
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.to.unwrap_or_default(), row.subject.unwrap_or_default()))
    .collect();
    assert_eq!(letters.len(), 1, "{letters:?}");
    assert_eq!(letters[0].0, "anna@example.com");
    assert!(letters[0].1.contains("LATE-1"), "{letters:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_087_an_aged_priority_climbs() {
    let db = TestDb::new().await;
    let pool = db.pool();
    set_up(pool).await;
    let actor = admin(pool).await;
    let project = project(pool, &actor, "OLD", "OLD").await;
    let module = builtin_module_of(
        pool,
        &actor,
        project,
        "priority-escalation",
        "elevate-normal",
    )
    .await;

    let aged = new_issue(pool, &actor, project, "Sat a week").await;
    let fresh = new_issue(pool, &actor, project, "Just arrived").await;
    sqlx::query!(
        "update issues set created_at = now() - interval '8 days' where id = $1",
        aged
    )
    .execute(pool)
    .await
    .unwrap();

    aut::tick(pool, T0).await.unwrap();
    // All three escalation rules fire at midnight together.
    assert_eq!(
        aut::tick(pool, T0 + time::Duration::hours(15))
            .await
            .unwrap(),
        3,
        "midnight comes"
    );
    let runner = runner(pool);
    let row = wait_run(pool, module, project).await;
    runner.shutdown().await;
    assert_eq!(row.last_state, row_state::OK);

    async fn priority_of(pool: &PgPool, actor: &Access, issue: IssueId) -> String {
        let view = issues::get(pool, actor, issue).await.unwrap();
        let value = view
            .0
            .fields
            .iter()
            .find(|f| f.field.field.builtin.as_deref() == Some("priority"))
            .unwrap()
            .value
            .clone()
            .unwrap();
        let id = value.refs()[0];
        let mut conn = pool.acquire().await.unwrap();
        sqlx::query_scalar::<_, String>("select name from field_values where id = $1")
            .bind(id)
            .fetch_one(&mut *conn)
            .await
            .unwrap()
    }
    assert_eq!(priority_of(pool, &actor, aged).await, "Elevated");
    assert_eq!(priority_of(pool, &actor, fresh).await, "Normal");
}

// --- The shipped sets in a project of either language (D-076) ---

/// The instance set up in the given language: its shared sets and its link types speak it, as
/// does every project it creates — `set_up` speaks English.
async fn set_up_in(pool: &PgPool, language: &str) -> prostor_service::auth::SignedIn {
    setup::prepare(pool, Some("TEST-CODE-2345")).await.unwrap();
    setup::run(
        pool,
        &passwords(),
        Setup {
            code: "TEST-CODE-2345".to_owned(),
            username: "admin".to_owned(),
            full_name: "Anna Admin".to_owned(),
            email: "anna@example.com".to_owned(),
            password: "correct horse".to_owned(),
            system_language: language.to_owned(),
            base_url: None,
            time_zone: "UTC".to_owned(),
        },
        T0,
        &SessionOrigin::default(),
    )
    .await
    .unwrap()
}

/// The administrator of an instance set up in the given language.
async fn admin_in(pool: &PgPool, language: &str) -> Access {
    let signed_in = set_up_in(pool, language).await;
    access::load(pool, signed_in.user.id).await.unwrap()
}

/// A project with its fields and values in the given language.
async fn project_in(
    pool: &PgPool,
    actor: &Access,
    key: &str,
    name: &str,
    language: Language,
) -> ProjectId {
    projects::create(
        pool,
        actor,
        NewProjectInput {
            template: Template::Blank,
            name: name.to_owned(),
            key: Some(key.to_owned()),
            first_number: None,
            description: String::new(),
        },
        language,
    )
    .await
    .unwrap()
    .project
    .id
}

/// The id of the set a module belongs to.
async fn set_of_module(pool: &PgPool, module: i64) -> i64 {
    sqlx::query_scalar::<_, i64>("select rule_set_id from rule_modules where id = $1")
        .bind(module)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The name of the value a single-valued field holds, by the field's built-in key.
async fn value_name(pool: &PgPool, actor: &Access, issue: IssueId, key: &str) -> String {
    let view = issues::get(pool, actor, issue).await.unwrap();
    let value = view
        .0
        .fields
        .iter()
        .find(|f| f.field.field.builtin.as_deref() == Some(key))
        .unwrap()
        .value
        .clone()
        .unwrap();
    let id = value.refs()[0];
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query_scalar::<_, String>("select name from field_values where id = $1")
        .bind(id)
        .fetch_one(&mut *conn)
        .await
        .unwrap()
}

/// AUT-087 in a project of the other language: the midnight rules find «Обычный» and raise it
/// to «Повышенный» — the query names the field and the value as the project does (ctx.name).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_087_escalation_reads_the_priority_in_the_project_language() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin_in(pool, "ru").await;
    let project = project_in(pool, &actor, "ROLD", "ROLD", Language::Ru).await;
    let module = builtin_module_of(
        pool,
        &actor,
        project,
        "priority-escalation",
        "elevate-normal",
    )
    .await;
    let aged = new_issue(pool, &actor, project, "Неделя как лежит").await;
    let fresh = new_issue(pool, &actor, project, "Только пришла").await;
    sqlx::query!(
        "update issues set created_at = now() - interval '8 days' where id = $1",
        aged
    )
    .execute(pool)
    .await
    .unwrap();
    aut::tick(pool, T0).await.unwrap();
    assert_eq!(
        aut::tick(pool, T0 + time::Duration::hours(15))
            .await
            .unwrap(),
        3,
        "midnight comes"
    );
    let runner = runner(pool);
    let row = wait_run(pool, module, project).await;
    runner.shutdown().await;
    assert_eq!(
        row.last_state,
        row_state::OK,
        "{:?}",
        log(pool, &actor, module).await
    );
    assert_eq!(
        value_name(pool, &actor, aged, "priority").await,
        "Повышенный"
    );
    assert_eq!(value_name(pool, &actor, fresh, "priority").await, "Обычный");
}

/// AUT-070 in a project of the other language: the reminder's requirement finds «Срок» by the
/// name `Due date` it declares, and its query reads the field.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_070_the_overdue_reminder_finds_the_due_date_in_the_project_language() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin_in(pool, "ru").await;
    let project = project_in(pool, &actor, "RLATE", "RLATE", Language::Ru).await;
    let module = builtin_module_of(pool, &actor, project, "due-date-discipline", "remind").await;
    // The reminder wants the due date field; the set's fix attaches it.
    let set = set_of_module(pool, module).await;
    let remaining = aut::fix(pool, actor.user(), &actor, set, project, None)
        .await
        .unwrap();
    assert!(remaining.is_empty(), "{remaining:?}");
    // A draft carries the date to publication: the require rule stands on submit.
    let draft = issues::create(
        pool,
        &actor,
        prostor_domain::issues::history::Origin::Web,
        issues::NewIssue {
            project,
            summary: "Давно просрочена".to_owned(),
            description: String::new(),
            publish: false,
            ..issues::NewIssue::default()
        },
    )
    .await
    .unwrap()
    .done
    .0
    .issue;
    let field = {
        let view = issues::get(pool, &actor, draft.id).await.unwrap();
        view.0
            .fields
            .iter()
            .find(|f| f.field.field.builtin.as_deref() == Some("due_date"))
            .unwrap()
            .field
            .id()
    };
    issues::set_field(
        pool,
        &actor,
        prostor_domain::issues::history::Origin::Web,
        draft.id,
        field,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Text(
            "2020-01-01".to_owned(),
        ))),
        false,
    )
    .await
    .unwrap();
    issues::publish(
        pool,
        &actor,
        prostor_domain::issues::history::Origin::Web,
        draft.id,
    )
    .await
    .unwrap();
    assert_eq!(aut::tick(pool, T0).await.unwrap(), 0);
    assert_eq!(
        aut::tick(pool, T0 + DAY + time::Duration::hours(1))
            .await
            .unwrap(),
        1
    );
    let runner = runner(pool);
    let row = wait_run(pool, module, project).await;
    runner.shutdown().await;
    assert_eq!(
        row.last_state,
        row_state::OK,
        "{:?}",
        log(pool, &actor, module).await
    );
    let letters: i64 = sqlx::query_scalar("select count(*) from jobs where kind = 'mail.send'")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(letters, 1);
}
