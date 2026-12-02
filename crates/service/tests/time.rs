//! Time tracking on a real database (plan step 2.4 §5–§7): the work schedule is a setting the
//! durations are read with, a change of it rewrites nothing stored, the rights on entries
//! (ACC-040) read as the plan says, the global lists an entry may carry behave as one catalog
//! whose changes and deletions reach every project and every entry, and tracking is a setting of
//! a project — the switch, its fields, its lists and the rights on them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use prostor_domain::Actor;
use prostor_domain::FieldId;
use prostor_domain::RoleId;
use prostor_domain::access::Access;
use prostor_domain::access::role::PredefinedRole;
use prostor_domain::duration::{self, DurationFormat, Schedule};
use prostor_domain::fields::FieldKind;
use prostor_domain::issues::history::Origin;
use prostor_domain::issues::values::Input;
use prostor_domain::projects::Template;
use prostor_domain::settings::{Language, Snapshot, WORK_SCHEDULE};
use prostor_domain::time::attributes::WORK_TYPE_VALUES;
use prostor_domain::time::rights;
use prostor_domain::time::schedule::WorkSchedule;
use prostor_domain::validation::Problem;
use prostor_domain::{IssueId, ProjectId};
use prostor_query::command::CommandCode;
use prostor_service::commands::{self, ApplyInput};
use prostor_service::issues::{self, FieldInput, NewIssue};
use prostor_service::project_fields::{self, AttachInput};
use prostor_service::projects::{self, NewProjectInput};
use prostor_service::roles::{self, NewRole};
use prostor_service::settings::{self, SetError};
use prostor_service::setup::{self, Setup};
use prostor_service::time::attributes::{self, Row, ValueInput, ValuePatch};
use prostor_service::time::jobs::{self, Purge};
use prostor_service::time::project;
use prostor_service::time::schedule as stored_schedule;
use prostor_service::time::tracking::{self, Change, List, View};
use prostor_service::users::{self, NewAccount};
use prostor_service::{Error, Passwords, access};
use prostor_store::PgPool;
use prostor_store::access::Holder;
use prostor_store::fields::Field;
use prostor_store::jobs::{Handlers, Job, JobState, Runner, RunnerConfig};
use prostor_store::sessions::Origin as SessionOrigin;
use prostor_store::time::{Balance, PURGE_BATCH, Tracking, Usage};
use prostor_testkit::TestDb;
use serde_json::{Value, json};
use time::Date;
use time::Month;
use time::{OffsetDateTime, macros::datetime};

const T0: OffsetDateTime = datetime!(2026-10-01 09:00 UTC);
const WEB: Origin = Origin::Web;

fn passwords() -> Passwords {
    Passwords::new(4)
}

async fn admin(pool: &PgPool) -> Access {
    admin_speaking(pool, "en").await
}

/// The administrator of a fresh instance set up in a language.
async fn admin_speaking(pool: &PgPool, language: &str) -> Access {
    setup::prepare(pool, Some("TEST-CODE-2345")).await.unwrap();
    let signed_in = setup::run(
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
    .unwrap();
    access::load(pool, signed_in.user.id).await.unwrap()
}

async fn project(pool: &PgPool, actor: &Access, name: &str, key: &str) -> ProjectId {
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

async fn issue(pool: &PgPool, actor: &Access, project: ProjectId) -> IssueId {
    issues::create(
        pool,
        actor,
        WEB,
        NewIssue {
            project,
            summary: "Timed".to_owned(),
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

/// A person holding one role in the project.
async fn member(
    pool: &PgPool,
    admin: &Access,
    username: &str,
    of: ProjectId,
    role: RoleId,
) -> Access {
    let user = users::create(
        pool,
        &passwords(),
        admin,
        NewAccount {
            username: username.to_owned(),
            full_name: format!("{username} Person"),
            email: format!("{username}@example.com"),
            password: "correct horse".to_owned(),
            must_change_password: false,
        },
    )
    .await
    .unwrap()
    .id;
    roles::assign(pool, admin, role, Holder::User(user), &[Some(of)])
        .await
        .unwrap();
    access::load(pool, user).await.unwrap()
}

async fn builtin_role(pool: &PgPool, role: PredefinedRole) -> RoleId {
    prostor_store::roles::builtin_id(pool, role.key())
        .await
        .unwrap()
        .unwrap()
}

async fn builtin_field(pool: &PgPool, actor: &Access, issue: IssueId, key: &str) -> Option<String> {
    let view = issues::get(pool, actor, issue).await.unwrap();
    view.0
        .fields
        .iter()
        .find(|held| held.field.field.builtin.as_deref() == Some(key))
        .unwrap()
        .value
        .as_ref()
        .map(|value| format!("{value:?}"))
}

/// Runs a command over the issues; its plan must have no problem.
async fn command(pool: &PgPool, actor: &Access, text: &str, issues: &[IssueId]) {
    let answer = commands::apply(
        pool,
        actor,
        WEB,
        &ApplyInput {
            text: text.to_owned(),
            issues: issues.to_vec(),
            ..ApplyInput::default()
        },
    )
    .await
    .unwrap();
    assert!(
        answer.plan.problems.is_empty(),
        "{:?}",
        answer.plan.problems
    );
}

/// What `time::schedule` reads: the stored setting, else the default.
async fn schedule_of(pool: &PgPool) -> Schedule {
    let mut conn = pool.acquire().await.unwrap();
    stored_schedule(&mut conn).await.unwrap()
}

async fn save_schedule(pool: &PgPool, admin: &Access, value: Value) -> bool {
    settings::set(
        pool,
        WORK_SCHEDULE.key,
        Some(&value),
        Actor::User(admin.user()),
        None,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn time_002_the_workday_length_is_a_setting_durations_are_read_with() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let target = issue(pool, &admin, web).await;

    // Nothing stored: the default of 8-hour days and five-day weeks.
    assert_eq!(schedule_of(pool).await, Schedule::default());
    command(pool, &admin, "estimation 2d", &[target]).await;
    let day = Schedule::default().day;
    assert_eq!(
        builtin_field(pool, &admin, target, "estimation").await,
        Some(format!("Duration({})", 2 * day))
    );

    assert!(
        save_schedule(
            pool,
            &admin,
            json!({ "day_minutes": 450, "days": [1, 2, 3, 4], "week_start": 3 })
        )
        .await
    );
    // A week is as long as its working days.
    assert_eq!(
        schedule_of(pool).await,
        Schedule {
            day: 450,
            week_days: 4
        }
    );
    let rows = prostor_store::settings::load(pool).await.unwrap();
    let (snapshot, errors) = Snapshot::from_stored(rows);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(
        snapshot.get(&WORK_SCHEDULE),
        WorkSchedule {
            day_minutes: 450,
            days: vec![1, 2, 3, 4],
            week_start: 3
        }
    );

    // The command reads durations with the stored schedule.
    command(pool, &admin, "estimation 1w", &[target]).await;
    assert_eq!(
        builtin_field(pool, &admin, target, "estimation").await,
        Some(format!("Duration({})", 4 * 450))
    );

    // An invalid schedule is refused and stores nothing.
    let refused = settings::set(
        pool,
        WORK_SCHEDULE.key,
        Some(&json!({ "day_minutes": 480, "days": [], "week_start": 1 })),
        Actor::User(admin.user()),
        None,
    )
    .await;
    assert!(matches!(refused, Err(SetError::Invalid(_))));
    assert_eq!(
        schedule_of(pool).await,
        Schedule {
            day: 450,
            week_days: 4
        }
    );

    // Back to the default: the row goes.
    assert!(
        settings::set(
            pool,
            WORK_SCHEDULE.key,
            Some(&json!({ "day_minutes": 480, "days": [1, 2, 3, 4, 5], "week_start": 1 })),
            Actor::User(admin.user()),
            None,
        )
        .await
        .unwrap()
    );
    let mut conn = pool.acquire().await.unwrap();
    assert!(
        prostor_store::settings::value(&mut conn, WORK_SCHEDULE.key)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn time_004_a_schedule_change_rewrites_no_stored_duration() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let target = issue(pool, &admin, web).await;

    command(pool, &admin, "estimation 2d", &[target]).await;
    let minutes = 2 * Schedule::default().day;
    assert_eq!(
        builtin_field(pool, &admin, target, "estimation").await,
        Some(format!("Duration({minutes})"))
    );
    assert_eq!(
        duration::format(
            minutes,
            Schedule::default(),
            Language::En,
            DurationFormat::Auto
        ),
        "2d"
    );

    save_schedule(
        pool,
        &admin,
        json!({ "day_minutes": 450, "days": [1, 2, 3, 4, 5], "week_start": 1 }),
    )
    .await;

    // The stored minutes stand. What they read as moved, and so did new input.
    assert_eq!(
        builtin_field(pool, &admin, target, "estimation").await,
        Some(format!("Duration({minutes})"))
    );
    assert_eq!(
        duration::format(
            minutes,
            schedule_of(pool).await,
            Language::En,
            DurationFormat::Auto
        ),
        "2d 1h"
    );
    command(pool, &admin, "estimation 1d", &[target]).await;
    assert_eq!(
        builtin_field(pool, &admin, target, "estimation").await,
        Some("Duration(450)".to_owned())
    );
}

#[tokio::test]
async fn acc_040_the_rights_on_time_entries() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let other = project(pool, &admin, "Other", "OTH").await;
    let someone = admin.user();

    // A custom role with `time.create` alone.
    let logger_role = roles::create(
        pool,
        &admin,
        NewRole {
            name: "Logger".to_owned(),
            description: String::new(),
            permissions: vec!["time.create".to_owned()],
        },
    )
    .await
    .unwrap()
    .role
    .id;
    let logger = member(pool, &admin, "logger", web, logger_role).await;
    let teammate = member(
        pool,
        &admin,
        "teammate",
        web,
        builtin_role(pool, PredefinedRole::ProjectMember).await,
    )
    .await;
    let lead = member(
        pool,
        &admin,
        "lead",
        web,
        builtin_role(pool, PredefinedRole::ProjectAdmin).await,
    )
    .await;

    // The logger reads one's own entries, not another person's, and logs for oneself only.
    assert!(rights::may_read(&logger, web, logger.user()));
    assert!(!rights::may_read(&logger, web, someone));
    assert!(rights::may_add(&logger, web, logger.user()));
    assert!(!rights::may_add(&logger, web, someone));
    // Logging one's own time does not let one edit it.
    assert!(!rights::may_change(&logger, web, logger.user()));
    assert!(!rights::may_change(&logger, web, someone));
    // Nothing where the role is not held.
    assert!(!rights::may_add(&logger, other, logger.user()));

    // A project member reads everything and edits one's own.
    assert!(rights::may_read(&teammate, web, someone));
    assert!(rights::may_add(&teammate, web, teammate.user()));
    assert!(rights::may_change(&teammate, web, teammate.user()));
    assert!(!rights::may_change(&teammate, web, someone));
    assert!(!rights::may_add(&teammate, web, someone));

    // The project administrator holds all five.
    assert!(rights::may_read(&lead, web, someone));
    assert!(rights::may_add(&lead, web, someone));
    assert!(rights::may_change(&lead, web, someone));
    assert!(rights::may_change(&lead, web, lead.user()));
}

fn value(name: &str, color: i16) -> ValueInput {
    ValueInput {
        name: name.to_owned(),
        color,
    }
}

async fn names_of(pool: &PgPool, viewer: &Access, id: i64) -> Vec<String> {
    attributes::get(pool, viewer, id)
        .await
        .unwrap()
        .values
        .into_iter()
        .map(|value| value.name)
        .collect()
}

fn version_of(row: &Row) -> i64 {
    i64::from(row.attribute.version)
}

/// (Path, problem) of a refused request.
fn problems_of(error: &Error) -> Vec<(String, Problem)> {
    let Error::Invalid(problems) = error else {
        panic!("not an invalid request: {error:?}")
    };
    problems
        .iter()
        .map(|problem| (problem.path.clone(), problem.problem))
        .collect()
}

/// A logged entry straight in the store: logging arrives with part 2.4a-4.
async fn entry(
    pool: &PgPool,
    project: ProjectId,
    issue: IssueId,
    actor: &Access,
    r#type: Option<i64>,
) -> i64 {
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query_scalar!(
        "insert into time_entries
             (project_id, issue_id, author_id, creator_id, date, minutes, type_id, html,
              render_version, origin)
         values ($1, $2, $3, $3, $4, 30, $5, '', 1, 'web') returning id",
        project,
        issue,
        actor.user(),
        Date::from_calendar_date(2026, Month::November, 3).unwrap(),
        r#type
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap()
}

async fn hold(pool: &PgPool, entry: i64, attribute: i64, value: i64) {
    sqlx::query!(
        "insert into time_entry_values (entry_id, attribute_id, value_id) values ($1, $2, $3)",
        entry,
        attribute,
        value
    )
    .execute(pool)
    .await
    .unwrap();
}

/// The values an entry holds.
async fn held(pool: &PgPool, entry: i64) -> Vec<i64> {
    sqlx::query_scalar!(
        "select value_id from time_entry_values where entry_id = $1 order by value_id",
        entry
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn typed_with(pool: &PgPool, value: i64) -> i64 {
    sqlx::query_scalar!(
        "select count(*) as \"count!\" from time_entries where type_id = $1",
        value
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn type_of(pool: &PgPool, entry: i64) -> Option<i64> {
    sqlx::query_scalar!("select type_id from time_entries where id = $1", entry)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Whether a project is offered a global value.
async fn offers(pool: &PgPool, project: ProjectId, value: i64) -> bool {
    sqlx::query_scalar!(
        "select exists(select 1 from project_time_values
                       where project_id = $1 and value_id = $2) as \"offered!\"",
        project,
        value
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Runs a queued purge on a runner of its own, as a node does, and answers the finished job.
async fn run_queued(pool: &PgPool, id: i64) -> Job {
    let mut handlers = Handlers::new();
    handlers.add::<Purge, _, _>({
        let pool = PgPool::clone(pool);
        move |context, job| {
            let pool = pool.clone();
            async move { jobs::run(&pool, &context, job).await }
        }
    });
    let runner = Runner::start(
        PgPool::clone(pool),
        handlers,
        RunnerConfig {
            workers: 1,
            poll_interval: Duration::from_millis(20),
            ..RunnerConfig::default()
        },
        None,
    );
    let mut done = None;
    for _ in 0..400 {
        if let Some(job) = prostor_store::jobs::get(pool, id).await.unwrap()
            && job.state.is_final()
        {
            done = Some(job);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    runner.shutdown().await;
    let job = done.expect("the purge never finished");
    assert_eq!(job.state, JobState::Finished, "{:?}", job.last_error);
    job
}

/// time_017: the type of work exists from the setup, speaks the language of the instance, starts
/// with its three values, is seeded once, and is never archived or deleted.
#[tokio::test]
async fn time_017_the_work_type_is_built_in() {
    for (language, name, values) in [
        (
            "en",
            "Work type",
            ["Development", "Documentation", "Testing"],
        ),
        (
            "ru",
            "Тип работы",
            ["Разработка", "Документация", "Тестирование"],
        ),
    ] {
        let db = TestDb::new().await;
        let pool = db.pool();
        let language_of = || {
            if language == "ru" {
                Language::Ru
            } else {
                Language::En
            }
        };
        // An instance that is not set up yet gets nothing: the wizard speaks its language.
        assert!(
            !attributes::ensure_system(pool, language_of())
                .await
                .unwrap()
        );

        let admin = admin_speaking(pool, language).await;
        let rows = attributes::list(pool, &admin, None, 10).await.unwrap();
        assert_eq!(rows.len(), 1, "the setup seeds one list");
        let work = &rows[0];
        assert_eq!(work.attribute.name, name);
        assert_eq!(work.attribute.builtin.as_deref(), Some("work_type"));
        assert_eq!((work.values, work.projects), (3, 0));
        assert_eq!(names_of(pool, &admin, work.attribute.id).await, values);
        let row = attributes::get(pool, &admin, work.attribute.id)
            .await
            .unwrap();
        for (value, seed) in row.values.iter().zip(WORK_TYPE_VALUES) {
            assert_eq!((value.color, value.is_archived()), (seed.color, false));
        }
        // Seeded once: a node that starts again creates nothing.
        assert!(
            !attributes::ensure_system(pool, language_of())
                .await
                .unwrap()
        );
        assert_eq!(
            attributes::list(pool, &admin, None, 10)
                .await
                .unwrap()
                .len(),
            1
        );

        // Never archived or deleted; its values may change like those of any list.
        let id = work.attribute.id;
        let refused = attributes::archive(pool, &admin, id, true).await;
        assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
        let refused = attributes::delete(pool, &admin, id).await;
        assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
        let row = attributes::get(pool, &admin, id).await.unwrap();
        assert!(!row.attribute.is_archived());
        let row = attributes::add_value(pool, &admin, id, value("Investigation", 3), None)
            .await
            .unwrap();
        assert_eq!(row.values.len(), 4);

        // Never removed from a project with tracking on; a project may drop it before.
        let web = project(pool, &admin, "Web", "WEB").await;
        project::set_attributes(pool, &admin, web, vec![id], vec![])
            .await
            .unwrap();
        project::set_attributes(pool, &admin, web, vec![], vec![id])
            .await
            .unwrap();
        assert!(settings(pool, &admin, web).await.lists.is_empty());
        let spent = builtin_id(pool, web, "spent_time").await;
        let version = settings(pool, &admin, web).await.version;
        let view = tracking::set(pool, &admin, web, on(None, spent), version)
            .await
            .unwrap();
        assert_eq!(lists_of(&view), [name]);
        let refused = project::set_attributes(pool, &admin, web, vec![], vec![id]).await;
        assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
        let refused = attributes::set_projects(pool, &admin, id, vec![]).await;
        assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
        assert_eq!(lists_of(&settings(pool, &admin, web).await), [name]);
    }
}

/// time_019: an administrator creates a named list with values; names follow their rules, the
/// name is unique in the instance, and only `system.read` and `system.write` reach the lists
/// (TIME-045).
#[tokio::test]
async fn time_019_an_attribute_is_created_with_its_values() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;

    let row = attributes::create(
        pool,
        &admin,
        "  Billable ",
        vec![value("No", 0), value("Yes", 11)],
    )
    .await
    .unwrap();
    assert_eq!(row.attribute.name, "Billable");
    assert!(!row.attribute.is_archived() && !row.attribute.is_builtin());
    let values: Vec<(String, i16)> = row
        .values
        .iter()
        .map(|value| (value.name.clone(), value.color))
        .collect();
    assert_eq!(values, [("No".to_owned(), 0), ("Yes".to_owned(), 11)]);
    assert!(row.projects.is_empty());
    // A list may start without values.
    let empty = attributes::create(pool, &admin, "Overtime", vec![])
        .await
        .unwrap();
    assert!(empty.values.is_empty());

    // The name: 1–100 characters, one line, without `< > / :`.
    let long = "a".repeat(101);
    for (name, problem) in [
        ("   ", Problem::Required),
        (long.as_str(), Problem::TooLong),
        ("R&D/QA", Problem::Invalid),
        ("Cost: extra", Problem::Invalid),
    ] {
        let refused = attributes::create(pool, &admin, name, vec![])
            .await
            .unwrap_err();
        assert_eq!(
            problems_of(&refused),
            [("name".to_owned(), problem)],
            "{name:?}"
        );
    }
    // A value has a name and a color of the palette; the values of one list differ ignoring case.
    let refused = attributes::create(
        pool,
        &admin,
        "Risk",
        vec![value("", 0), value("High", 12), value("Low", 13)],
    )
    .await
    .unwrap_err();
    assert_eq!(
        problems_of(&refused),
        [
            ("values.0.name".to_owned(), Problem::Required),
            ("values.1.color".to_owned(), Problem::OutOfRange),
            ("values.2.color".to_owned(), Problem::OutOfRange),
        ]
    );
    let refused = attributes::create(
        pool,
        &admin,
        "Risk",
        vec![value("High", 0), value(" high", 1)],
    )
    .await
    .unwrap_err();
    assert_eq!(
        problems_of(&refused),
        [("values.1.name".to_owned(), Problem::Taken)]
    );

    // The name is unique in the instance ignoring case.
    let refused = attributes::create(pool, &admin, "OVERTIME", vec![])
        .await
        .unwrap_err();
    assert_eq!(problems_of(&refused), [("name".to_owned(), Problem::Taken)]);
    // Nothing of the refused requests was stored.
    let listed: Vec<String> = attributes::list(pool, &admin, None, 10)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.attribute.name)
        .collect();
    assert_eq!(listed, ["Billable", "Overtime", "Work type"]);

    // The global lists need `system.read` to view and `system.write` to change (TIME-045).
    let web = project(pool, &admin, "Web", "WEB").await;
    let developer = member(
        pool,
        &admin,
        "developer",
        web,
        builtin_role(pool, PredefinedRole::ProjectMember).await,
    )
    .await;
    assert!(matches!(
        attributes::list(pool, &developer, None, 10).await,
        Err(Error::Forbidden(_))
    ));
    assert!(matches!(
        attributes::get(pool, &developer, row.attribute.id).await,
        Err(Error::Forbidden(_))
    ));
    assert!(matches!(
        attributes::impact(pool, &developer, row.attribute.id).await,
        Err(Error::Forbidden(_))
    ));
    assert!(matches!(
        attributes::create(pool, &developer, "Theirs", vec![]).await,
        Err(Error::Forbidden(_))
    ));
    assert!(matches!(
        attributes::delete(pool, &developer, row.attribute.id).await,
        Err(Error::Forbidden(_))
    ));
}

/// time_020: a change of a list — its name, a new value, a value's name or color, the order,
/// the archive — is made once and holds in every project that has the list.
#[tokio::test]
async fn time_020_a_global_change_applies_in_every_project() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let api = project(pool, &admin, "Api", "API").await;

    let row = attributes::create(
        pool,
        &admin,
        "Billable",
        vec![value("No", 0), value("Yes", 1)],
    )
    .await
    .unwrap();
    let id = row.attribute.id;
    let (no, yes) = (row.values[0].id, row.values[1].id);

    // Offered to projects: each is offered every global value at once (TIME-019).
    let row = attributes::set_projects(pool, &admin, id, vec![web, api, web])
        .await
        .unwrap();
    let offered: Vec<ProjectId> = row.projects.iter().map(|project| project.id).collect();
    assert_eq!(offered, [api, web]);
    for project in [web, api] {
        assert!(offers(pool, project, no).await);
        assert!(offers(pool, project, yes).await);
    }
    // A project that is gone is refused, and changes nothing.
    assert!(matches!(
        attributes::set_projects(pool, &admin, id, vec![web, 999_999]).await,
        Err(Error::NotFound(_))
    ));
    let row = attributes::get(pool, &admin, id).await.unwrap();
    assert_eq!(row.projects.len(), 2);

    // A value added later is offered by every project that has the list, in the same
    // transaction; it goes right after the one asked for.
    let row = attributes::add_value(pool, &admin, id, value("Perhaps", 2), Some(no))
        .await
        .unwrap();
    assert_eq!(names_of(pool, &admin, id).await, ["No", "Perhaps", "Yes"]);
    let perhaps = row.values[1].id;
    assert!(offers(pool, web, perhaps).await && offers(pool, api, perhaps).await);
    // After a value of another list: refused, and nothing is stored.
    let work = attributes::list(pool, &admin, None, 10)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.attribute.is_builtin())
        .unwrap()
        .attribute
        .id;
    let foreign = attributes::get(pool, &admin, work).await.unwrap().values[0].id;
    assert!(matches!(
        attributes::add_value(pool, &admin, id, value("Later", 3), Some(foreign)).await,
        Err(Error::NotFound(_))
    ));
    assert_eq!(names_of(pool, &admin, id).await, ["No", "Perhaps", "Yes"]);

    // A project that stops offering the list loses its offers; the values stay global.
    let row = attributes::set_projects(pool, &admin, id, vec![web])
        .await
        .unwrap();
    assert_eq!(row.projects.len(), 1);
    assert!(!offers(pool, api, no).await);

    // The new name is stored once, so every project shows it. A stale version conflicts.
    let row = attributes::rename(pool, &admin, id, "Invoiced", version_of(&row))
        .await
        .unwrap();
    assert_eq!(row.attribute.name, "Invoiced");
    assert!(matches!(
        attributes::rename(pool, &admin, id, "Again", version_of(&row) - 1).await,
        Err(Error::Conflict(_))
    ));
    // The name it had is free again, and another list's name is taken.
    attributes::create(pool, &admin, "Billable", vec![])
        .await
        .unwrap();
    let refused = attributes::rename(pool, &admin, id, "billable", version_of(&row))
        .await
        .unwrap_err();
    assert_eq!(problems_of(&refused), [("name".to_owned(), Problem::Taken)]);

    // A value's name and color are global; an entry holds the value, not its name.
    let target = issue(pool, &admin, web).await;
    let logged = entry(pool, web, target, &admin, None).await;
    hold(pool, logged, id, yes).await;
    let row = attributes::update_value(
        pool,
        &admin,
        id,
        yes,
        ValuePatch {
            name: Some("Sure".to_owned()),
            color: Some(5),
        },
        version_of(&row),
    )
    .await
    .unwrap();
    let sure = &row.values[2];
    assert_eq!((sure.name.as_str(), sure.color), ("Sure", 5));
    assert_eq!(held(pool, logged).await, [yes]);
    // The version moved with the change; a value cannot take the name of another of its list.
    assert!(matches!(
        attributes::update_value(
            pool,
            &admin,
            id,
            yes,
            ValuePatch::default(),
            version_of(&row) - 1
        )
        .await,
        Err(Error::Conflict(_))
    ));
    let refused = attributes::update_value(
        pool,
        &admin,
        id,
        yes,
        ValuePatch {
            name: Some("perhaps".to_owned()),
            color: None,
        },
        version_of(&row),
    )
    .await
    .unwrap_err();
    assert_eq!(problems_of(&refused), [("name".to_owned(), Problem::Taken)]);

    // The order is global: first, or right after another value; not after itself.
    attributes::move_value(pool, &admin, id, yes, None)
        .await
        .unwrap();
    assert_eq!(names_of(pool, &admin, id).await, ["Sure", "No", "Perhaps"]);
    attributes::move_value(pool, &admin, id, no, Some(perhaps))
        .await
        .unwrap();
    assert_eq!(names_of(pool, &admin, id).await, ["Sure", "Perhaps", "No"]);
    assert!(matches!(
        attributes::move_value(pool, &admin, id, no, Some(no)).await,
        Err(Error::Invalid(_))
    ));

    // The archive hides a value and leaves it on the entries; the same state again changes
    // nothing; the restore brings it back.
    let row = attributes::archive_value(pool, &admin, id, yes, true)
        .await
        .unwrap();
    assert!(row.values[0].is_archived());
    assert_eq!(held(pool, logged).await, [yes]);
    let again = attributes::archive_value(pool, &admin, id, yes, true)
        .await
        .unwrap();
    assert_eq!(version_of(&again), version_of(&row));
    let row = attributes::archive_value(pool, &admin, id, yes, false)
        .await
        .unwrap();
    assert!(!row.values[0].is_archived());

    // A list goes into the archive and comes back; the projects keep it.
    let row = attributes::archive(pool, &admin, id, true).await.unwrap();
    assert!(row.attribute.is_archived());
    assert_eq!(row.projects.len(), 1);
    let again = attributes::archive(pool, &admin, id, true).await.unwrap();
    assert_eq!(version_of(&again), version_of(&row));
    let row = attributes::archive(pool, &admin, id, false).await.unwrap();
    assert!(!row.attribute.is_archived());
}

/// time_021: deleting a list takes its values off every entry in every project, more than one
/// batch included, then removes the list; a list made again does not bring the data back.
#[tokio::test(flavor = "multi_thread")]
async fn time_021_deleting_an_attribute_takes_it_off_every_entry() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let api = project(pool, &admin, "Api", "API").await;

    let row = attributes::create(
        pool,
        &admin,
        "Billable",
        vec![value("No", 0), value("Yes", 1)],
    )
    .await
    .unwrap();
    let id = row.attribute.id;
    let (no, yes) = (row.values[0].id, row.values[1].id);
    attributes::set_projects(pool, &admin, id, vec![web, api])
        .await
        .unwrap();

    let in_web = issue(pool, &admin, web).await;
    let in_api = issue(pool, &admin, api).await;
    let first = entry(pool, web, in_web, &admin, None).await;
    hold(pool, first, id, no).await;
    let second = entry(pool, web, in_web, &admin, None).await;
    hold(pool, second, id, yes).await;
    let third = entry(pool, api, in_api, &admin, None).await;
    hold(pool, third, id, no).await;
    // More than two batches hold the same value in one project.
    let many = 2 * PURGE_BATCH + 1;
    sqlx::query!(
        "insert into time_entries
             (project_id, issue_id, author_id, creator_id, date, minutes, html, render_version,
              origin)
         select $1, $2, $3, $3, $4, 30, '', 1, 'web' from generate_series(1::bigint, $5)",
        api,
        in_api,
        admin.user(),
        Date::from_calendar_date(2026, Month::November, 3).unwrap(),
        many
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query!(
        "insert into time_entry_values (entry_id, attribute_id, value_id)
         select e.id, $1, $2 from time_entries e
         where e.project_id = $3
           and not exists (select 1 from time_entry_values v where v.entry_id = e.id)",
        id,
        no,
        api
    )
    .execute(pool)
    .await
    .unwrap();

    // The impact tells what goes: the entries and the projects they are in.
    let usage = attributes::impact(pool, &admin, id).await.unwrap();
    assert_eq!((usage.entries, usage.projects), (3 + many, 2));

    // Deleting queues the purge; asking again while it runs starts nothing new.
    let job = attributes::delete(pool, &admin, id).await.unwrap();
    assert!(job.created);
    assert!(!attributes::delete(pool, &admin, id).await.unwrap().created);

    let job = run_queued(pool, job.id).await;
    assert_eq!(
        (job.progress_done, job.progress_total),
        (3 + many, Some(3 + many))
    );

    // Off every entry: they keep nothing of this list.
    for logged in [first, second, third] {
        assert!(held(pool, logged).await.is_empty());
    }
    assert_eq!(
        prostor_store::time::attribute_remaining(pool, id)
            .await
            .unwrap(),
        0
    );
    // The project rows, the values and the list are gone.
    assert!(matches!(
        attributes::get(pool, &admin, id).await,
        Err(Error::NotFound(_))
    ));
    let offers_left = sqlx::query_scalar!(
        "select count(*) as \"left!\" from project_time_values where value_id = any($1)",
        &[no, yes]
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(offers_left, 0);

    // A list made again does not bring the data back (TIME-021).
    let again = attributes::create(pool, &admin, "Billable", vec![value("No", 0)])
        .await
        .unwrap();
    assert_ne!(again.attribute.id, id);
    assert!(again.projects.is_empty());
    assert!(held(pool, first).await.is_empty());
}

/// time_025: deleting a value takes it off the entries everywhere — and off the type of the
/// entries typed with it — while the other values stay; a value added again restores nothing.
#[tokio::test(flavor = "multi_thread")]
async fn time_025_deleting_a_value_takes_it_off_the_entries() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;

    let work = attributes::list(pool, &admin, None, 10)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.attribute.is_builtin())
        .unwrap()
        .attribute
        .id;
    let row = attributes::get(pool, &admin, work).await.unwrap();
    let (development, documentation) = (row.values[0].id, row.values[1].id);
    let row = attributes::create(
        pool,
        &admin,
        "Billable",
        vec![value("No", 0), value("Yes", 1)],
    )
    .await
    .unwrap();
    let (billable, no, yes) = (row.attribute.id, row.values[0].id, row.values[1].id);
    attributes::set_projects(pool, &admin, billable, vec![web])
        .await
        .unwrap();
    // The type of work is offered to the project too; it is attached with the tracking
    // switch in part 2.4a-3, so the test attaches it by hand.
    attributes::set_projects(pool, &admin, work, vec![web])
        .await
        .unwrap();
    assert!(offers(pool, web, development).await);

    let target = issue(pool, &admin, web).await;
    let first = entry(pool, web, target, &admin, Some(development)).await;
    hold(pool, first, billable, no).await;
    let second = entry(pool, web, target, &admin, Some(documentation)).await;
    hold(pool, second, billable, yes).await;
    let third = entry(pool, web, target, &admin, Some(documentation)).await;
    // An entry carries one value of a list: a second entry holds `no` too.
    let fourth = entry(pool, web, target, &admin, None).await;
    hold(pool, fourth, billable, no).await;

    // The impact counts the entries that hold the value and those typed with it.
    let usage = attributes::value_impact(pool, &admin, work, development)
        .await
        .unwrap();
    assert_eq!((usage.entries, usage.projects), (1, 1));
    let usage = attributes::value_impact(pool, &admin, billable, no)
        .await
        .unwrap();
    assert_eq!((usage.entries, usage.projects), (2, 1));
    // A value of another list is not found under this one.
    assert!(matches!(
        attributes::value_impact(pool, &admin, work, no).await,
        Err(Error::NotFound(_))
    ));

    // Deleting queues the purge; asking again while it runs starts nothing new.
    let job = attributes::delete_value(pool, &admin, work, development)
        .await
        .unwrap();
    assert!(job.created);
    assert!(
        !attributes::delete_value(pool, &admin, work, development)
            .await
            .unwrap()
            .created
    );

    // An entry typed with a value of the type of work loses its type and nothing else.
    let job = run_queued(pool, job.id).await;
    assert_eq!((job.progress_done, job.progress_total), (1, Some(1)));
    assert_eq!(typed_with(pool, development).await, 0);
    assert_eq!(typed_with(pool, documentation).await, 2);
    assert_eq!(type_of(pool, first).await, None);
    assert_eq!(type_of(pool, third).await, Some(documentation));
    assert_eq!(held(pool, first).await, [no]);
    // The value is gone from the list and from what the projects are offered.
    assert_eq!(
        names_of(pool, &admin, work).await,
        ["Documentation", "Testing"]
    );
    assert!(!offers(pool, web, development).await);
    assert!(offers(pool, web, documentation).await);

    // A value of another list: the entries lose it and keep the rest.
    let job = attributes::delete_value(pool, &admin, billable, no)
        .await
        .unwrap();
    run_queued(pool, job.id).await;
    assert!(held(pool, first).await.is_empty());
    assert_eq!(held(pool, second).await, [yes]);
    assert!(held(pool, fourth).await.is_empty());
    assert_eq!(type_of(pool, second).await, Some(documentation));
    assert_eq!(names_of(pool, &admin, billable).await, ["Yes"]);

    // A value added again restores nothing on the entries.
    let row = attributes::add_value(pool, &admin, billable, value("No", 0), None)
        .await
        .unwrap();
    assert_eq!(row.values.len(), 2);
    assert!(held(pool, first).await.is_empty());
    assert!(held(pool, fourth).await.is_empty());
    assert!(offers(pool, web, row.values[1].id).await);
}

// --- Tracking as a setting of a project (part 2.4a-3, plan §7.3).

/// The project's field a predicate picks.
async fn field_of(pool: &PgPool, project: ProjectId, pick: impl Fn(&Field) -> bool) -> FieldId {
    let mut conn = pool.acquire().await.unwrap();
    let ids: Vec<FieldId> = prostor_store::fields::of_project(&mut *conn, project)
        .await
        .unwrap()
        .into_iter()
        .map(|attached| attached.field_id)
        .collect();
    prostor_store::fields::get_many(&mut *conn, &ids)
        .await
        .unwrap()
        .into_iter()
        .find(pick)
        .unwrap()
        .id
}

/// The project's field with a built-in key.
async fn builtin_id(pool: &PgPool, project: ProjectId, key: &str) -> FieldId {
    field_of(pool, project, |field| field.builtin.as_deref() == Some(key)).await
}

/// A field created for the project.
async fn new_field(
    pool: &PgPool,
    admin: &Access,
    project: ProjectId,
    name: &str,
    kind: FieldKind,
) -> FieldId {
    project_fields::attach(
        pool,
        admin,
        project,
        AttachInput::New {
            name: name.to_owned(),
            kind,
            multi: false,
            aliases: vec![],
        },
    )
    .await
    .unwrap()
    .field
    .id
}

/// The settings as the project tab reads them.
async fn settings(pool: &PgPool, viewer: &Access, project: ProjectId) -> View {
    tracking::get(pool, viewer, project).await.unwrap()
}

/// The project's version, as the next change must send it.
async fn version(pool: &PgPool, viewer: &Access, project: ProjectId) -> i64 {
    settings(pool, viewer, project).await.version
}

/// The change that switches tracking on with these slots.
fn on(estimation: Option<FieldId>, spent: FieldId) -> Change {
    Change {
        enabled: Some(true),
        estimation_field_id: Some(estimation),
        spent_field_id: Some(Some(spent)),
    }
}

/// The project's list with this id.
fn offered(view: &View, attribute: i64) -> &List {
    view.lists
        .iter()
        .find(|list| list.attribute.id == attribute)
        .unwrap()
}

fn value_names(list: &List) -> Vec<&str> {
    list.values
        .iter()
        .map(|value| value.name.as_str())
        .collect()
}

fn lists_of(view: &View) -> Vec<&str> {
    view.lists
        .iter()
        .map(|list| list.attribute.name.as_str())
        .collect()
}

/// Whether the viewer may change the field by hand on the issue, and what the issue holds.
async fn held_as(
    pool: &PgPool,
    viewer: &Access,
    issue: IssueId,
    field: FieldId,
) -> (bool, Option<String>) {
    let view = issues::get(pool, viewer, issue).await.unwrap();
    let held = view
        .0
        .fields
        .iter()
        .find(|held| held.field.field.id == field)
        .unwrap();
    (
        held.editable,
        held.value.as_ref().map(|value| format!("{value:?}")),
    )
}

/// The problems of a refused change of the settings or the lists.
fn problems_of_view(result: Result<View, Error>) -> Vec<(String, Problem)> {
    problems_of(&result.unwrap_err())
}

/// time_009: the switch is a setting of one project. It needs `project.update`, an active
/// project and the project's version; turning it on brings the built-in work type with every
/// global value and queues the conversion; a request that changes nothing moves nothing.
#[tokio::test]
async fn time_009_tracking_is_switched_on_per_project() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let other = project(pool, &admin, "Other", "OTH").await;
    let spent = builtin_id(pool, web, "spent_time").await;
    let estimation = builtin_id(pool, web, "estimation").await;

    // Nothing set: off, both slots empty, no list offered, and the project's version.
    let view = settings(pool, &admin, web).await;
    assert_eq!(view.tracking, Tracking::OFF);
    assert!(view.lists.is_empty());
    assert!(view.setup_job.is_none());
    assert_eq!(view.version, 1);
    assert_eq!(
        view.available
            .iter()
            .map(|attribute| attribute.name.as_str())
            .collect::<Vec<_>>(),
        ["Work type"]
    );

    // The switch waits for a spent field.
    let refused = tracking::set(
        pool,
        &admin,
        web,
        Change {
            enabled: Some(true),
            ..Change::default()
        },
        view.version,
    )
    .await;
    assert_eq!(
        problems_of_view(refused),
        [("spent_field_id".to_owned(), Problem::Required)]
    );

    // On with the built-in fields: the work type comes with every global value, the version
    // moves, and a conversion without a balance is queued (TIME-011).
    let view = tracking::set(pool, &admin, web, on(Some(estimation), spent), 1)
        .await
        .unwrap();
    assert!(view.tracking.enabled);
    assert_eq!(
        (
            view.tracking.estimation_field_id,
            view.tracking.spent_field_id
        ),
        (Some(estimation), Some(spent))
    );
    assert_eq!(view.version, 2);
    assert_eq!(lists_of(&view), ["Work type"]);
    assert_eq!(
        value_names(&view.lists[0]),
        ["Development", "Documentation", "Testing"]
    );
    let job = view.setup_job.clone().unwrap();
    assert_eq!(
        (
            job.kind.as_str(),
            job.payload["project"].clone(),
            job.payload["balance"].clone(),
            job.state,
            job.cancellable
        ),
        (
            "time.setup",
            json!(web),
            json!(false),
            JobState::Queued,
            true
        )
    );
    // Another project is untouched.
    assert_eq!(settings(pool, &admin, other).await.tracking, Tracking::OFF);

    // A stale version is refused and changes nothing.
    let refused = tracking::set(
        pool,
        &admin,
        web,
        Change {
            enabled: Some(false),
            ..Change::default()
        },
        1,
    )
    .await;
    assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
    assert!(settings(pool, &admin, web).await.tracking.enabled);

    // A request that changes nothing moves neither the version nor the job.
    let same = tracking::set(pool, &admin, web, on(Some(estimation), spent), 2)
        .await
        .unwrap();
    assert_eq!(
        (same.version, same.setup_job.map(|job| job.id)),
        (2, Some(job.id))
    );

    // Off: the fields and the lists stay, and the builtin spent time stays read-only by its
    // own rule.
    let view = tracking::set(
        pool,
        &admin,
        web,
        Change {
            enabled: Some(false),
            ..Change::default()
        },
        2,
    )
    .await
    .unwrap();
    assert!(!view.tracking.enabled);
    assert_eq!(view.tracking.spent_field_id, Some(spent));
    assert_eq!(lists_of(&view), ["Work type"]);
    assert!(
        !held_as(pool, &admin, issue(pool, &admin, web).await, spent)
            .await
            .0
    )
}

/// time_010: the estimation slot takes a duration field of the project — one the project has,
/// one it attaches, or one created for it. The step is optional: an absent field stays while
/// `None` clears.
#[tokio::test]
async fn time_010_estimation_field_is_attached_or_created() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let ops = project(pool, &admin, "Ops", "OPS").await;
    let spent = builtin_id(pool, web, "spent_time").await;

    // A duration field of the instance that the project does not have is refused until the
    // project attaches it.
    let effort = new_field(pool, &admin, ops, "Effort", FieldKind::Duration).await;
    let refused = tracking::set(
        pool,
        &admin,
        web,
        Change {
            estimation_field_id: Some(Some(effort)),
            ..Change::default()
        },
        version(pool, &admin, web).await,
    )
    .await;
    assert_eq!(
        problems_of_view(refused),
        [("estimation_field_id".to_owned(), Problem::Invalid)]
    );
    project_fields::attach(
        pool,
        &admin,
        web,
        AttachInput::Existing {
            field: effort,
            set: project_fields::SetUse::Shared,
        },
    )
    .await
    .unwrap();

    // Created for the project; choosing fields while off queues nothing.
    let budget = new_field(pool, &admin, web, "Budget", FieldKind::Duration).await;
    let view = tracking::set(
        pool,
        &admin,
        web,
        Change {
            estimation_field_id: Some(Some(budget)),
            spent_field_id: Some(Some(spent)),
            ..Change::default()
        },
        version(pool, &admin, web).await,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            view.tracking.enabled,
            view.tracking.estimation_field_id,
            view.tracking.spent_field_id
        ),
        (false, Some(budget), Some(spent))
    );
    assert!(view.setup_job.is_none());

    // An absent field stays; `None` clears.
    let view = tracking::set(
        pool,
        &admin,
        web,
        Change {
            estimation_field_id: Some(Some(effort)),
            ..Change::default()
        },
        view.version,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            view.tracking.estimation_field_id,
            view.tracking.spent_field_id
        ),
        (Some(effort), Some(spent))
    );
    let view = tracking::set(
        pool,
        &admin,
        web,
        Change {
            estimation_field_id: Some(None),
            ..Change::default()
        },
        view.version,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            view.tracking.estimation_field_id,
            view.tracking.spent_field_id
        ),
        (None, Some(spent))
    );
}

/// time_011: a spent field that already holds values keeps them. The tab asks `impact` first,
/// and turning the switch on queues the conversion that makes each value an opening-balance
/// entry (its run is part 2.4a-4); the chosen field is computed and read-only while the switch
/// is on, and a field that goes leaves an empty slot.
#[tokio::test]
async fn time_011_existing_values_become_the_opening_balance() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let effort = new_field(pool, &admin, web, "Effort", FieldKind::Duration).await;
    let a = issue(pool, &admin, web).await;
    let b = issue(pool, &admin, web).await;
    let c = issue(pool, &admin, web).await;
    let day = Schedule::default().day;
    command(pool, &admin, "effort 1d", &[a]).await;
    command(pool, &admin, "effort 2d", &[b]).await;

    // What the field holds: the issues with a value and their minutes; an empty field holds
    // nothing.
    assert_eq!(
        tracking::impact(pool, &admin, web, effort).await.unwrap(),
        Balance {
            issues: 2,
            minutes: 3 * day
        }
    );
    let empty = builtin_id(pool, web, "spent_time").await;
    assert_eq!(
        tracking::impact(pool, &admin, web, empty).await.unwrap(),
        Balance::default()
    );

    // The project's to write while tracking is off.
    assert_eq!(
        held_as(pool, &admin, a, effort).await,
        (true, Some(format!("Duration({day})")))
    );

    // On: the conversion is queued with the balance, and it is the view's while it waits.
    let view = tracking::set(
        pool,
        &admin,
        web,
        on(None, effort),
        version(pool, &admin, web).await,
    )
    .await
    .unwrap();
    let job = view.setup_job.clone().unwrap();
    assert_eq!(
        (
            job.kind.as_str(),
            job.payload["project"].clone(),
            job.payload["balance"].clone(),
            job.unique_key.clone()
        ),
        (
            "time.setup",
            json!(web),
            json!(true),
            Some(format!("time.setup:{web}"))
        )
    );
    assert_eq!(view.tracking.setup_job_id, Some(job.id));

    // Computed and read-only: no command writes it — it says so, naming the field — no new
    // issue brings a value, and the view says so.
    let refused = commands::apply(
        pool,
        &admin,
        WEB,
        &ApplyInput {
            text: "effort 3d".to_owned(),
            issues: vec![c],
            ..ApplyInput::default()
        },
    )
    .await
    .unwrap();
    let problem = refused
        .plan
        .problems
        .first()
        .expect("the spent field is computed: the command refuses it, naming the field");
    assert_eq!(problem.code, CommandCode::CmdComputedField);
    assert_eq!(
        problem.params.get("field").map(String::as_str),
        Some("Effort")
    );
    assert_eq!(refused.plan.problems.len(), 1);
    assert!(!held_as(pool, &admin, a, effort).await.0);
    let created = issues::create(
        pool,
        &admin,
        WEB,
        NewIssue {
            project: web,
            summary: "Timed".to_owned(),
            publish: true,
            fields: vec![FieldInput {
                field: effort,
                value: Some(Input::Integer(day)),
            }],
            ..NewIssue::default()
        },
    )
    .await;
    assert!(matches!(created, Err(Error::Invalid(_))), "{created:?}");

    // Another spent field while on queues the conversion again: the job still waiting is kept.
    let budget = new_field(pool, &admin, web, "Budget", FieldKind::Duration).await;
    command(pool, &admin, "budget 4d", &[c]).await;
    assert_eq!(
        tracking::impact(pool, &admin, web, budget).await.unwrap(),
        Balance {
            issues: 1,
            minutes: 4 * day
        }
    );
    let view = tracking::set(
        pool,
        &admin,
        web,
        Change {
            spent_field_id: Some(Some(budget)),
            ..Change::default()
        },
        version(pool, &admin, web).await,
    )
    .await
    .unwrap();
    assert_eq!(view.tracking.spent_field_id, Some(budget));
    assert_eq!(view.setup_job.map(|kept| kept.id), Some(job.id));
    // The field that stopped being the spent one is the project's to write again.
    assert!(held_as(pool, &admin, a, effort).await.0);

    // A field that goes leaves an empty slot: the estimation — tracking goes on; the spent
    // field — logging pauses until another is chosen.
    let estimation = builtin_id(pool, web, "estimation").await;
    tracking::set(
        pool,
        &admin,
        web,
        Change {
            estimation_field_id: Some(Some(estimation)),
            ..Change::default()
        },
        view.version,
    )
    .await
    .unwrap();
    project_fields::detach(pool, &admin, web, estimation)
        .await
        .unwrap();
    let view = settings(pool, &admin, web).await;
    assert_eq!(
        (view.tracking.enabled, view.tracking.estimation_field_id),
        (true, None)
    );
    prostor_service::fields::delete(pool, &admin, budget)
        .await
        .unwrap();
    let view = settings(pool, &admin, web).await;
    assert_eq!(
        (view.tracking.enabled, view.tracking.spent_field_id),
        (true, None)
    );
    // Asking for the switch as it is changes nothing; the tab names the empty slot.
    let same = tracking::set(
        pool,
        &admin,
        web,
        Change {
            enabled: Some(true),
            ..Change::default()
        },
        view.version,
    )
    .await
    .unwrap();
    assert_eq!(
        (same.tracking.enabled, same.tracking.spent_field_id),
        (true, None)
    );
    // Choosing again brings logging back.
    let view = tracking::set(
        pool,
        &admin,
        web,
        Change {
            spent_field_id: Some(Some(effort)),
            ..Change::default()
        },
        view.version,
    )
    .await
    .unwrap();
    assert_eq!(view.tracking.spent_field_id, Some(effort));
}

/// time_012: both fields are duration fields of the project, and never the same one.
#[tokio::test]
async fn time_012_both_fields_must_be_durations() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let other = project(pool, &admin, "Other", "OTH").await;
    let count = new_field(pool, &admin, web, "Count", FieldKind::Integer).await;
    let effort = new_field(pool, &admin, web, "Effort", FieldKind::Duration).await;
    let abroad = new_field(pool, &admin, other, "Abroad", FieldKind::Duration).await;

    for (change, path) in [
        (
            Change {
                spent_field_id: Some(Some(count)),
                ..Change::default()
            },
            "spent_field_id",
        ),
        (
            Change {
                estimation_field_id: Some(Some(count)),
                ..Change::default()
            },
            "estimation_field_id",
        ),
        (
            Change {
                spent_field_id: Some(Some(abroad)),
                ..Change::default()
            },
            "spent_field_id",
        ),
    ] {
        let refused =
            tracking::set(pool, &admin, web, change, version(pool, &admin, web).await).await;
        assert_eq!(
            problems_of_view(refused),
            [(path.to_owned(), Problem::Invalid)]
        );
    }
    let refused = tracking::impact(pool, &admin, web, count).await;
    assert!(matches!(refused, Err(Error::Invalid(_))), "{refused:?}");
    assert_eq!(settings(pool, &admin, web).await.tracking, Tracking::OFF);

    // The same field in both slots.
    tracking::set(
        pool,
        &admin,
        web,
        Change {
            spent_field_id: Some(Some(effort)),
            ..Change::default()
        },
        version(pool, &admin, web).await,
    )
    .await
    .unwrap();
    let refused = tracking::set(
        pool,
        &admin,
        web,
        Change {
            estimation_field_id: Some(Some(effort)),
            ..Change::default()
        },
        version(pool, &admin, web).await,
    )
    .await;
    assert_eq!(
        problems_of_view(refused),
        [("estimation_field_id".to_owned(), Problem::Invalid)]
    );
    let view = settings(pool, &admin, web).await;
    assert_eq!(
        (
            view.tracking.estimation_field_id,
            view.tracking.spent_field_id
        ),
        (None, Some(effort))
    );
}

/// time_013: tracking works without estimates. The estimation slot may stay empty and be
/// cleared while on; no setting makes an estimation or a work type mandatory. The spent field
/// is the one logging cannot do without.
#[tokio::test]
async fn time_013_tracking_without_estimates() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let effort = new_field(pool, &admin, web, "Effort", FieldKind::Duration).await;
    let estimation = builtin_id(pool, web, "estimation").await;

    let view = tracking::set(
        pool,
        &admin,
        web,
        on(None, effort),
        version(pool, &admin, web).await,
    )
    .await
    .unwrap();
    assert!(view.tracking.enabled);
    assert_eq!(view.tracking.estimation_field_id, None);
    assert_eq!(
        view.setup_job
            .as_ref()
            .map(|job| job.payload["balance"].clone()),
        Some(json!(false))
    );
    // An issue needs neither an estimation nor a work type.
    let bare = issue(pool, &admin, web).await;
    assert_eq!(held_as(pool, &admin, bare, estimation).await.1, None);

    // Clearing the estimation while on is fine; clearing the spent field is not.
    tracking::set(
        pool,
        &admin,
        web,
        Change {
            estimation_field_id: Some(Some(estimation)),
            ..Change::default()
        },
        view.version,
    )
    .await
    .unwrap();
    let view = tracking::set(
        pool,
        &admin,
        web,
        Change {
            estimation_field_id: Some(None),
            ..Change::default()
        },
        version(pool, &admin, web).await,
    )
    .await
    .unwrap();
    assert_eq!(view.tracking.estimation_field_id, None);
    assert!(view.tracking.enabled);
    let refused = tracking::set(
        pool,
        &admin,
        web,
        Change {
            spent_field_id: Some(None),
            ..Change::default()
        },
        view.version,
    )
    .await;
    assert_eq!(
        problems_of_view(refused),
        [("spent_field_id".to_owned(), Problem::Required)]
    );
    assert_eq!(
        settings(pool, &admin, web).await.tracking.spent_field_id,
        Some(effort)
    );
}

/// time_018: a project's list is its own. It offers a list with every global value, may switch
/// a global value off — it leaves the pickers and stays on the entries — and adds values of its
/// own; the names and the colors of global values stay global (TIME-020).
#[tokio::test]
async fn time_018_a_project_offers_its_own_list() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let ops = project(pool, &admin, "Ops", "OPS").await;
    let far = project(pool, &admin, "Far", "FAR").await;
    let billable = attributes::create(
        pool,
        &admin,
        "Billable",
        vec![value("No", 0), value("Yes", 11)],
    )
    .await
    .unwrap();
    let id = billable.attribute.id;
    let no = billable.values[0].id;
    let target = issue(pool, &admin, web).await;

    // A list that comes is offered with every global value, in their order.
    let view = project::set_attributes(pool, &admin, web, vec![id], vec![])
        .await
        .unwrap();
    assert_eq!(value_names(offered(&view, id)), ["No", "Yes"]);
    assert!(!view.available.iter().any(|attribute| attribute.id == id));
    project::set_attributes(pool, &admin, ops, vec![id], vec![])
        .await
        .unwrap();

    // Switching a value off is the project's own choice; an entry keeps the value.
    project::set_values(pool, &admin, web, id, vec![], vec![no])
        .await
        .unwrap();
    assert_eq!(
        value_names(offered(&settings(pool, &admin, web).await, id)),
        ["Yes"]
    );
    assert_eq!(
        value_names(offered(&settings(pool, &admin, ops).await, id)),
        ["No", "Yes"]
    );
    let logged = entry(pool, web, target, &admin, None).await;
    hold(pool, logged, id, no).await;
    assert_eq!(held(pool, logged).await, [no]);

    // A value of the project's own comes after the global ones.
    let view = project::add_value(pool, &admin, web, id, value("Maybe", 3))
        .await
        .unwrap();
    assert_eq!(value_names(offered(&view, id)), ["Yes", "Maybe"]);
    let maybe = offered(&view, id).values[1].id;
    assert_eq!(
        prostor_store::time::get_value(pool, maybe)
            .await
            .unwrap()
            .unwrap()
            .project_id,
        Some(web)
    );
    // Its name is unique among the project's own values of the list; its color is of the palette.
    let refused = project::add_value(pool, &admin, web, id, value("maybe", 4)).await;
    assert_eq!(
        problems_of_view(refused),
        [("name".to_owned(), Problem::Taken)]
    );
    let refused = project::add_value(pool, &admin, web, id, value("Hand-picked", 12)).await;
    assert_eq!(
        problems_of_view(refused),
        [("color".to_owned(), Problem::OutOfRange)]
    );

    // The project renames and recolors its own value; entries keep pointing at it.
    let view = project::update_value(
        pool,
        &admin,
        web,
        maybe,
        ValuePatch {
            name: Some("Perhaps".to_owned()),
            color: Some(5),
        },
    )
    .await
    .unwrap();
    let perhaps = &offered(&view, id).values[1];
    assert_eq!(
        (perhaps.name.as_str(), perhaps.color, perhaps.id),
        ("Perhaps", 5, maybe)
    );

    // A global value is not the project's to change, nor is a value of another project.
    let patch = ValuePatch {
        name: Some("Nope".to_owned()),
        ..ValuePatch::default()
    };
    let refused = project::update_value(pool, &admin, web, no, patch.clone()).await;
    assert!(matches!(refused, Err(Error::NotFound(_))), "{refused:?}");
    let refused = project::update_value(pool, &admin, ops, maybe, patch).await;
    assert!(matches!(refused, Err(Error::NotFound(_))), "{refused:?}");
    // Only global values of the list switch, and only in a project that offers the list.
    let refused = project::set_values(pool, &admin, web, id, vec![maybe], vec![]).await;
    assert!(matches!(refused, Err(Error::NotFound(_))), "{refused:?}");
    let refused = project::set_values(pool, &admin, far, id, vec![], vec![no]).await;
    assert!(matches!(refused, Err(Error::NotFound(_))), "{refused:?}");
}

/// time_022: a project administrator creates a list from the project with `project.update`
/// alone. It is global from birth, under a name unique in the instance, and the project offers
/// it at once.
#[tokio::test]
async fn time_022_an_attribute_is_created_from_a_project() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let lead = member(
        pool,
        &admin,
        "lead",
        web,
        builtin_role(pool, PredefinedRole::ProjectAdmin).await,
    )
    .await;
    let teammate = member(
        pool,
        &admin,
        "teammate",
        web,
        builtin_role(pool, PredefinedRole::ProjectMember).await,
    )
    .await;

    // Not a system administrator: the global lists are closed to them.
    let refused = attributes::create(pool, &lead, "Risk", vec![]).await;
    assert!(matches!(refused, Err(Error::Forbidden(_))), "{refused:?}");

    let view = project::create(
        pool,
        &lead,
        web,
        "Risk",
        vec![value("High", 1), value("Low", 2)],
    )
    .await
    .unwrap();
    assert_eq!(lists_of(&view), ["Risk"]);
    let risk = view.lists[0].attribute.id;
    assert_eq!(value_names(&view.lists[0]), ["High", "Low"]);

    // Global from birth: the instance's list has it, and the project is the one offering it.
    let row = attributes::get(pool, &admin, risk).await.unwrap();
    assert_eq!(
        row.projects
            .iter()
            .map(|project| project.id)
            .collect::<Vec<_>>(),
        [web]
    );
    assert_eq!(row.attribute.name, "Risk");
    assert!(
        attributes::list(pool, &admin, None, 10)
            .await
            .unwrap()
            .iter()
            .any(|summary| summary.attribute.id == risk)
    );

    // The name is unique in the instance and follows its rule.
    let refused = project::create(pool, &lead, web, "risk", vec![]).await;
    assert_eq!(
        problems_of_view(refused),
        [("name".to_owned(), Problem::Taken)]
    );
    let refused = project::create(pool, &lead, web, "R&D/QA", vec![]).await;
    assert_eq!(
        problems_of_view(refused),
        [("name".to_owned(), Problem::Invalid)]
    );

    // Someone without `project.update` in the project cannot.
    let refused = project::create(pool, &teammate, web, "Size", vec![]).await;
    assert!(matches!(refused, Err(Error::Forbidden(_))), "{refused:?}");
}

/// time_023: adding an existing list to a project offers it with every global value. An
/// archived list, or one that does not exist, is not added.
#[tokio::test]
async fn time_023_an_existing_attribute_is_added_to_a_project() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let billable = attributes::create(
        pool,
        &admin,
        "Billable",
        vec![value("No", 0), value("Yes", 11)],
    )
    .await
    .unwrap();
    let hidden = attributes::create(pool, &admin, "Hidden", vec![])
        .await
        .unwrap()
        .attribute;
    attributes::archive(pool, &admin, hidden.id, true)
        .await
        .unwrap();

    // An archived list is offered nowhere, and it is not among those to add.
    let view = settings(pool, &admin, web).await;
    assert_eq!(
        view.available
            .iter()
            .map(|attribute| attribute.name.as_str())
            .collect::<Vec<_>>(),
        ["Billable", "Work type"]
    );
    let refused = project::set_attributes(pool, &admin, web, vec![hidden.id], vec![]).await;
    assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
    let refused = project::set_attributes(pool, &admin, web, vec![424_242], vec![]).await;
    assert!(matches!(refused, Err(Error::NotFound(_))), "{refused:?}");

    // The list comes with every global value and leaves the list of those to add.
    let view = project::set_attributes(pool, &admin, web, vec![billable.attribute.id], vec![])
        .await
        .unwrap();
    assert_eq!(lists_of(&view), ["Billable"]);
    assert_eq!(
        value_names(offered(&view, billable.attribute.id)),
        ["No", "Yes"]
    );
    assert_eq!(
        view.available
            .iter()
            .map(|attribute| attribute.name.as_str())
            .collect::<Vec<_>>(),
        ["Work type"]
    );
}

/// time_024: removing a list from a project takes it out of its pickers only. The entries keep
/// their values, and the list comes back with everything.
#[tokio::test]
async fn time_024_an_attribute_is_removed_from_a_project() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let billable = attributes::create(
        pool,
        &admin,
        "Billable",
        vec![value("No", 0), value("Yes", 11)],
    )
    .await
    .unwrap();
    let id = billable.attribute.id;
    let no = billable.values[0].id;
    let target = issue(pool, &admin, web).await;
    project::set_attributes(pool, &admin, web, vec![id], vec![])
        .await
        .unwrap();
    let logged = entry(pool, web, target, &admin, None).await;
    hold(pool, logged, id, no).await;

    let view = project::set_attributes(pool, &admin, web, vec![], vec![id])
        .await
        .unwrap();
    assert!(view.lists.is_empty());
    assert!(view.available.iter().any(|attribute| attribute.id == id));
    assert_eq!(held(pool, logged).await, [no]);
    assert!(!offers(pool, web, no).await);

    // Back with everything; the value stays on the entry.
    let view = project::set_attributes(pool, &admin, web, vec![id], vec![])
        .await
        .unwrap();
    assert_eq!(value_names(offered(&view, id)), ["No", "Yes"]);
    assert_eq!(held(pool, logged).await, [no]);
    // Removing what the project does not offer changes nothing.
    let view = project::set_attributes(pool, &admin, web, vec![], vec![424_242])
        .await
        .unwrap();
    assert_eq!(lists_of(&view), ["Billable"]);
}

/// time_025, the project's half: deleting a value of the project's own asks its impact and
/// queues the purge, which takes it off the entries and then removes it.
#[tokio::test]
async fn time_025_a_value_of_the_project_is_deleted() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let billable = attributes::create(
        pool,
        &admin,
        "Billable",
        vec![value("No", 0), value("Yes", 11)],
    )
    .await
    .unwrap();
    let id = billable.attribute.id;
    let no = billable.values[0].id;
    project::set_attributes(pool, &admin, web, vec![id], vec![])
        .await
        .unwrap();
    let maybe = project::add_value(pool, &admin, web, id, value("Maybe", 3))
        .await
        .unwrap()
        .lists[0]
        .values[2]
        .id;
    let target = issue(pool, &admin, web).await;
    let logged = entry(pool, web, target, &admin, None).await;
    hold(pool, logged, id, maybe).await;

    // What it takes off the entries.
    assert_eq!(
        project::value_impact(pool, &admin, web, maybe)
            .await
            .unwrap(),
        Usage {
            entries: 1,
            projects: 1
        }
    );
    // A global value is not the project's to delete.
    let refused = project::delete_value(pool, &admin, web, no).await;
    assert!(matches!(refused, Err(Error::NotFound(_))), "{refused:?}");

    let job = project::delete_value(pool, &admin, web, maybe)
        .await
        .unwrap();
    let queued = prostor_store::jobs::get(pool, job.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(queued.kind, "time.purge");
    assert_eq!(queued.payload, json!({ "attribute": id, "value": maybe }));

    run_queued(pool, job.id).await;
    assert!(held(pool, logged).await.is_empty());
    assert!(
        prostor_store::time::get_value(pool, maybe)
            .await
            .unwrap()
            .is_none()
    );
}

/// time_026, the server's half: the project offers what a new entry may carry — its lists with
/// the live values. A value switched off leaves the pickers and stays on the entries. (The
/// stream and the search are parts 2.4b.)
#[tokio::test]
async fn time_026_the_project_offers_what_an_entry_may_carry() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let billable = attributes::create(
        pool,
        &admin,
        "Billable",
        vec![value("No", 0), value("Yes", 11)],
    )
    .await
    .unwrap();
    let id = billable.attribute.id;
    let no = billable.values[0].id;
    project::set_attributes(pool, &admin, web, vec![id], vec![])
        .await
        .unwrap();
    let target = issue(pool, &admin, web).await;
    let logged = entry(pool, web, target, &admin, None).await;
    hold(pool, logged, id, no).await;

    let view = project::set_values(pool, &admin, web, id, vec![], vec![no])
        .await
        .unwrap();
    assert_eq!(value_names(offered(&view, id)), ["Yes"]);
    assert_eq!(held(pool, logged).await, [no]);
    // The project's lists come in the order the project chose, each with its own last.
    let view = project::add_value(pool, &admin, web, id, value("Maybe", 3))
        .await
        .unwrap();
    assert_eq!(value_names(offered(&view, id)), ["Yes", "Maybe"]);
    assert_eq!(held(pool, logged).await, [no]);
}

/// time_045: the tracking settings and the lists of a project need `project.update` to change
/// and only the project's visibility to read; the global lists need the system rights.
#[tokio::test]
async fn time_045_the_rights_on_the_settings_of_a_project() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let other = project(pool, &admin, "Other", "OTH").await;
    let spent = builtin_id(pool, web, "spent_time").await;
    let billable = attributes::create(
        pool,
        &admin,
        "Billable",
        vec![value("No", 0), value("Yes", 11)],
    )
    .await
    .unwrap();
    let (id, no) = (billable.attribute.id, billable.values[0].id);
    let teammate = member(
        pool,
        &admin,
        "teammate",
        web,
        builtin_role(pool, PredefinedRole::ProjectMember).await,
    )
    .await;
    let lead = member(
        pool,
        &admin,
        "lead",
        web,
        builtin_role(pool, PredefinedRole::ProjectAdmin).await,
    )
    .await;
    let outsider = member(
        pool,
        &admin,
        "outsider",
        other,
        builtin_role(pool, PredefinedRole::ProjectMember).await,
    )
    .await;

    // Reading takes only the project's visibility; the abilities follow the role.
    let view = settings(pool, &teammate, web).await;
    assert_eq!(
        (
            view.can.log,
            view.can.read,
            view.can.edit_own,
            view.can.edit_any,
            view.can.log_for_others
        ),
        (true, true, true, false, false)
    );
    let view = settings(pool, &lead, web).await;
    assert_eq!(
        (
            view.can.log,
            view.can.read,
            view.can.edit_any,
            view.can.log_for_others
        ),
        (true, true, true, true)
    );
    let refused = tracking::get(pool, &outsider, web).await;
    assert!(matches!(refused, Err(Error::NotFound(_))), "{refused:?}");
    assert_eq!(
        tracking::impact(pool, &teammate, web, spent).await.unwrap(),
        Balance::default()
    );
    let refused = tracking::impact(pool, &outsider, web, spent).await;
    assert!(matches!(refused, Err(Error::NotFound(_))), "{refused:?}");

    // Changing takes `project.update`.
    let changes = [
        tracking::set(
            pool,
            &teammate,
            web,
            on(None, spent),
            version(pool, &admin, web).await,
        )
        .await
        .map(|_| ()),
        project::set_attributes(pool, &teammate, web, vec![id], vec![])
            .await
            .map(|_| ()),
        project::set_values(pool, &teammate, web, id, vec![], vec![no])
            .await
            .map(|_| ()),
        project::add_value(pool, &teammate, web, id, value("Maybe", 3))
            .await
            .map(|_| ()),
        project::create(pool, &teammate, web, "Risk", vec![])
            .await
            .map(|_| ()),
    ];
    for refused in changes {
        assert!(matches!(refused, Err(Error::Forbidden(_))), "{refused:?}");
    }
    assert_eq!(settings(pool, &admin, web).await.tracking, Tracking::OFF);
    assert!(settings(pool, &admin, web).await.lists.is_empty());

    // A project administrator needs no system right.
    tracking::set(
        pool,
        &lead,
        web,
        on(None, spent),
        version(pool, &admin, web).await,
    )
    .await
    .unwrap();
    project::set_attributes(pool, &lead, web, vec![id], vec![])
        .await
        .unwrap();
    let view = settings(pool, &lead, web).await;
    assert!(view.tracking.enabled);
    assert_eq!(lists_of(&view), ["Work type", "Billable"]);
}

// ---- Entries (plan §8, part 2.4a-4)

use prostor_domain::access::permission::Permission;
use prostor_domain::time::TimeRefusal;
use prostor_service::time::entries::{self, EntryPatch, NewEntry};
use prostor_service::time::jobs::Setup as Conversion;
use prostor_store::issue_history::Direction;
use prostor_store::time::entries::Entry;

/// A day of November 2026.
fn november(day: u8) -> Date {
    Date::from_calendar_date(2026, Month::November, day).unwrap()
}

fn record(minutes: i32, author: prostor_domain::UserId) -> NewEntry {
    NewEntry {
        date: november(3),
        minutes,
        r#type: None,
        attributes: Vec::new(),
        author,
        description: None,
    }
}

/// A project with tracking on over a spent field made for it.
async fn tracked(pool: &PgPool, admin: &Access, key: &str) -> (ProjectId, FieldId) {
    tracked_as(pool, admin, key, "Spent").await
}

/// The same over a spent field of the given name: a name is taken once among the fields of
/// its kind in the whole instance.
async fn tracked_as(pool: &PgPool, admin: &Access, key: &str, name: &str) -> (ProjectId, FieldId) {
    let id = project(pool, admin, &format!("Tracked {key}"), key).await;
    let spent = new_field(pool, admin, id, name, FieldKind::Duration).await;
    tracking::set(
        pool,
        admin,
        id,
        on(None, spent),
        version(pool, admin, id).await,
    )
    .await
    .unwrap();
    (id, spent)
}

/// What the spent field holds on the issue, in minutes.
async fn spent_held(pool: &PgPool, issue: IssueId, spent: FieldId) -> Option<i64> {
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query_scalar!(
        "select value from issue_int_values where issue_id = $1 and field_id = $2",
        issue,
        spent
    )
    .fetch_optional(&mut *conn)
    .await
    .unwrap()
}

/// The entries of an issue as the viewer reads them, newest first.
async fn read_entries(pool: &PgPool, viewer: &Access, issue: IssueId) -> Vec<Entry> {
    entries::list(pool, viewer, issue, None, 100)
        .await
        .unwrap()
        .entries
}

/// Logs one record and answers the entry.
async fn log(pool: &PgPool, actor: &Access, issue: IssueId, minutes: i32) -> Entry {
    let mut many = entries::add(pool, actor, WEB, issue, vec![record(minutes, actor.user())])
        .await
        .unwrap();
    many.entries.remove(0)
}

/// Runs the conversion of a project to the end on a runner of its own.
async fn run_conversion(pool: &PgPool, id: i64) -> Job {
    let mut handlers = Handlers::new();
    handlers.add::<Conversion, _, _>({
        let pool = PgPool::clone(pool);
        move |context, job| {
            let pool = pool.clone();
            async move { jobs::run_setup(&pool, &context, job).await }
        }
    });
    let runner = Runner::start(
        PgPool::clone(pool),
        handlers,
        RunnerConfig {
            workers: 1,
            poll_interval: Duration::from_millis(20),
            ..RunnerConfig::default()
        },
        None,
    );
    let mut done = None;
    for _ in 0..400 {
        if let Some(job) = prostor_store::jobs::get(pool, id).await.unwrap()
            && job.state.is_final()
        {
            done = Some(job);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    runner.shutdown().await;
    let job = done.expect("the conversion never finished");
    assert_eq!(job.state, JobState::Finished, "{:?}", job.last_error);
    job
}

/// time_027: logging needs the issue seen and `time.create` — not `issue.update`; for another
/// person `time.create.other`. A person with `time.create` alone reads only their own entries.
#[tokio::test]
async fn time_027_logging_needs_the_issue_and_time_create_not_issue_update() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, spent) = tracked(pool, &admin, "TRK").await;
    let elsewhere = project(pool, &admin, "Elsewhere", "ELS").await;
    let target = issue(pool, &admin, web).await;
    let logger_role = roles::create(
        pool,
        &admin,
        NewRole {
            name: "Logger".to_owned(),
            description: String::new(),
            permissions: vec!["issue.read".to_owned(), "time.create".to_owned()],
        },
    )
    .await
    .unwrap()
    .role
    .id;
    let logger = member(pool, &admin, "logger", web, logger_role).await;
    let outsider = member(
        pool,
        &admin,
        "outsider",
        elsewhere,
        builtin_role(pool, PredefinedRole::ProjectMember).await,
    )
    .await;

    // The logger holds no permission to change the issue, and logs.
    assert!(!logger.has_in(
        prostor_domain::access::permission::Permission::IssueUpdate,
        web
    ));
    let logged = entries::add(pool, &logger, WEB, target, vec![record(30, logger.user())])
        .await
        .unwrap();
    assert_eq!(logged.entries.len(), 1);
    assert_eq!(
        (logged.entries[0].author_id, logged.entries[0].creator_id),
        (logger.user(), logger.user())
    );
    assert_eq!(logged.entries[0].origin, "web");
    assert_eq!(spent_held(pool, target, spent).await, Some(30));

    // Not for another person without `time.create.other`.
    let refused = entries::add(pool, &logger, WEB, target, vec![record(30, admin.user())])
        .await
        .unwrap_err();
    assert!(matches!(refused, Error::Forbidden(_)), "{refused:?}");

    // An issue the person may not see is not there.
    let hidden = entries::add(
        pool,
        &outsider,
        WEB,
        target,
        vec![record(30, outsider.user())],
    )
    .await
    .unwrap_err();
    assert!(matches!(hidden, Error::NotFound(_)), "{hidden:?}");

    // An administrator logs for another person, who need not hold a role in the project.
    let for_other = entries::add(pool, &admin, WEB, target, vec![record(45, outsider.user())])
        .await
        .unwrap();
    assert_eq!(for_other.entries[0].author_id, outsider.user());
    assert_eq!(for_other.entries[0].creator_id, admin.user());
    assert_eq!(spent_held(pool, target, spent).await, Some(75));

    // The logger reads only their own entry; the administrator reads both.
    assert_eq!(read_entries(pool, &logger, target).await.len(), 1);
    assert_eq!(read_entries(pool, &admin, target).await.len(), 2);
}

/// time_027: a project that does not track time, one without a spent field, and a draft take no
/// entries.
#[tokio::test]
async fn time_027_nothing_is_logged_where_tracking_is_off() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let plain = project(pool, &admin, "Plain", "PLN").await;
    let target = issue(pool, &admin, plain).await;
    let refused = entries::add(pool, &admin, WEB, target, vec![record(30, admin.user())])
        .await
        .unwrap_err();
    assert!(
        matches!(refused, Error::Time(TimeRefusal::TrackingOff)),
        "{refused:?}"
    );

    // Tracking on, the spent field gone: logging pauses until another is chosen.
    let (web, _) = tracked(pool, &admin, "TRK").await;
    let other = issue(pool, &admin, web).await;
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query!(
        "update project_time_tracking set spent_field_id = null where project_id = $1",
        web
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    let paused = entries::add(pool, &admin, WEB, other, vec![record(30, admin.user())])
        .await
        .unwrap_err();
    assert!(
        matches!(paused, Error::Time(TimeRefusal::TrackingOff)),
        "{paused:?}"
    );

    // A draft takes no entries.
    let draft = issues::create(
        pool,
        &admin,
        WEB,
        NewIssue {
            project: web,
            summary: "Not yet".to_owned(),
            publish: false,
            ..NewIssue::default()
        },
    )
    .await
    .unwrap()
    .done
    .0
    .issue
    .id;
    let refused = entries::add(pool, &admin, WEB, draft, vec![record(30, admin.user())])
        .await
        .unwrap_err();
    assert!(matches!(refused, Error::Conflict(_)), "{refused:?}");
}

/// time_028: the fields of a record are checked, and the refusal names the record and the field.
#[tokio::test]
async fn time_028_entry_fields_are_validated() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, _) = tracked(pool, &admin, "TRK").await;
    let target = issue(pool, &admin, web).await;
    let me = admin.user();

    for (bad, path, problem) in [
        (record(0, me), "records.0.minutes", Problem::OutOfRange),
        (
            record(i32::MAX, me),
            "records.0.minutes",
            Problem::OutOfRange,
        ),
        (
            NewEntry {
                date: Date::MIN,
                ..record(30, me)
            },
            "records.0.date",
            Problem::OutOfRange,
        ),
        (
            NewEntry {
                r#type: Some(999_999),
                ..record(30, me)
            },
            "records.0.type_id",
            Problem::Invalid,
        ),
        (
            NewEntry {
                attributes: vec![(999_999, 999_998)],
                ..record(30, me)
            },
            "records.0.attributes.0.attribute_id",
            Problem::Invalid,
        ),
        (
            NewEntry {
                attributes: vec![(999_999, 1), (999_999, 2)],
                ..record(30, me)
            },
            "records.0.attributes.1.attribute_id",
            Problem::Invalid,
        ),
        (
            NewEntry {
                description: Some("a".repeat(65_537)),
                ..record(30, me)
            },
            "records.0.description",
            Problem::TooLong,
        ),
        (
            NewEntry {
                author: -1,
                ..record(30, me)
            },
            "records.0.author_id",
            Problem::Invalid,
        ),
    ] {
        let refused = entries::add(pool, &admin, WEB, target, vec![bad])
            .await
            .unwrap_err();
        assert_eq!(
            problems_of(&refused),
            vec![(path.to_owned(), problem)],
            "{path}"
        );
    }
    // The request size has its bounds too.
    for (records, problem) in [
        (Vec::new(), Problem::Required),
        (
            vec![record(1, me); prostor_domain::time::entries::RECORDS_MAX + 1],
            Problem::TooLong,
        ),
    ] {
        let refused = entries::add(pool, &admin, WEB, target, records)
            .await
            .unwrap_err();
        assert_eq!(problems_of(&refused), vec![("records".to_owned(), problem)]);
    }
    assert!(read_entries(pool, &admin, target).await.is_empty());

    // A description with a mention comes back resolved.
    let logged = entries::add(
        pool,
        &admin,
        WEB,
        target,
        vec![NewEntry {
            description: Some("Fixed with @admin".to_owned()),
            ..record(30, me)
        }],
    )
    .await
    .unwrap();
    assert_eq!(logged.entries[0].mentioned_users, vec![admin.user()]);
    assert!(
        logged
            .described
            .users
            .iter()
            .any(|user| user.id == admin.user())
    );
}

/// time_029: an entry is edited — its minutes, date and description; a stale version changes
/// nothing.
#[tokio::test]
async fn time_029_an_entry_is_edited() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, spent) = tracked(pool, &admin, "TRK").await;
    let target = issue(pool, &admin, web).await;
    let entry = log(pool, &admin, target, 30).await;

    let stale = entries::update(
        pool,
        &admin,
        WEB,
        entry.id,
        EntryPatch {
            minutes: Some(60),
            version: entry.version + 5,
            ..EntryPatch::default()
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(stale, Error::Conflict(_)), "{stale:?}");

    let edited = entries::update(
        pool,
        &admin,
        WEB,
        entry.id,
        EntryPatch {
            minutes: Some(45),
            date: Some(november(4)),
            description: Some(Some("took longer".to_owned())),
            version: entry.version,
            ..EntryPatch::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        (
            edited.entry.minutes,
            edited.entry.date,
            edited.entry.version,
        ),
        (45, november(4), entry.version + 1)
    );
    assert_eq!(edited.entry.description.as_deref(), Some("took longer"));
    assert!(edited.entry.updated_at.is_some());
    assert_eq!(spent_held(pool, target, spent).await, Some(45));
    assert_eq!(read_entries(pool, &admin, target).await.len(), 1);

    // `null` clears the description.
    let cleared = entries::update(
        pool,
        &admin,
        WEB,
        entry.id,
        EntryPatch {
            description: Some(None),
            version: edited.entry.version,
            ..EntryPatch::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(cleared.entry.description, None);
    assert_eq!(cleared.entry.html, "");

    // A bad field is refused where it is named.
    let refused = entries::update(
        pool,
        &admin,
        WEB,
        entry.id,
        EntryPatch {
            minutes: Some(0),
            version: cleared.entry.version,
            ..EntryPatch::default()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(
        problems_of(&refused),
        vec![("minutes".to_owned(), Problem::OutOfRange)]
    );
}

/// time_030: several records are one request — one answer, one sum — and the listing pages.
#[tokio::test]
async fn time_030_several_records_are_one_request() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, spent) = tracked(pool, &admin, "TRK").await;
    let target = issue(pool, &admin, web).await;
    let me = admin.user();

    let many = entries::add(
        pool,
        &admin,
        WEB,
        target,
        vec![
            record(30, me),
            NewEntry {
                description: Some("second".to_owned()),
                ..record(45, me)
            },
            record(15, me),
        ],
    )
    .await
    .unwrap();
    assert_eq!(many.entries.len(), 3);
    assert_eq!(
        many.entries.iter().map(|e| e.minutes).collect::<Vec<_>>(),
        [30, 45, 15]
    );
    assert_eq!(spent_held(pool, target, spent).await, Some(90));

    // The listing is newest first and pages by `(created_at, id)`.
    let first = entries::list(pool, &admin, target, None, 2).await.unwrap();
    // The page size and one row more, by which the server tells there is a next page.
    assert_eq!(
        first.entries.iter().map(|e| e.minutes).collect::<Vec<_>>(),
        [15, 45, 30]
    );
    let last = first.entries[1].clone();
    let second = entries::list(pool, &admin, target, Some((last.created_at, last.id)), 2)
        .await
        .unwrap();
    assert_eq!(
        second.entries.iter().map(|e| e.minutes).collect::<Vec<_>>(),
        [30]
    );

    // One bad record refuses them all: nothing is written.
    let other = issue(pool, &admin, web).await;
    let refused = entries::add(
        pool,
        &admin,
        WEB,
        other,
        vec![record(30, me), record(0, me)],
    )
    .await
    .unwrap_err();
    assert_eq!(
        problems_of(&refused),
        vec![("records.1.minutes".to_owned(), Problem::OutOfRange)]
    );
    assert!(read_entries(pool, &admin, other).await.is_empty());
    assert_eq!(spent_held(pool, other, spent).await, None);
}

/// time_032, time_044: own entries with `time.update.own`, others' with `time.update.any`; the
/// project member holds the first, the project administrator both.
#[tokio::test]
async fn time_032_edit_own_and_others() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, spent) = tracked(pool, &admin, "TRK").await;
    let target = issue(pool, &admin, web).await;
    let teammate = member(
        pool,
        &admin,
        "teammate",
        web,
        builtin_role(pool, PredefinedRole::ProjectMember).await,
    )
    .await;
    let lead = member(
        pool,
        &admin,
        "lead",
        web,
        builtin_role(pool, PredefinedRole::ProjectAdmin).await,
    )
    .await;
    let mine = log(pool, &teammate, target, 30).await;

    let edited = entries::update(
        pool,
        &teammate,
        WEB,
        mine.id,
        EntryPatch {
            minutes: Some(35),
            version: mine.version,
            ..EntryPatch::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(edited.entry.minutes, 35);

    // Another person's entry: refused, and the refusal names the permission.
    let theirs = log(pool, &admin, target, 45).await;
    let refused = entries::update(
        pool,
        &teammate,
        WEB,
        theirs.id,
        EntryPatch {
            minutes: Some(1),
            version: theirs.version,
            ..EntryPatch::default()
        },
    )
    .await
    .unwrap_err();
    let Error::Forbidden(missing) = &refused else {
        panic!("{refused:?}")
    };
    assert!(missing.contains(Permission::TimeUpdateAny));
    let refused = entries::delete(pool, &teammate, WEB, theirs.id)
        .await
        .unwrap_err();
    assert!(matches!(refused, Error::Forbidden(_)), "{refused:?}");

    // The project administrator edits anyone's entry.
    let done = entries::update(
        pool,
        &lead,
        WEB,
        theirs.id,
        EntryPatch {
            minutes: Some(40),
            version: theirs.version,
            ..EntryPatch::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(done.entry.minutes, 40);
    assert_eq!(spent_held(pool, target, spent).await, Some(75));
}

/// time_033: a deleted entry leaves the sums and stays as a placeholder; restoring returns it.
#[tokio::test]
async fn time_033_delete_subtracts_and_restore_adds() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, spent) = tracked(pool, &admin, "TRK").await;
    let target = issue(pool, &admin, web).await;
    let teammate = member(
        pool,
        &admin,
        "teammate",
        web,
        builtin_role(pool, PredefinedRole::ProjectMember).await,
    )
    .await;
    let mine = log(pool, &teammate, target, 30).await;
    let theirs = log(pool, &admin, target, 45).await;
    assert_eq!(spent_held(pool, target, spent).await, Some(75));

    entries::delete(pool, &teammate, WEB, mine.id)
        .await
        .unwrap();
    assert_eq!(spent_held(pool, target, spent).await, Some(45));

    // The placeholder keeps its author and its time.
    let placeholder = entries::get(pool, &teammate, mine.id).await.unwrap().entry;
    assert!(placeholder.is_deleted());
    assert_eq!(placeholder.deleted_by, Some(teammate.user()));
    assert!(placeholder.deleted_at.is_some());
    assert_eq!(placeholder.version, mine.version + 1);
    assert_eq!(read_entries(pool, &teammate, target).await.len(), 2);

    // Whoever could delete restores: the minutes return.
    entries::restore(pool, &teammate, WEB, mine.id)
        .await
        .unwrap();
    assert_eq!(spent_held(pool, target, spent).await, Some(75));
    let restored = entries::get(pool, &teammate, mine.id).await.unwrap().entry;
    assert!(!restored.is_deleted());
    assert_eq!(restored.deleted_by, None);

    // Restoring what is not deleted changes nothing.
    let unchanged = entries::restore(pool, &teammate, WEB, mine.id)
        .await
        .unwrap();
    assert_eq!(unchanged.entry, restored);

    // Deleting again changes nothing; neither does restoring what is not deleted.
    entries::delete(pool, &teammate, WEB, mine.id)
        .await
        .unwrap();
    let gone = entries::get(pool, &teammate, mine.id).await.unwrap().entry;
    entries::delete(pool, &teammate, WEB, mine.id)
        .await
        .unwrap();
    assert_eq!(
        entries::get(pool, &teammate, mine.id).await.unwrap().entry,
        gone
    );
    // A member restores one\'s own entry, not another person\'s.
    let refused = entries::restore(pool, &teammate, WEB, theirs.id)
        .await
        .unwrap_err();
    assert!(matches!(refused, Error::Forbidden(_)), "{refused:?}");
    assert_eq!(spent_held(pool, target, spent).await, Some(45));
}

/// time_039: the spent field is the sum of the live entries; a command does not write it; the
/// last entry gone, the field is empty.
#[tokio::test]
async fn time_039_the_spent_field_is_the_sum_and_nobody_writes_it() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, spent) = tracked(pool, &admin, "TRK").await;
    let target = issue(pool, &admin, web).await;
    let entry = log(pool, &admin, target, 30).await;

    // The field holds the sum, and no hand writes it.
    assert_eq!(
        held_as(pool, &admin, target, spent).await,
        (false, Some("Duration(30)".to_owned()))
    );

    // A command refuses the field and changes nothing.
    let answer = commands::apply(
        pool,
        &admin,
        WEB,
        &ApplyInput {
            text: "spent 1d".to_owned(),
            issues: vec![target],
            ..ApplyInput::default()
        },
    )
    .await
    .unwrap();
    assert!(
        !answer.plan.problems.is_empty(),
        "{:?}",
        answer.plan.problems
    );
    assert_eq!(spent_held(pool, target, spent).await, Some(30));

    // The last entry gone, the field is empty.
    entries::delete(pool, &admin, WEB, entry.id).await.unwrap();
    assert_eq!(held_as(pool, &admin, target, spent).await.1, None);
}

/// time_011: the job makes an opening balance of each value the spent field holds, recomputes
/// every sum, and running it again — off and on — changes nothing.
#[tokio::test]
async fn time_011_the_balance_job_is_idempotent() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let effort = new_field(pool, &admin, web, "Effort", FieldKind::Duration).await;
    let a = issue(pool, &admin, web).await;
    let b = issue(pool, &admin, web).await;
    let c = issue(pool, &admin, web).await;
    let day = Schedule::default().day;
    command(pool, &admin, "effort 1d", &[a]).await;
    command(pool, &admin, "effort 2d", &[b]).await;

    let view = tracking::set(
        pool,
        &admin,
        web,
        on(None, effort),
        version(pool, &admin, web).await,
    )
    .await
    .unwrap();
    let job = view.setup_job.clone().unwrap();

    // An entry logged before the job reaches its issue keeps the value: it becomes the opening
    // balance first.
    log(pool, &admin, a, 30).await;
    assert_eq!(spent_held(pool, a, effort).await, Some(day + 30));

    // The job converts the rest, recomputes every sum and clears itself.
    run_conversion(pool, job.id).await;
    assert_eq!(spent_held(pool, a, effort).await, Some(day + 30));
    assert_eq!(spent_held(pool, b, effort).await, Some(2 * day));
    assert_eq!(spent_held(pool, c, effort).await, None);
    assert!(settings(pool, &admin, web).await.setup_job.is_none());
    let entries_a = read_entries(pool, &admin, a).await;
    assert_eq!(entries_a.len(), 2);
    let balance = entries_a.iter().find(|entry| entry.is_balance()).unwrap();
    assert_eq!(
        (
            balance.minutes as i64,
            balance.author_id,
            balance.creator_id,
            balance.origin.as_str(),
        ),
        (day, admin.user(), admin.user(), "system")
    );
    assert_eq!(
        balance.description.as_deref(),
        Some("Value moved from the field “Effort”")
    );
    assert_eq!(read_entries(pool, &admin, b).await.len(), 1);
    assert!(read_entries(pool, &admin, c).await.is_empty());

    // Off and on again: the values are mirrors now; the second job recomputes and adds nothing.
    let off = Change {
        enabled: Some(false),
        ..Change::default()
    };
    let on_again = Change {
        enabled: Some(true),
        ..Change::default()
    };
    tracking::set(pool, &admin, web, off, version(pool, &admin, web).await)
        .await
        .unwrap();
    let second = tracking::set(
        pool,
        &admin,
        web,
        on_again,
        version(pool, &admin, web).await,
    )
    .await
    .unwrap()
    .setup_job
    .unwrap();
    run_conversion(pool, second.id).await;
    assert_eq!(read_entries(pool, &admin, a).await.len(), 2);
    assert_eq!(read_entries(pool, &admin, b).await.len(), 1);
    assert_eq!(spent_held(pool, a, effort).await, Some(day + 30));
    assert_eq!(spent_held(pool, b, effort).await, Some(2 * day));
}

/// time_014: a copy starts at zero — the spent field is not copied, and the copy has no entry.
#[tokio::test]
async fn time_014_clone_copies_no_spent_value() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, spent) = tracked(pool, &admin, "TRK").await;
    let target = issue(pool, &admin, web).await;
    log(pool, &admin, target, 30).await;
    assert_eq!(spent_held(pool, target, spent).await, Some(30));

    let copy = prostor_service::rules::clone::clone_issue(pool, &admin, WEB, target)
        .await
        .unwrap()
        .done
        .0
        .issue
        .id;
    assert_eq!(spent_held(pool, copy, spent).await, None);
    assert!(read_entries(pool, &admin, copy).await.is_empty());
    assert_eq!(spent_held(pool, target, spent).await, Some(30));
}

/// time_037: a deleted author stays on the entry; the sums keep the minutes; the drafts of the
/// account go, and the log-time form starts empty.
#[tokio::test]
async fn time_037_a_deleted_author_stays_a_placeholder() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, spent) = tracked(pool, &admin, "TRK").await;
    let target = issue(pool, &admin, web).await;
    let author = member(
        pool,
        &admin,
        "author",
        web,
        builtin_role(pool, PredefinedRole::ProjectMember).await,
    )
    .await;
    let entry = log(pool, &author, target, 30).await;
    let draft = entries::save_draft(
        pool,
        &author,
        target,
        vec![entries::DraftRecord {
            minutes: Some(15),
            ..entries::DraftRecord::default()
        }],
    )
    .await
    .unwrap();
    assert_eq!(draft.user_id, author.user());

    users::delete(pool, &admin, &[author.user()], admin.user())
        .await
        .unwrap();

    let found = entries::get(pool, &admin, entry.id).await.unwrap();
    assert_eq!(found.entry.author_id, author.user());
    assert!(
        found
            .described
            .users
            .iter()
            .any(|user| user.id == author.user())
    );
    assert_eq!(spent_held(pool, target, spent).await, Some(30));
    assert_eq!(read_entries(pool, &admin, target).await.len(), 1);
    let mut conn = pool.acquire().await.unwrap();
    let drafts: i64 = sqlx::query_scalar!(
        "select count(*) as \"count!\" from time_entry_drafts where user_id = $1",
        author.user()
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(drafts, 0);
}

use prostor_domain::automation::ModuleKind;
use prostor_domain::issues::values::Value as FieldValue;
use prostor_domain::links::Side;
use prostor_domain::rules::Rule;
use prostor_domain::time::rights::Abilities;
use prostor_domain::time::{Measured, Totals};
use prostor_service::automation::{self as aut};
use prostor_service::issue_links::{self, NewLinks};
use prostor_service::live::Batch;
use prostor_service::rules::Ctx;
use prostor_service::time::rollup::Sums;

/// The sums a viewer reads under an issue: `None` without a subtask the viewer may follow.
async fn subtasks_of(pool: &PgPool, viewer: &Access, issue: IssueId) -> Option<Sums> {
    issues::get(pool, viewer, issue)
        .await
        .unwrap()
        .0
        .time
        .unwrap()
        .subtasks
}

/// time_035: a draft of the log-time form nobody touched for a month goes with the empty
/// drafts of issues; a fresh one stays.
#[tokio::test]
async fn time_035_idle_drafts_are_swept() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, _) = tracked(pool, &admin, "TRK").await;
    let (old, fresh) = (
        issue(pool, &admin, web).await,
        issue(pool, &admin, web).await,
    );
    let form = || {
        vec![entries::DraftRecord {
            minutes: Some(15),
            ..entries::DraftRecord::default()
        }]
    };
    let kept = entries::save_draft(pool, &admin, fresh, form())
        .await
        .unwrap();
    entries::save_draft(pool, &admin, old, form())
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query(
        "update time_entry_drafts set updated_at = now() - interval '31 days'
         where issue_id = $1",
    )
    .bind(old)
    .execute(&mut *conn)
    .await
    .unwrap();
    drop(conn);

    issues::sweep_drafts(pool, Duration::from_secs(30 * 24 * 60 * 60))
        .await
        .unwrap();

    assert!(entries::draft(pool, &admin, old).await.unwrap().is_none());
    assert_eq!(
        entries::draft(pool, &admin, fresh)
            .await
            .unwrap()
            .map(|draft| draft.id),
        Some(kept.id)
    );
}

/// time_039: a behavior's write and a script's write skip the spent field of a project that
/// tracks time — the first silently like any write it may not make, the second with a line in
/// the rule log.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn time_039_rules_and_scripts_skip_the_spent_field() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, spent) = tracked(pool, &admin, "TRK").await;
    let target = issue(pool, &admin, web).await;
    log(pool, &admin, target, 30).await;

    // A behavior's write.
    let mut conn = pool.acquire().await.unwrap();
    let field = prostor_service::issues::values::of_project(&mut conn, web)
        .await
        .unwrap()
        .0
        .into_iter()
        .find(|field| field.id() == spent)
        .unwrap();
    let row = prostor_store::issues::get(&mut *conn, target)
        .await
        .unwrap()
        .unwrap();
    let mut batch = Batch::new();
    let mut ctx = Ctx::new(&admin);
    let records = prostor_service::rules::write(
        &mut conn,
        &mut batch,
        &mut ctx,
        &row,
        &field,
        Some(&FieldValue::Duration(60)),
        Rule::FixedInBuild,
    )
    .await
    .unwrap();
    drop(conn);
    assert!(records.is_empty());
    assert_eq!(spent_held(pool, target, spent).await, Some(30));

    // A script's write.
    let set = aut::create(pool, admin.user(), &admin, "fills-the-spent-time", "Watch")
        .await
        .unwrap();
    aut::put_module(
        pool,
        admin.user(),
        &admin,
        set.row.id,
        "watch",
        ModuleKind::OnChange,
        "import { onChange } from 'prostor';
export default onChange({
  title: 'Fills the spent time',
  run(ctx) { ctx.issue.set('Spent', '1d'); },
});
",
    )
    .await
    .unwrap();
    aut::attach(pool, admin.user(), &admin, set.row.id, web)
        .await
        .unwrap();
    let text_version = issues::get(pool, &admin, target)
        .await
        .unwrap()
        .0
        .issue
        .text_version;
    issues::update(
        pool,
        &admin,
        WEB,
        target,
        issues::IssueChange {
            description: Some("A change to run the rule".to_owned()),
            text_version: Some(text_version),
            ..issues::IssueChange::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(spent_held(pool, target, spent).await, Some(30));
    let lines: Vec<String> = aut::log(pool, &admin, set.row.id, None, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.message)
        .collect();
    assert!(
        lines
            .iter()
            .any(|line| line
                .contains("skipped the field Spent: it is computed from the time entries")),
        "{lines:?}"
    );
}

/// time_041: the sums of an issue count the subtasks the viewer may follow, its own values stay
/// its own, and editing its estimation is an ordinary edit.
#[tokio::test]
async fn time_041_totals_follow_visible_subtasks_and_values_stay_own() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Parent", "PAR").await;
    let estimation = builtin_id(pool, web, "estimation").await;
    let spent = new_field(pool, &admin, web, "Spent", FieldKind::Duration).await;
    tracking::set(
        pool,
        &admin,
        web,
        on(Some(estimation), spent),
        version(pool, &admin, web).await,
    )
    .await
    .unwrap();
    // A second project that tracks time too, where the viewer holds no role.
    let elsewhere = project(pool, &admin, "Elsewhere", "ELS").await;
    let their_spent = new_field(pool, &admin, elsewhere, "Their spent", FieldKind::Duration).await;
    tracking::set(
        pool,
        &admin,
        elsewhere,
        on(None, their_spent),
        version(pool, &admin, elsewhere).await,
    )
    .await
    .unwrap();
    let (parent, child, shut) = (
        issue(pool, &admin, web).await,
        issue(pool, &admin, web).await,
        issue(pool, &admin, elsewhere).await,
    );
    let mut conn = pool.acquire().await.unwrap();
    let subtask = prostor_store::links::subtask_type(&mut *conn)
        .await
        .unwrap()
        .unwrap();
    drop(conn);
    issue_links::add(
        pool,
        &admin,
        WEB,
        parent,
        NewLinks {
            link_type: subtask,
            side: Side::Source,
            issues: vec![child, shut],
        },
        false,
    )
    .await
    .unwrap();
    command(pool, &admin, "Estimation 2h", &[parent]).await;
    command(pool, &admin, "Estimation 1h", &[child]).await;
    log(pool, &admin, parent, 30).await;
    log(pool, &admin, child, 90).await;
    log(pool, &admin, shut, 600).await;

    // The administrator follows every subtask; the child is over its estimation.
    assert_eq!(
        subtasks_of(pool, &admin, parent).await,
        Some(Sums {
            estimation: Some(180),
            spent: 720,
            remaining: 90,
            underestimation: 30,
        })
    );
    // A member of the parent's project does not follow the other project's issue.
    let viewer = member(
        pool,
        &admin,
        "viewer",
        web,
        builtin_role(pool, PredefinedRole::ProjectMember).await,
    )
    .await;
    assert_eq!(
        subtasks_of(pool, &viewer, parent).await,
        Some(Sums {
            estimation: Some(180),
            spent: 120,
            remaining: 90,
            underestimation: 30,
        })
    );
    // Without a subtask there are no sums.
    assert_eq!(subtasks_of(pool, &viewer, child).await, None);

    // The parent's own values stay its own: nothing is written upward.
    assert_eq!(spent_held(pool, parent, spent).await, Some(30));
    assert_eq!(
        held_as(pool, &viewer, parent, estimation).await.1,
        Some("Duration(120)".to_owned())
    );

    // Editing the parent's estimation is an ordinary edit; the sums follow.
    command(pool, &admin, "Estimation 3h", &[parent]).await;
    assert_eq!(
        subtasks_of(pool, &viewer, parent).await,
        Some(Sums {
            estimation: Some(240),
            spent: 120,
            remaining: 150,
            underestimation: 30,
        })
    );
}

/// time_042: the aggregates — remaining counts unresolved issues only and never below zero,
/// underestimation is the spent time beyond the estimation, the actual estimation adds the
/// overrun of an unresolved issue, and an issue without an original estimation counts its
/// current one there.
#[test]
fn time_042_aggregate_definitions() {
    let measured = |estimation, spent, resolved, original| Measured {
        estimation,
        spent,
        resolved,
        original,
    };
    let over = measured(Some(120), 150, false, None);
    let done = measured(Some(240), 60, true, None);
    let unestimated = measured(None, 30, false, None);
    let kept = measured(Some(60), 20, false, Some(90));
    let fresh = measured(Some(60), 20, false, None);

    assert_eq!(
        (
            over.remaining(),
            over.underestimation(),
            over.actual_estimation()
        ),
        (0, 30, Some(150))
    );
    assert_eq!(
        (
            done.remaining(),
            done.underestimation(),
            done.actual_estimation()
        ),
        (0, 0, Some(240))
    );
    assert_eq!(
        (
            unestimated.remaining(),
            unestimated.underestimation(),
            unestimated.actual_estimation()
        ),
        (0, 0, None)
    );
    assert_eq!(
        Totals::of([over, done, unestimated, kept, fresh]),
        Totals {
            estimation: 480,
            actual_estimation: 510,
            original: 510,
            spent: 280,
            remaining: 80,
            underestimation: 30,
        }
    );
}

/// time_043: the five rights, one role each — `time.create` lets its holder read their own
/// entries without `time.read` and edits nothing; `time.create.other` implies `time.create`;
/// `time.update.any` implies `time.read` and `time.update.own`.
#[tokio::test]
async fn time_043_the_five_rights_and_what_each_implies() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let someone = admin.user();
    let mut people = Vec::new();
    for (username, permission, can) in [
        (
            "creator",
            "time.create",
            Abilities {
                log: true,
                ..Abilities::default()
            },
        ),
        (
            "reader",
            "time.read",
            Abilities {
                read: true,
                ..Abilities::default()
            },
        ),
        (
            "editor",
            "time.update.own",
            Abilities {
                edit_own: true,
                ..Abilities::default()
            },
        ),
        (
            "delegator",
            "time.create.other",
            Abilities {
                log: true,
                log_for_others: true,
                ..Abilities::default()
            },
        ),
        (
            "manager",
            "time.update.any",
            Abilities {
                read: true,
                edit_own: true,
                edit_any: true,
                ..Abilities::default()
            },
        ),
    ] {
        let role = roles::create(
            pool,
            &admin,
            NewRole {
                name: permission.to_owned(),
                description: String::new(),
                permissions: vec![permission.to_owned()],
            },
        )
        .await
        .unwrap()
        .role
        .id;
        let person = member(pool, &admin, username, web, role).await;
        assert_eq!(Abilities::of(&person, web), can, "{permission}");
        people.push((permission, person));
    }
    let of = |permission: &str| {
        people
            .iter()
            .find(|(held, _)| *held == permission)
            .unwrap()
            .1
            .clone()
    };
    let (creator, reader, editor, delegator, manager) = (
        of("time.create"),
        of("time.read"),
        of("time.update.own"),
        of("time.create.other"),
        of("time.update.any"),
    );

    // `time.create` alone reads one's own entries and edits nothing — not even one's own.
    assert!(rights::may_read(&creator, web, creator.user()));
    assert!(!rights::may_read(&creator, web, someone));
    assert!(!rights::may_change(&creator, web, creator.user()));
    // `time.read` sees another person's entries and logs nothing.
    assert!(rights::may_read(&reader, web, someone));
    assert!(!rights::may_add(&reader, web, reader.user()));
    // `time.update.own` edits one's own entries and reads nobody else's.
    assert!(rights::may_change(&editor, web, editor.user()));
    assert!(!rights::may_change(&editor, web, someone));
    assert!(!rights::may_read(&editor, web, someone));
    // `time.create.other` implies `time.create`, and edits nothing.
    assert!(rights::may_add(&delegator, web, someone));
    assert!(rights::may_add(&delegator, web, delegator.user()));
    assert!(!rights::may_change(&delegator, web, delegator.user()));
    // `time.update.any` implies `time.read` and `time.update.own`.
    assert!(rights::may_change(&manager, web, someone));
    assert!(rights::may_change(&manager, web, manager.user()));
    assert!(rights::may_read(&manager, web, someone));
}

/// time_044: the built-in roles — the system administrator and a project administrator hold all
/// five rights; a member logs, reads and edits their own entries and has nothing on other
/// people's.
#[tokio::test]
async fn time_044_default_roles_and_the_five_rights() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "WEB").await;
    let all = Abilities {
        log: true,
        log_for_others: true,
        read: true,
        edit_own: true,
        edit_any: true,
    };
    assert_eq!(Abilities::of(&admin, web), all);
    let (lead, teammate) = (
        member(
            pool,
            &admin,
            "lead",
            web,
            builtin_role(pool, PredefinedRole::ProjectAdmin).await,
        )
        .await,
        member(
            pool,
            &admin,
            "teammate",
            web,
            builtin_role(pool, PredefinedRole::ProjectMember).await,
        )
        .await,
    );
    assert_eq!(Abilities::of(&lead, web), all);
    assert_eq!(
        Abilities::of(&teammate, web),
        Abilities {
            log: true,
            read: true,
            edit_own: true,
            ..Abilities::default()
        }
    );
}

// ---- The stream of an issue and its records (plan step 2.4b-1) ----

/// A page of `issue`'s stream as the viewer reads it, newest first.
async fn stream(
    pool: &PgPool,
    viewer: &Access,
    issue: IssueId,
    query: issues::activity::Query,
) -> issues::activity::ActivityPage {
    issues::activity::page(pool, viewer, issue, query)
        .await
        .unwrap()
}

/// The query of «Все»: comments, change records and time entries.
fn every() -> issues::activity::Query {
    issues::activity::Query {
        comments: true,
        changes: true,
        time: true,
        from: None,
        direction: Direction::Older,
        limit: 50,
        around_comment: None,
    }
}

/// The query of «Время»: time entries alone.
fn time_only() -> issues::activity::Query {
    issues::activity::Query {
        comments: false,
        changes: false,
        ..every()
    }
}

/// What the items of a page are, oldest first: a comment, the kind of a record, a time entry.
fn shape(page: &issues::activity::ActivityPage) -> Vec<String> {
    let mut kinds: Vec<String> = page
        .items
        .iter()
        .map(|item| match item {
            issues::activity::Item::Comment { .. } => "comment".to_owned(),
            issues::activity::Item::Change { entry, .. } => entry.kind.clone(),
            issues::activity::Item::Time { .. } => "time".to_owned(),
        })
        .collect();
    kinds.reverse();
    kinds
}

/// The entries the time items of a page show, oldest first.
fn shown(page: &issues::activity::ActivityPage) -> Vec<i64> {
    let mut ids: Vec<i64> = page
        .items
        .iter()
        .filter_map(|item| match item {
            issues::activity::Item::Time { id, .. } => Some(*id),
            _ => None,
        })
        .collect();
    ids.reverse();
    ids
}

/// The history records of an issue, oldest first.
async fn records(pool: &PgPool, issue: IssueId) -> Vec<prostor_store::issue_history::Entry> {
    prostor_store::issue_history::all_of(pool, issue)
        .await
        .unwrap()
}

async fn kinds_of(pool: &PgPool, issue: IssueId) -> Vec<String> {
    records(pool, issue)
        .await
        .into_iter()
        .map(|record| record.kind)
        .collect()
}

/// The issue's version.
async fn version_of_issue(pool: &PgPool, issue: IssueId) -> i64 {
    prostor_store::issues::get(pool, issue)
        .await
        .unwrap()
        .unwrap()
        .version
}

/// A role of these permissions in the project.
async fn role_of(pool: &PgPool, admin: &Access, name: &str, permissions: &[&str]) -> RoleId {
    roles::create(
        pool,
        admin,
        NewRole {
            name: name.to_owned(),
            description: String::new(),
            permissions: permissions.iter().map(|p| (*p).to_owned()).collect(),
        },
    )
    .await
    .unwrap()
    .role
    .id
}

/// HIST-008, TIME-034: time entries are items of «Все» at their place between the comments and
/// the records; the «Время» view holds only them, with what they refer to, and pages of it
/// follow their cursors; time off leaves them out of the other views; the three off is an empty
/// page.
#[tokio::test]
async fn hist_008_time_tab_holds_time_entries_alone() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, _spent) = tracked(pool, &admin, "TAB").await;
    let target = issue(pool, &admin, web).await;
    let say = |text: &str| prostor_service::comments::NewComment {
        text: text.to_owned(),
        ..prostor_service::comments::NewComment::default()
    };
    prostor_service::comments::create(pool, &admin, WEB, target, say("First"))
        .await
        .unwrap();
    let first = log(pool, &admin, target, 30).await;
    prostor_service::comments::create(pool, &admin, WEB, target, say("Second"))
        .await
        .unwrap();
    let second = log(pool, &admin, target, 45).await;
    let third = log(pool, &admin, target, 60).await;

    // «Все»: each entry at its record.
    let page = stream(pool, &admin, target, every()).await;
    assert_eq!(
        shape(&page),
        ["created", "comment", "time", "comment", "time", "time"]
    );
    assert_eq!(shown(&page), [first.id, second.id, third.id]);
    // Each entry stands at its own record, which names it.
    let logged = records(pool, target).await;
    assert!(page.items.iter().all(|item| match item {
        issues::activity::Item::Time { entry, id } => {
            entry.kind == "time_added"
                && logged
                    .iter()
                    .any(|record| record.id == entry.id && record.entry_id == Some(*id))
        }
        _ => true,
    }));
    assert_eq!((page.older, page.newer), (None, None));

    // «Время»: only them, with what they refer to.
    let page = stream(pool, &admin, target, time_only()).await;
    assert_eq!(shape(&page), ["time", "time", "time"]);
    assert_eq!(shown(&page), [first.id, second.id, third.id]);
    assert_eq!(page.time.entries.len(), 3);
    assert!(
        page.time
            .described
            .users
            .iter()
            .any(|user| user.id == admin.user())
    );
    assert_eq!((page.older, page.newer), (None, None));

    // Pages of two follow their cursors.
    let small = issues::activity::Query {
        limit: 2,
        ..time_only()
    };
    let page = stream(pool, &admin, target, small).await;
    assert_eq!(shown(&page), [second.id, third.id]);
    let page = stream(
        pool,
        &admin,
        target,
        issues::activity::Query {
            from: page.older,
            ..small
        },
    )
    .await;
    assert_eq!(shown(&page), [first.id]);
    assert_eq!(page.older, None);

    // Time off: the comments and the records stay, the entries go.
    let page = stream(
        pool,
        &admin,
        target,
        issues::activity::Query {
            time: false,
            ..every()
        },
    )
    .await;
    assert_eq!(shape(&page), ["created", "comment", "comment"]);
    assert!(page.time.entries.is_empty());

    // With time off, the view of records and the view of comments hold no entry — what the
    // web asks for their tabs.
    let records_only = issues::activity::Query {
        comments: false,
        time: false,
        ..every()
    };
    assert_eq!(
        shape(&stream(pool, &admin, target, records_only).await),
        ["created"]
    );
    let comments_only = issues::activity::Query {
        changes: false,
        time: false,
        ..every()
    };
    assert_eq!(
        shape(&stream(pool, &admin, target, comments_only).await),
        ["comment", "comment"]
    );

    // The three off: an empty page.
    let none = issues::activity::Query {
        time: false,
        ..time_only()
    };
    assert!(stream(pool, &admin, target, none).await.items.is_empty());
}

/// TIME-034: the stream shows the entries the viewer reads — a deleted one keeps its place as
/// a placeholder; whoever has no `time.read` sees only their own; an issue the person may not
/// see is not there.
#[tokio::test]
async fn time_034_the_stream_shows_what_the_viewer_reads() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, _spent) = tracked(pool, &admin, "SHOW").await;
    let target = issue(pool, &admin, web).await;
    let reader = member(
        pool,
        &admin,
        "reader",
        web,
        role_of(pool, &admin, "Reader", &["issue.read", "time.read"]).await,
    )
    .await;
    let logger = member(
        pool,
        &admin,
        "logger",
        web,
        role_of(pool, &admin, "Logger", &["issue.read", "time.create"]).await,
    )
    .await;
    let elsewhere = project(pool, &admin, "Elsewhere", "ELS").await;
    let outsider = member(
        pool,
        &admin,
        "outsider",
        elsewhere,
        builtin_role(pool, PredefinedRole::ProjectMember).await,
    )
    .await;

    let theirs = log(pool, &admin, target, 30).await;
    let mine = log(pool, &logger, target, 45).await;
    let gone = log(pool, &admin, target, 60).await;
    entries::delete(pool, &admin, WEB, gone.id).await.unwrap();

    // A deleted entry keeps its place and its time.
    let page = stream(pool, &admin, target, time_only()).await;
    assert_eq!(shown(&page), [theirs.id, mine.id, gone.id]);
    let placeholder = page.time.entries.iter().find(|e| e.id == gone.id).unwrap();
    assert!(placeholder.is_deleted());
    assert_eq!(placeholder.minutes, 60);
    assert_eq!(placeholder.deleted_by, Some(admin.user()));

    // Whoever reads time reads every entry; a logger reads only their own, here and in «Все».
    assert_eq!(
        shown(&stream(pool, &reader, target, time_only()).await),
        [theirs.id, mine.id, gone.id]
    );
    let own = stream(pool, &logger, target, time_only()).await;
    assert_eq!(shown(&own), [mine.id]);
    assert_eq!(own.time.entries.len(), 1);
    assert_eq!(
        shape(&stream(pool, &logger, target, every()).await),
        ["created", "time"]
    );

    // An issue the person may not see is not there.
    let hidden = issues::activity::page(pool, &outsider, target, time_only())
        .await
        .unwrap_err();
    assert!(matches!(hidden, Error::NotFound(_)), "{hidden:?}");
}

/// TIME-032…TIME-034: every change of an entry is one record naming it — logging, the edit
/// with what moved and the description as a flag, the deletion, the restoration; an edit that
/// moves nothing writes none. An entry that changes issue is recorded where it lands and shown
/// from there; the issue it left gets no record and still hears of the change.
#[tokio::test]
async fn time_034_each_change_of_an_entry_is_one_record() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, _spent) = tracked(pool, &admin, "REC").await;
    let target = issue(pool, &admin, web).await;
    let other = issue(pool, &admin, web).await;

    // Logging: the entry is the record; the issue is marked changed.
    let before = version_of_issue(pool, target).await;
    let mine = log(pool, &admin, target, 30).await;
    assert_eq!(kinds_of(pool, target).await, ["created", "time_added"]);
    let added = records(pool, target).await.remove(1);
    assert_eq!(added.entry_id, Some(mine.id));
    assert_eq!(
        (added.removed, added.added, added.silent),
        (None, None, false)
    );
    assert_eq!(
        (added.author_id, added.origin.as_str()),
        (admin.user(), "web")
    );
    assert!(
        version_of_issue(pool, target).await > before,
        "the issue is marked changed"
    );

    // An edit that moves nothing writes no record.
    let current = entries::get(pool, &admin, mine.id).await.unwrap().entry;
    entries::update(
        pool,
        &admin,
        WEB,
        mine.id,
        EntryPatch {
            minutes: Some(30),
            version: current.version,
            ..EntryPatch::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(kinds_of(pool, target).await, ["created", "time_added"]);

    // The edit keeps what moved: the date and the minutes; the description is a flag.
    let current = entries::get(pool, &admin, mine.id).await.unwrap().entry;
    entries::update(
        pool,
        &admin,
        WEB,
        mine.id,
        EntryPatch {
            minutes: Some(45),
            date: Some(november(4)),
            description: Some(Some("Did this".to_owned())),
            version: current.version,
            ..EntryPatch::default()
        },
    )
    .await
    .unwrap();
    let edited = records(pool, target).await.remove(2);
    assert_eq!(
        (edited.kind.as_str(), edited.entry_id),
        ("time_edited", Some(mine.id))
    );
    assert_eq!(
        edited.removed,
        Some(json!({ "date": "2026-11-03", "minutes": 30, "description": true }))
    );
    assert_eq!(
        edited.added,
        Some(json!({ "date": "2026-11-04", "minutes": 45, "description": true }))
    );
    assert_eq!((edited.field_id, edited.comment_id), (None, None));
    assert_eq!(
        (edited.author_id, edited.origin.as_str(), edited.silent),
        (admin.user(), "web", false)
    );

    // Deleting and restoring: one record each, the same entry.
    entries::delete(pool, &admin, WEB, mine.id).await.unwrap();
    entries::restore(pool, &admin, WEB, mine.id).await.unwrap();
    let all = records(pool, target).await;
    assert_eq!(
        all.iter().map(|r| r.kind.as_str()).collect::<Vec<_>>(),
        [
            "created",
            "time_added",
            "time_edited",
            "time_deleted",
            "time_restored"
        ]
    );
    assert!(all[1..].iter().all(|r| r.entry_id == Some(mine.id)));

    // Another issue: the edit and a record of arrival where the entry lands.
    let current = entries::get(pool, &admin, mine.id).await.unwrap().entry;
    let left_before = version_of_issue(pool, target).await;
    entries::update(
        pool,
        &admin,
        WEB,
        mine.id,
        EntryPatch {
            issue: Some(other),
            minutes: Some(60),
            version: current.version,
            ..EntryPatch::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        kinds_of(pool, target).await.len(),
        5,
        "no record where it left"
    );
    assert!(
        version_of_issue(pool, target).await > left_before,
        "the issue it left hears of the change"
    );
    let moved = records(pool, other).await;
    assert_eq!(
        moved.iter().map(|r| r.kind.as_str()).collect::<Vec<_>>(),
        ["created", "time_edited", "time_added"]
    );
    assert_eq!(moved[1].entry_id, Some(mine.id));
    assert_eq!(moved[1].removed, Some(json!({ "minutes": 45 })));
    assert_eq!(moved[1].added, Some(json!({ "minutes": 60 })));
    assert!(shown(&stream(pool, &admin, target, time_only()).await).is_empty());
    assert_eq!(
        shown(&stream(pool, &admin, other, time_only()).await),
        [mine.id]
    );
}

/// TIME-011, TIME-034: the opening balance reaches the stream as a silent record of the system;
/// the conversion leaves the issue itself alone.
#[tokio::test]
async fn time_034_the_opening_balance_is_a_silent_item() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let web = project(pool, &admin, "Web", "BAL").await;
    let effort = new_field(pool, &admin, web, "Effort", FieldKind::Duration).await;
    let a = issue(pool, &admin, web).await;
    let b = issue(pool, &admin, web).await;
    command(pool, &admin, "effort 1d", &[a]).await;
    let view = tracking::set(
        pool,
        &admin,
        web,
        on(None, effort),
        version(pool, &admin, web).await,
    )
    .await
    .unwrap();
    let before = version_of_issue(pool, a).await;

    run_conversion(pool, view.setup_job.unwrap().id).await;

    let page = stream(pool, &admin, a, time_only()).await;
    assert_eq!(shape(&page), ["time"]);
    let [balance] = page.time.entries.as_slice() else {
        panic!("one balance entry, {:?}", page.time.entries);
    };
    assert!(balance.is_balance());
    assert_eq!(balance.origin, "system");
    assert_eq!(balance.author_id, admin.user());
    // One record, after the command that set the field; silent, of the system.
    let record = records(pool, a).await;
    let logged: Vec<_> = record.iter().filter(|r| r.kind == "time_added").collect();
    assert_eq!(logged.len(), 1);
    assert!(record[0].kind == "created" && record[1].kind == "field");
    assert_eq!(
        (
            logged[0].entry_id,
            logged[0].silent,
            logged[0].origin.as_str(),
            logged[0].author_id
        ),
        (Some(balance.id), true, "system", admin.user())
    );
    // The issue itself does not move.
    assert_eq!(version_of_issue(pool, a).await, before);
    // An issue without a value got no entry.
    assert!(stream(pool, &admin, b, time_only()).await.items.is_empty());
}

/// The issues a query answers, sorted.
async fn found(pool: &PgPool, viewer: &Access, text: &str) -> Vec<IssueId> {
    let page = prostor_service::search::search(
        pool,
        viewer,
        prostor_service::search::SearchInput {
            text: text.to_owned(),
            limit: 50,
            ..prostor_service::search::SearchInput::default()
        },
    )
    .await
    .unwrap();
    let mut ids: Vec<IssueId> = page
        .issues
        .issues
        .iter()
        .map(|view| view.issue.id)
        .collect();
    ids.sort_unstable();
    ids
}

/// The readable ID of an issue.
async fn readable(pool: &PgPool, project: ProjectId, issue: IssueId) -> String {
    let issue = prostor_store::issues::get(pool, issue)
        .await
        .unwrap()
        .unwrap();
    let project = prostor_store::projects::get(pool, project)
        .await
        .unwrap()
        .unwrap();
    prostor_domain::issues::readable_id(&project.key, issue.number.unwrap())
}

/// TIME-034: «упомянута в:» counts what the descriptions of the entries the viewer may read
/// name — a deleted entry's no more; and the re-rendering job brings entry descriptions to the
/// current rules too.
#[tokio::test]
async fn time_034_entry_mentions_are_back_links_and_are_rendered_again() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, _spent) = tracked(pool, &admin, "LNK").await;
    let source = issue(pool, &admin, web).await;
    let target = issue(pool, &admin, web).await;
    let other = issue(pool, &admin, web).await;
    let third = issue(pool, &admin, web).await;
    let logger = member(
        pool,
        &admin,
        "logger",
        web,
        role_of(pool, &admin, "Logger", &["issue.read", "time.create"]).await,
    )
    .await;
    let (source_key, target_key, other_key, third_key) = (
        readable(pool, web, source).await,
        readable(pool, web, target).await,
        readable(pool, web, other).await,
        readable(pool, web, third).await,
    );
    let saying = |text: &str, author: prostor_domain::UserId| NewEntry {
        description: Some(text.to_owned()),
        ..record(30, author)
    };
    let mine = entries::add(
        pool,
        &admin,
        WEB,
        source,
        vec![saying(&format!("See {target_key}"), admin.user())],
    )
    .await
    .unwrap();
    let theirs = entries::add(
        pool,
        &logger,
        WEB,
        source,
        vec![saying(&format!("See {other_key}"), logger.user())],
    )
    .await
    .unwrap();
    let gone = entries::add(
        pool,
        &admin,
        WEB,
        source,
        vec![saying(&format!("See {third_key}"), admin.user())],
    )
    .await
    .unwrap();
    entries::delete(pool, &admin, WEB, gone.entries[0].id)
        .await
        .unwrap();

    // `mentioned-in: X` answers the issues X's texts name. The entries of `source` count
    // beside its description and comments — a deleted entry's no more.
    assert_eq!(
        found(pool, &admin, &format!("mentioned-in: {source_key}")).await,
        [target, other]
    );

    // A logger reads only their own entries; an issue whose texts name nothing answers none.
    assert_eq!(
        found(pool, &logger, &format!("mentioned-in: {source_key}")).await,
        [other]
    );
    assert!(
        found(pool, &admin, &format!("mentioned-in: {third_key}"))
            .await
            .is_empty()
    );

    // The job renders entry descriptions with the current rules.
    sqlx::query("update time_entries set render_version = 0, html = ''")
        .execute(pool)
        .await
        .unwrap();
    prostor_service::text::run_render(
        pool,
        prostor_service::text::RenderJob {
            version: prostor_markup::RENDER_VERSION,
        },
    )
    .await
    .unwrap();
    let rendered = entries::get(pool, &admin, mine.entries[0].id)
        .await
        .unwrap()
        .entry;
    assert_eq!(rendered.render_version, prostor_markup::RENDER_VERSION);
    assert!(rendered.html.contains(&target_key), "{}", rendered.html);
    assert_eq!(rendered.issue_tokens, [target_key]);
    let untouched = entries::get(pool, &admin, theirs.entries[0].id)
        .await
        .unwrap()
        .entry;
    assert_eq!(untouched.issue_tokens, [other_key]);
}

// ---- The `log` command (step 2.4 plan §11) and the listing across issues (§10.4) ----

/// Applies a command without a comment; its answer as it came.
async fn applied(
    pool: &PgPool,
    actor: &Access,
    text: &str,
    issues: &[IssueId],
) -> commands::ApplyAnswer {
    commands::apply(
        pool,
        actor,
        WEB,
        &ApplyInput {
            text: text.to_owned(),
            issues: issues.to_vec(),
            ..ApplyInput::default()
        },
    )
    .await
    .unwrap()
}

/// The id of a value of the built-in work type, as the project offers it.
async fn work_type_value(pool: &PgPool, admin: &Access, of: ProjectId, name: &str) -> i64 {
    settings(pool, admin, of)
        .await
        .lists
        .iter()
        .find(|list| {
            list.attribute.builtin.as_deref() == Some(prostor_domain::time::attributes::WORK_TYPE)
        })
        .unwrap()
        .values
        .iter()
        .find(|value| value.name == name)
        .unwrap()
        .id
}

/// Logs one entry through the service and answers it.
async fn logged_at(
    pool: &PgPool,
    actor: &Access,
    on: IssueId,
    date: Date,
    minutes: i32,
    r#type: Option<i64>,
) -> Entry {
    let mut many = entries::add(
        pool,
        actor,
        WEB,
        on,
        vec![NewEntry {
            date,
            minutes,
            r#type,
            attributes: Vec::new(),
            author: actor.user(),
            description: None,
        }],
    )
    .await
    .unwrap();
    many.entries.remove(0)
}

/// The entries the listing across issues answers, by id.
async fn listed(pool: &PgPool, viewer: &Access, across: &entries::Across) -> Vec<i64> {
    entries::across(pool, viewer, across, None, 100)
        .await
        .unwrap()
        .entries
        .iter()
        .map(|entry| entry.id)
        .collect()
}

/// One plan problem: its code, with no params.
fn plain(code: CommandCode) -> Vec<(CommandCode, std::collections::BTreeMap<String, String>)> {
    vec![(code, Default::default())]
}

/// The plan problems of an answer: each code with its params.
fn codes(
    answer: &commands::ApplyAnswer,
) -> Vec<(CommandCode, std::collections::BTreeMap<String, String>)> {
    answer
        .plan
        .problems
        .iter()
        .map(|problem| (problem.code, problem.params.clone()))
        .collect()
}

/// time_036, cmd_018: the `log` command writes one entry by the actor — duration, type, date,
/// description — and the line's comment beside it, in one change.
#[tokio::test]
async fn time_036_the_log_command_writes_an_entry_and_takes_a_comment() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, spent) = tracked(pool, &admin, "LOG").await;
    let target = issue(pool, &admin, web).await;
    let development = work_type_value(pool, &admin, web, "Development").await;

    let answer = commands::apply(
        pool,
        &admin,
        WEB,
        &ApplyInput {
            text:
                "Записать 1h 30м тип: Development дата: 2026-11-03 \"исправил кольцо\" комментарий"
                    .to_owned(),
            issues: vec![target],
            comment: Some("Logged by command".to_owned()),
            ..ApplyInput::default()
        },
    )
    .await
    .unwrap();
    assert!(
        answer.plan.problems.is_empty(),
        "{:?}",
        answer.plan.problems
    );
    assert!(answer.issues[0].ok, "{:?}", answer.issues[0].problem);
    // What the preview shows, in the line's order.
    let shown: Vec<Vec<String>> = answer
        .plan
        .operations
        .iter()
        .map(|planned| planned.names.clone())
        .collect();
    assert_eq!(
        shown,
        [
            [
                "1h 30м".to_owned(),
                "Development".to_owned(),
                "2026-11-03".to_owned(),
                "исправил кольцо".to_owned()
            ]
            .to_vec(),
            Vec::new()
        ]
    );
    let logged = read_entries(pool, &admin, target).await;
    assert_eq!(logged.len(), 1);
    let entry = &logged[0];
    assert_eq!(
        (
            entry.minutes,
            entry.date,
            entry.type_id,
            entry.description.as_deref(),
            entry.author_id,
            entry.creator_id
        ),
        (
            90,
            november(3),
            Some(development),
            Some("исправил кольцо"),
            admin.user(),
            admin.user()
        )
    );
    assert_eq!(spent_held(pool, target, spent).await, Some(90));
    // One change: the comment, then the entry's record (TIME-034); the mirror writes none. The
    // stream holds the issue's creation record besides.
    let page = issues::activity::page(pool, &admin, target, every())
        .await
        .unwrap();
    let mut kinds = shape(&page);
    kinds.sort_unstable();
    assert_eq!(kinds, ["comment", "created", "time"]);
    let page = issues::activity::page(pool, &admin, target, time_only())
        .await
        .unwrap();
    assert!(matches!(
        &page.items[0],
        issues::activity::Item::Time { id, .. } if *id == logged[0].id
    ));
}

/// cmd_018: the same entry on every issue of one request — fifty, the most one takes — and
/// through the bulk job over the project.
#[tokio::test]
async fn cmd_018_the_log_command_over_fifty_issues_and_through_the_bulk_job() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, _) = tracked(pool, &admin, "LOG").await;
    let mut issues: Vec<IssueId> = Vec::new();
    for _ in 0..50 {
        issues.push(issue(pool, &admin, web).await);
    }

    // One request over the fifty issues the most one takes.
    let answer = applied(pool, &admin, "Записать 1h", &issues).await;
    assert!(
        answer.plan.problems.is_empty(),
        "{:?}",
        answer.plan.problems
    );
    assert_eq!(answer.issues.len(), 50);
    assert!(answer.issues.iter().all(|outcome| outcome.ok));
    for target in &issues {
        assert_eq!(
            read_entries(pool, &admin, *target)
                .await
                .iter()
                .map(|entry| entry.minutes)
                .collect::<Vec<_>>(),
            [60]
        );
    }
    // A fifty-first is too many for one request.
    let mut fifty_one = issues.clone();
    fifty_one.push(issue(pool, &admin, web).await);
    assert!(matches!(
        commands::apply(
            pool,
            &admin,
            WEB,
            &ApplyInput {
                text: "log 1h".to_owned(),
                issues: fifty_one.clone(),
                ..ApplyInput::default()
            }
        )
        .await,
        Err(Error::Invalid(_))
    ));

    // The bulk job walks the project's issues: the same entry on each, the fifty-first too.
    let mut handlers = Handlers::new();
    handlers.add::<commands::bulk::BulkWork, _, _>({
        let pool = PgPool::clone(pool);
        move |context, job| {
            let pool = pool.clone();
            async move { commands::bulk::run(&pool, &context, job).await }
        }
    });
    let runner = Runner::start(
        PgPool::clone(pool),
        handlers,
        RunnerConfig {
            workers: 1,
            poll_interval: Duration::from_millis(20),
            ..RunnerConfig::default()
        },
        None,
    );
    let queued = commands::bulk::enqueue(
        pool,
        &admin,
        commands::bulk::BulkWork {
            actor: admin.user(),
            text: "Записать 30м".to_owned(),
            query: String::new(),
            project: Some(web),
            hide_resolved: false,
            time_zone: None,
            comment: None,
            comment_visibility: None,
            silent: false,
            create_missing: false,
            run_as: None,
            action_input: None,
        },
    )
    .await
    .unwrap();
    let mut done = None;
    for _ in 0..800 {
        if let Some(job) = prostor_store::jobs::get(pool, queued.id).await.unwrap()
            && job.state.is_final()
        {
            done = Some(job);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    runner.shutdown().await;
    let job = done.expect("the bulk job never finished");
    assert_eq!(job.state, JobState::Finished, "{:?}", job.last_error);
    let progress = commands::bulk::progress(pool, &admin, queued.id)
        .await
        .unwrap();
    assert_eq!(
        (progress.state.as_str(), progress.done, progress.failed),
        ("finished", 51, 0)
    );
    for (n, target) in fifty_one.iter().enumerate() {
        let mut minutes: Vec<i32> = read_entries(pool, &admin, *target)
            .await
            .iter()
            .map(|entry| entry.minutes)
            .collect();
        minutes.sort_unstable();
        let expected: Vec<i32> = if n < 50 { vec![30, 60] } else { vec![30] };
        assert_eq!(minutes, expected, "{target}");
    }
}

/// cmd_018: the refusals before anything runs — no `time.create`, tracking off everywhere, a
/// duration that is not one, a type nobody offers, a spent field — and the one per issue where
/// only some targets track.
#[tokio::test]
async fn cmd_018_the_log_command_refuses_before_it_writes() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, spent) = tracked(pool, &admin, "LOG").await;
    let plain_project = project(pool, &admin, "Plain", "PLN").await;
    let target = issue(pool, &admin, web).await;
    let untracked = issue(pool, &admin, plain_project).await;
    let reader_role = roles::create(
        pool,
        &admin,
        NewRole {
            name: "Reader".to_owned(),
            description: String::new(),
            permissions: vec!["issue.read".to_owned()],
        },
    )
    .await
    .unwrap()
    .role
    .id;
    let reader = member(pool, &admin, "reader", web, reader_role).await;

    // The right the command needs is `time.create`, not `issue.update`.
    let refused = applied(pool, &reader, "log 1h", &[target]).await;
    assert_eq!(refused.plan.problems.len(), 1);
    assert_eq!(
        (
            refused.plan.problems[0].code,
            refused.plan.problems[0]
                .params
                .get("permission")
                .map(String::as_str)
        ),
        (CommandCode::CmdNoPermission, Some("time.create"))
    );
    assert!(refused.issues.iter().all(|outcome| !outcome.ok));

    // Tracking off in every target's project: a plan problem naming the projects.
    let refused = applied(pool, &admin, "log 1h", &[untracked]).await;
    assert_eq!(
        refused.plan.problems.len(),
        1,
        "{:?}",
        refused.plan.problems
    );
    assert_eq!(refused.plan.problems[0].code, CommandCode::CmdWrongKind);
    assert_eq!(
        (
            refused.plan.problems[0]
                .params
                .get("tracking")
                .map(String::as_str),
            refused.plan.problems[0]
                .params
                .get("projects")
                .map(String::as_str)
        ),
        (Some("off"), Some("Plain"))
    );

    // Only some targets track: the plan stands, and those issues fail on their own.
    let answer = applied(pool, &admin, "log 1h", &[target, untracked]).await;
    assert!(
        answer.plan.problems.is_empty(),
        "{:?}",
        answer.plan.problems
    );
    assert_eq!(
        answer
            .issues
            .iter()
            .map(|outcome| outcome.ok)
            .collect::<Vec<_>>(),
        [true, false]
    );
    assert_eq!(
        answer.issues[1]
            .problem
            .as_ref()
            .map(|problem| problem.code),
        Some(CommandCode::CmdWrongKind)
    );
    assert!(
        answer.issues[1]
            .problem
            .as_ref()
            .unwrap()
            .detail
            .contains("Plain")
    );
    assert_eq!(read_entries(pool, &admin, target).await.len(), 1);
    assert!(read_entries(pool, &admin, untracked).await.is_empty());

    // A duration that is missing or reads as none.
    for text in ["log", "log type: Development", "log 1h 30h", "log 90 fix"] {
        assert_eq!(
            codes(&applied(pool, &admin, text, &[target]).await),
            plain(CommandCode::CmdTimeDuration),
            "{text}"
        );
    }
    // A type nobody offers: no quick fix makes one.
    let refused = applied(pool, &admin, "log 1h type: Telepathy", &[target]).await;
    assert_eq!(refused.plan.problems.len(), 1);
    assert_eq!(refused.plan.problems[0].code, CommandCode::CmdUnknownValue);
    assert_eq!(
        refused.plan.problems[0]
            .params
            .get("field")
            .map(String::as_str),
        Some("Work type")
    );
    assert!(refused.plan.problems[0].quick_fix.is_none());
    // A date that is not one.
    assert_eq!(
        codes(&applied(pool, &admin, "log 1h date: soon", &[target]).await),
        plain(CommandCode::CmdWrongKind)
    );
    // A spent field is computed: the command says so, naming the field.
    let refused = applied(pool, &admin, "spent 2h", &[target]).await;
    assert_eq!(refused.plan.problems.len(), 1);
    assert_eq!(refused.plan.problems[0].code, CommandCode::CmdComputedField);
    assert_eq!(
        refused.plan.problems[0]
            .params
            .get("field")
            .map(String::as_str),
        Some("Spent")
    );
    assert_eq!(spent_held(pool, target, spent).await, Some(60));
}

/// cmd_018: `тип: нет` is a type said on purpose, and a relative date is read with the clock.
#[tokio::test]
async fn cmd_018_the_log_command_reads_a_relative_date_and_the_type_none() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, spent) = tracked(pool, &admin, "LOG").await;
    let target = issue(pool, &admin, web).await;
    // The instance is set up in UTC; yesterday on either side of the call, so that a midnight
    // in between cannot fail the test.
    let before = OffsetDateTime::now_utc().date() - time::Duration::days(1);
    let answer = applied(pool, &admin, "log 45m тип: нет дата: вчера", &[target]).await;
    let after = OffsetDateTime::now_utc().date() - time::Duration::days(1);
    assert!(
        answer.plan.problems.is_empty(),
        "{:?}",
        answer.plan.problems
    );
    assert!(answer.issues[0].ok);
    let logged = read_entries(pool, &admin, target).await;
    assert_eq!(logged.len(), 1);
    assert_eq!((logged[0].minutes, logged[0].type_id), (45, None));
    assert!(
        logged[0].date == before || logged[0].date == after,
        "{:?}",
        logged[0].date
    );
    assert_eq!(spent_held(pool, target, spent).await, Some(45));
}

/// time_038: the listing across issues — by a query, a period, authors, types with `none`, the
/// values of a list and a project — newest first by the day, a page after a page; a person
/// without `time.read` sees their own entries alone.
#[tokio::test]
async fn time_038_the_entries_across_issues() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let admin = admin(pool).await;
    let (web, _) = tracked(pool, &admin, "LST").await;
    let (other, _) = tracked_as(pool, &admin, "OTH", "Spent there").await;
    let logger_role = roles::create(
        pool,
        &admin,
        NewRole {
            name: "Logger".to_owned(),
            description: String::new(),
            permissions: vec!["issue.read".to_owned(), "time.create".to_owned()],
        },
    )
    .await
    .unwrap()
    .role
    .id;
    let team = member(pool, &admin, "team", web, logger_role).await;
    let first = issue(pool, &admin, web).await;
    let second = issue(pool, &admin, web).await;
    let far = issue(pool, &admin, other).await;
    let development = work_type_value(pool, &admin, web, "Development").await;
    let documentation = work_type_value(pool, &admin, web, "Documentation").await;
    let billable = attributes::create(
        pool,
        &admin,
        "Billable",
        vec![value("No", 0), value("Yes", 1)],
    )
    .await
    .unwrap();
    let (list, yes) = (billable.attribute.id, billable.values[1].id);
    project::set_attributes(pool, &admin, web, vec![list], vec![])
        .await
        .unwrap();

    let first_entry = logged_at(pool, &admin, first, november(3), 60, Some(development)).await;
    let second_entry = logged_at(pool, &team, second, november(5), 30, None).await;
    let far_entry = logged_at(pool, &admin, far, november(7), 45, None).await;
    let early = logged_at(pool, &team, first, november(1), 15, Some(documentation)).await;
    hold(pool, early.id, list, yes).await;
    // The same day as another entry: the later one first.
    let later = logged_at(pool, &admin, far, november(7), 5, None).await;
    // A deleted entry is left out.
    let gone = logged_at(pool, &admin, second, november(9), 20, None).await;
    entries::delete(pool, &admin, WEB, gone.id).await.unwrap();

    let everything = entries::Across::default();
    assert_eq!(
        listed(pool, &admin, &everything).await,
        vec![
            later.id,
            far_entry.id,
            second_entry.id,
            first_entry.id,
            early.id
        ]
    );
    fn with(set: impl FnOnce(&mut entries::Across)) -> entries::Across {
        let mut across = entries::Across::default();
        set(&mut across);
        across
    }
    assert_eq!(
        listed(
            pool,
            &admin,
            &with(|across| across.query = Some("project: LST".to_owned()))
        )
        .await,
        vec![second_entry.id, first_entry.id, early.id]
    );
    assert_eq!(
        listed(
            pool,
            &admin,
            &with(|across| {
                across.from = Some(november(3));
                across.to = Some(november(5));
            })
        )
        .await,
        vec![second_entry.id, first_entry.id]
    );
    assert_eq!(
        listed(
            pool,
            &admin,
            &with(|across| across.authors = vec![team.user()])
        )
        .await,
        vec![second_entry.id, early.id]
    );
    assert_eq!(
        listed(
            pool,
            &admin,
            &with(|across| across.types = entries::Types {
                none: true,
                ids: Vec::new()
            })
        )
        .await,
        vec![later.id, far_entry.id, second_entry.id]
    );
    assert_eq!(
        listed(
            pool,
            &admin,
            &with(|across| across.types = entries::Types {
                none: false,
                ids: vec![development]
            })
        )
        .await,
        vec![first_entry.id]
    );
    assert_eq!(
        listed(
            pool,
            &admin,
            &with(|across| across.types = entries::Types {
                none: true,
                ids: vec![documentation]
            })
        )
        .await,
        // Every entry without a type, and the one of the documentation type.
        vec![later.id, far_entry.id, second_entry.id, early.id]
    );
    assert_eq!(
        listed(
            pool,
            &admin,
            &with(|across| across.attributes = vec![(list, yes)])
        )
        .await,
        vec![early.id]
    );
    assert_eq!(
        listed(pool, &admin, &with(|across| across.project = Some(web))).await,
        vec![second_entry.id, first_entry.id, early.id]
    );
    // A period that ends before it begins.
    let backwards = with(|across| {
        across.from = Some(november(5));
        across.to = Some(november(3));
    });
    assert!(matches!(
        entries::across(pool, &admin, &backwards, None, 10).await,
        Err(Error::Invalid(_))
    ));

    // A page of two, then the rest after the day and the id of the last entry. The service
    // answers one row more than the limit when more follow — the row that tells of the next
    // page, which the HTTP page cuts, as with the entries of one issue.
    let page = entries::across(pool, &admin, &everything, None, 2)
        .await
        .unwrap();
    let ids: Vec<i64> = page.entries.iter().map(|entry| entry.id).collect();
    assert_eq!(ids, vec![later.id, far_entry.id, second_entry.id]);
    let after = (page.entries[1].date, page.entries[1].id);
    let page = entries::across(pool, &admin, &everything, Some(after), 2)
        .await
        .unwrap();
    let ids: Vec<i64> = page.entries.iter().map(|entry| entry.id).collect();
    assert_eq!(ids, vec![second_entry.id, first_entry.id, early.id]);
    // The day of the other entry of the far issue is past: the cursor's day and id both count.
    // Two are left, so no row more.
    let after = (page.entries[0].date, page.entries[0].id);
    let page = entries::across(pool, &admin, &everything, Some(after), 2)
        .await
        .unwrap();
    let ids: Vec<i64> = page.entries.iter().map(|entry| entry.id).collect();
    assert_eq!(ids, vec![first_entry.id, early.id]);

    // Without `time.read` a person sees their own entries alone, and nothing of a project they
    // hold no role in.
    assert_eq!(
        listed(pool, &team, &everything).await,
        vec![second_entry.id, early.id]
    );
    let stranger = member(
        pool,
        &admin,
        "stranger",
        other,
        builtin_role(pool, PredefinedRole::ProjectMember).await,
    )
    .await;
    let seen = listed(pool, &stranger, &everything).await;
    assert!(
        seen.iter()
            .all(|id| *id != first_entry.id && *id != second_entry.id && *id != early.id)
    );
}
