//! Validation on save and the rule-log capture (AUT-014, AUT-013, AUT-115's server half,
//! step 2.3a-2): saving a module compiles the set — problems ride the answer and block
//! activation; a helper's save is what its importers compile against; console output and
//! compile errors land in the rule log, never in any browser console. The sandbox itself has
//! its own unit tests in `crates/script`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use prostor_domain::access::Access;
use prostor_domain::access::role::PredefinedRole;
use prostor_domain::automation::ModuleKind;
use prostor_domain::projects::Template;
use prostor_domain::settings::Language;
use prostor_domain::{IssueId, ProjectId};
use prostor_query::command::CommandCode;
use prostor_service::Error;
use prostor_service::Passwords;
use prostor_service::access;
use prostor_service::automation::{self as aut};
use prostor_service::commands;
use prostor_service::projects::{self, NewProjectInput};
use prostor_service::roles;
use prostor_service::setup::{self, Setup};
use prostor_service::users::{self, NewAccount};
use prostor_store::PgPool;
use prostor_store::access::Holder;
use prostor_store::sessions::Origin as SessionOrigin;
use prostor_testkit::TestDb;
use std::time::Duration;
use time::OffsetDateTime;
use time::macros::datetime;

const T0: time::OffsetDateTime = datetime!(2026-11-05 09:00 UTC);

fn passwords() -> Passwords {
    Passwords::new(4)
}

async fn set_up(pool: &PgPool) -> prostor_service::auth::SignedIn {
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
    .unwrap()
}

async fn admin(pool: &PgPool) -> Access {
    let signed_in = set_up(pool).await;
    access::load(pool, signed_in.user.id).await.unwrap()
}

async fn project(pool: &PgPool, actor: &Access, key: &str) -> ProjectId {
    projects::create(
        pool,
        actor,
        NewProjectInput {
            template: Template::Blank,
            name: key.to_owned(),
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

/// A set with one on-change module, broken or whole.
async fn set_with_module(
    pool: &PgPool,
    actor: &Access,
    machine_name: &str,
    text: &str,
) -> aut::SetView {
    let set = aut::create(pool, actor.user(), actor, machine_name, "Watch")
        .await
        .unwrap();
    aut::put_module(
        pool,
        actor.user(),
        actor,
        set.row.id,
        "watch",
        ModuleKind::OnChange,
        text,
    )
    .await
    .unwrap()
}

const WHOLE: &str = "import { onChange } from 'prostor';
console.log('the rule compiled');
export default onChange({
  title: 'Watches everything',
  run(ctx) {},
});
";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_014_a_syntax_error_blocks_activation_until_it_is_fixed() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "SYN").await;

    let broken = "import { onChange } from 'prostor';\nexport default onChange({\n  title: 'Broken',,\n  run(ctx) {},\n});\n";
    let view = set_with_module(pool, &actor, "syntax-check", broken).await;
    assert!(
        view.outcome
            .problems
            .iter()
            .any(|problem| problem.module == "watch" && problem.line.is_some()),
        "the problems ride the answer, with their lines: {:?}",
        view.outcome.problems
    );

    // The set cannot be attached while any problem stands (AUT-014).
    let refused = aut::attach(pool, actor.user(), &actor, view.row.id, project).await;
    assert!(matches!(refused, Err(Error::Refused(_))), "{refused:?}");

    // A fixed module clears the problems and the attach goes through.
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        view.row.id,
        "watch",
        ModuleKind::OnChange,
        WHOLE,
    )
    .await
    .unwrap();
    aut::attach(pool, actor.user(), &actor, view.row.id, project)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_014_saving_a_helper_reloads_its_importers_at_once() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;

    let set = aut::create(pool, actor.user(), &actor, "helper-reload", "Helpers")
        .await
        .unwrap();
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        "words",
        ModuleKind::Helper,
        "export const word = 'draft';\n",
    )
    .await
    .unwrap();
    let importer = "import { word } from './words';
import { onChange } from 'prostor';
export default onChange({ title: 'Uses the helper', run(ctx) { console.log(word); } });
";
    let view = aut::put_module(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        "uses-words",
        ModuleKind::OnChange,
        importer,
    )
    .await
    .unwrap();
    assert!(view.outcome.is_clean(), "{:?}", view.outcome.problems);

    // The helper breaks: the importer's compile reports it without the importer being saved
    // (AUT-013 — the whole set is one snapshot).
    let view = aut::put_module(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        "words",
        ModuleKind::Helper,
        "export const word = ;\n",
    )
    .await
    .unwrap();
    assert!(
        view.outcome
            .problems
            .iter()
            .any(|problem| problem.module == "words")
    );
    assert!(
        view.outcome
            .problems
            .iter()
            .any(|problem| problem.module == "uses-words"),
        "the broken import reaches the importer: {:?}",
        view.outcome.problems
    );

    // And the helper heals the same way.
    let view = aut::put_module(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        "words",
        ModuleKind::Helper,
        "export const word = 'final';\n",
    )
    .await
    .unwrap();
    assert!(view.outcome.is_clean(), "{:?}", view.outcome.problems);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_014_command_words_are_unique_instance_wide() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;

    let action = "import { action } from 'prostor';
export default action({ title: 'Marks verified', command: 'verify', run(ctx) {} });
";
    set_with_module(pool, &actor, "first-verifier", action).await;

    let clone = "import { action } from 'prostor';
export default action({ title: 'Also verifies', command: 'verify', run(ctx) {} });
";
    let view = set_with_module(pool, &actor, "second-verifier", clone).await;
    assert!(
        view.outcome
            .problems
            .iter()
            .any(|problem| problem.message.contains("already used")),
        "{:?}",
        view.outcome.problems
    );

    // Another word is free.
    let other = action.replace("'verify'", "'confirm'");
    let view = aut::put_module(
        pool,
        actor.user(),
        &actor,
        view.row.id,
        "watch",
        ModuleKind::Action,
        &other,
    )
    .await
    .unwrap();
    assert!(view.outcome.is_clean(), "{:?}", view.outcome.problems);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_014_enabling_a_module_that_does_not_compile_is_refused() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "TOG").await;

    let set = aut::create(pool, actor.user(), &actor, "toggle-check", "Toggle")
        .await
        .unwrap();
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        "whole",
        ModuleKind::OnChange,
        WHOLE,
    )
    .await
    .unwrap();
    let broken = "import { onChange } from 'prostor';\nexport default onChange({ title: 'Broken', run(ctx) { missing( }, });\n";
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        "broken",
        ModuleKind::OnChange,
        broken,
    )
    .await
    .unwrap();
    // The set does not compile as a whole, so the attach is refused…
    let refused = aut::attach(pool, actor.user(), &actor, set.row.id, project).await;
    assert!(matches!(refused, Err(Error::Refused(_))));

    // …and even with the set attached through a clean sibling, the broken module stays off.
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        "broken",
        ModuleKind::OnChange,
        WHOLE,
    )
    .await
    .unwrap();
    aut::attach(pool, actor.user(), &actor, set.row.id, project)
        .await
        .unwrap();
    aut::patch_project(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        project,
        Some(("broken", false)),
        None,
    )
    .await
    .unwrap();
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        "broken",
        ModuleKind::OnChange,
        broken,
    )
    .await
    .unwrap();
    let refused = aut::patch_project(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        project,
        Some(("broken", true)),
        None,
    )
    .await;
    assert!(matches!(refused, Err(Error::Refused(_))), "{refused:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_115_console_output_and_compile_errors_land_in_the_rule_log() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;

    let view = set_with_module(pool, &actor, "console-check", WHOLE).await;
    let log = aut::log(pool, &actor, view.row.id, None, 100)
        .await
        .unwrap();
    assert!(
        log.iter()
            .any(|row| row.level == "info" && row.message.contains("the rule compiled")),
        "{log:?}"
    );

    // A compile error is an error line of the same module's log (AUT-115).
    let broken = "import { onChange } from 'prostor';\nexport default onChange({ title: 'Broken',, run(ctx) {}, });\n";
    let view = aut::put_module(
        pool,
        actor.user(),
        &actor,
        view.row.id,
        "watch",
        ModuleKind::OnChange,
        broken,
    )
    .await
    .unwrap();
    assert!(!view.outcome.is_clean());
    let log = aut::log(pool, &actor, view.row.id, None, 100)
        .await
        .unwrap();
    let module = view
        .modules
        .iter()
        .find(|module| module.name == "watch")
        .map(|module| module.id)
        .unwrap_or_default();
    assert!(
        log.iter()
            .any(|row| row.level == "error" && row.module_id == module),
        "{log:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_014_typescript_modules_compile_and_keep_their_lines() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;

    let typed = "import { onChange } from 'prostor';
type Rule = { title: string };
const titled: Rule = { title: 'Typed rule' };
export default onChange({ ...titled, run(ctx) {} });
";
    let view = set_with_module(pool, &actor, "typed-check", typed).await;
    assert!(view.outcome.is_clean(), "{:?}", view.outcome.problems);

    // Type stripping keeps the author's layout, so a broken type carries its own line.
    let misdeed = "import { onChange } from 'prostor';
const one: number = 1;
const two: = ;
export default onChange({ title: 'Slipped', run(ctx) { one; } });
";
    let view = aut::put_module(
        pool,
        actor.user(),
        &actor,
        view.row.id,
        "watch",
        ModuleKind::OnChange,
        misdeed,
    )
    .await
    .unwrap();
    let slipped = view
        .outcome
        .problems
        .iter()
        .find(|problem| problem.module == "watch")
        .unwrap();
    assert_eq!(slipped.line, Some(3), "{:?}", view.outcome.problems);
}

// --- 2.3a-3: the journal and the on-change engine (AUT-002, AUT-032–AUT-038) ---

use prostor_domain::issues::history::Origin;
use prostor_service::issues::{self, IssueChange, NewIssue};
use prostor_store::issues::Issue;

async fn new_issue(pool: &PgPool, actor: &Access, project: ProjectId, summary: &str) -> Issue {
    let made = issues::create(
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
    .unwrap();
    made.done.0.issue
}

async fn change_description(
    pool: &PgPool,
    actor: &Access,
    issue: &Issue,
    text: &str,
) -> prostor_service::rules::Answer<issues::One> {
    issues::update(
        pool,
        actor,
        Origin::Web,
        issue.id,
        IssueChange {
            description: Some(text.to_owned()),
            text_version: Some(issue.text_version),
            ..IssueChange::default()
        },
    )
    .await
    .unwrap()
}

/// Attaches a one-rule set that marks the issue's summary once.
async fn marker_set(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    name: &str,
    body: &str,
) -> i64 {
    let set = set_with_module(pool, actor, name, body).await;
    aut::attach(pool, actor.user(), actor, set.row.id, project)
        .await
        .unwrap();
    set.row.id
}

const MARKS: &str = "import { onChange } from 'prostor';
export default onChange({
  title: 'Marks the summary',
  run(ctx) {
    if (!ctx.issue.summary.endsWith(' [seen]')) {
      ctx.issue.summary = ctx.issue.summary + ' [seen]';
    }
  },
});
";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_002_on_change_rules_run_when_an_issue_changes() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "RUN").await;
    marker_set(pool, &actor, project, "runs-on-change", MARKS).await;

    let issue = new_issue(pool, &actor, project, "Watched").await;
    change_description(pool, &actor, &issue, "A new body").await;
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert!(one.0.issue.summary.ends_with(" [seen]"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_032_a_script_change_joins_the_transaction() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let joined = project(pool, &actor, "JOIN").await;
    marker_set(pool, &actor, joined, "joins-the-transaction", MARKS).await;
    let issue = new_issue(pool, &actor, joined, "Joined").await;
    change_description(pool, &actor, &issue, "Another body").await;
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    // The write joined the same transaction: it stands, and the triggering actor is named.
    assert!(one.0.issue.summary.ends_with(" [seen]"));
    assert_eq!(one.0.issue.updated_by, Some(actor.user()));
    // The fixpoint settled: one marker, not one per pass.
    assert!(!one.0.issue.summary.ends_with(" [seen] [seen]"));

    // Nothing attached, nothing runs.
    let bare = project(pool, &actor, "BARE").await;
    let issue = new_issue(pool, &actor, bare, "Untouched").await;
    change_description(pool, &actor, &issue, "Quiet").await;
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert_eq!(one.0.issue.summary, "Untouched");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_033_the_journal_carries_old_and_new_and_flags() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "JRNL").await;
    let watches = "import { onChange } from 'prostor';
export default onChange({
  title: 'Watches the journal',
  run(ctx) {
    console.log('summary:', ctx.was('summary'), '->', ctx.becomes('summary'));
    console.log('description:', ctx.was('description'), '->', ctx.becomes('description'));
    ctx.message('watched', { what: 'the change' });
  },
});
";
    let set = marker_set(pool, &actor, project, "journal-watches", watches).await;

    let issue = new_issue(pool, &actor, project, "Old summary").await;
    let answer = change_description(pool, &actor, &issue, "The new body").await;
    // The message rides the mutating answer in the D-048 shape.
    assert!(answer
        .messages
        .iter()
        .any(|message| message.by.key() == "journal-watches.watch" && message.code == "watched"));
    let lines: Vec<String> = aut::log(pool, &actor, set, None, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.message)
        .collect();
    assert!(
        lines
            .iter()
            .any(|line| line.contains("Old summary") && line.contains("Old summary")),
        "the old value stands: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains("The body") && line.contains("The new body")),
        "the new value follows: {lines:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_034_a_blocking_check_rolls_everything_back() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "VETO").await;
    let blocks = "import { onChange } from 'prostor';
export default onChange({
  title: 'Refuses forbidden summaries',
  run(ctx) {
    if (String(ctx.becomes('summary') ?? '').includes('forbidden')) {
      ctx.block('the summary may not say forbidden');
    }
  },
});
";
    marker_set(pool, &actor, project, "blocks-forbidden", blocks).await;

    let issue = new_issue(pool, &actor, project, "Fine").await;
    let refused = issues::update(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        IssueChange {
            summary: Some("Very forbidden".to_owned()),
            text_version: Some(issue.text_version),
            ..IssueChange::default()
        },
    )
    .await;
    match refused {
        Err(Error::Refused(message)) => {
            assert!(message.contains("forbidden"), "{message}");
        }
        other => panic!("the blocking message rides the refusal: {other:?}"),
    }
    // Everything rolled back: the summary stands as it was.
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert_eq!(one.0.issue.summary, "Fine");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_035_script_writes_are_trusted_and_speak_of_the_rule() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "TRUST").await;
    let writes = "import { onChange } from 'prostor';
export default onChange({
  title: 'Signs the summary',
  run(ctx) {
    if (!ctx.issue.summary.endsWith(' [signed]')) {
      ctx.issue.summary = ctx.issue.summary + ' [signed]';
    }
  },
});
";
    marker_set(pool, &actor, project, "trusted-write", writes).await;

    let issue = new_issue(pool, &actor, project, "Trusted").await;
    change_description(pool, &actor, &issue, "Whatever").await;
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert!(one.0.issue.summary.ends_with(" [signed]"));
    // The rule acted for the project, not as the person: the initiator stays the author.
    assert_eq!(one.0.issue.updated_by, Some(actor.user()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_036_loop_limits_end_in_a_diagnostic_and_roll_back() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "LOOP").await;
    let loops = "import { onChange } from 'prostor';
export default onChange({
  title: 'Never settles',
  run(ctx) { ctx.issue.description = 'tick ' + Math.random(); },
});
";
    let issue = new_issue(pool, &actor, project, "Looped").await;
    marker_set(pool, &actor, project, "never-settles", loops).await;
    let refused = issues::update(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        IssueChange {
            description: Some("A quiet body".to_owned()),
            text_version: Some(issue.text_version),
            ..IssueChange::default()
        },
    )
    .await;
    match refused {
        Err(Error::Refused(message)) => {
            assert!(message.contains("loop limits"), "{message}");
        }
        other => panic!("the caps end in a diagnostic: {other:?}"),
    }
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert_eq!(one.0.issue.description, "The body");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_037_the_issue_reads_answer_from_the_snapshot() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "READ").await;
    let reads = "import { onChange } from 'prostor';
export default onChange({
  title: 'Reads the issue',
  run(ctx) {
    console.log('reads', ctx.issue.id, ctx.issue.number, ctx.issue.reporter, ctx.issue.project, ctx.issue.draft);
  },
});
";
    let set = marker_set(pool, &actor, project, "reads-the-issue", reads).await;

    let issue = new_issue(pool, &actor, project, "Read").await;
    change_description(pool, &actor, &issue, "Body two").await;
    let lines: Vec<String> = aut::log(pool, &actor, set, None, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.message)
        .collect();
    assert!(
        lines
            .iter()
            .any(|line| line.contains("READ-") && line.contains("admin") && line.contains("false")),
        "id, number, reporter and draft answer from the snapshot: {lines:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_038_fields_by_name_and_set_semantics() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = projects::create(
        pool,
        &actor,
        NewProjectInput {
            template: Template::Kanban,
            name: "FIELDS".to_owned(),
            key: Some("FLD".to_owned()),
            first_number: None,
            description: String::new(),
        },
        Language::En,
    )
    .await
    .unwrap()
    .project
    .id;
    let fields = "import { onChange } from 'prostor';
export default onChange({
  title: 'Closes the issue',
  run(ctx) {
    const def = ctx.field('Stage');
    console.log('def', def.kind, def.multi, def.required);
    console.log('stage', ctx.issue.get('stage'), 'was', ctx.was('Stage'));
    if (ctx.issue.get('Stage') !== 'Done') {
      ctx.issue.set('Stage', 'Done');
    }
  },
});
";
    let set = marker_set(pool, &actor, project, "closes-with-fields", fields).await;

    let issue = new_issue(pool, &actor, project, "Fielded").await;
    change_description(pool, &actor, &issue, "Body").await;
    let lines: Vec<String> = aut::log(pool, &actor, set, None, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.message)
        .collect();
    assert!(
        lines
            .iter()
            .any(|line| line.contains("def state false true")),
        "the definition answers by display name, spaces and case aside: {lines:?}"
    );
    assert!(
        lines.iter().any(|line| line.contains("Backlog")),
        "the value answers by the set value's name: {lines:?}"
    );
    // 'Done' resolves through the set and is a resolved state: the issue closed inside the
    // same transaction.
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert!(one.0.issue.resolved_at.is_some(), "the state was set");
}

/// Attaches an Urgency enum field with its Now value, as a project's configuration change
/// (AUT-018: the needs answer recomputes).
async fn attach_urgency(pool: &PgPool, actor: &Access, project: ProjectId) {
    use prostor_service::project_fields::{self, AttachInput};
    project_fields::attach(
        pool,
        actor,
        project,
        AttachInput::New {
            name: "Urgency".to_owned(),
            kind: prostor_domain::fields::FieldKind::Enum,
            multi: false,
            aliases: Vec::new(),
        },
    )
    .await
    .unwrap();
}

/// A rule that needs a field with a value, a user by login, and a directed link type.
const NEEDS: &str = "import { onChange } from 'prostor';
export default onChange({
  title: 'Needs setup',
  requirements: {
    fields: [
      { alias: 'urgency', name: 'Urgency', kind: 'enum',
        values: [{ alias: 'now', name: 'Now' }] },
    ],
    users: [{ alias: 'owner', login: 'admin' }],
    links: [{ alias: 'depends', outward: 'depends on', inward: 'is required by' }],
  },
  run(ctx) {
    console.log('ran with', ctx.get('urgency'), ctx.get('depends'));
  },
});
";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_017_requirements_are_declared_and_validated() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let set = set_with_module(pool, &actor, "declares-needs", NEEDS).await;
    let declaration = set
        .outcome
        .declarations
        .get("watch")
        .expect("the declaration is read");
    assert_eq!(declaration.requirements.fields.len(), 1);
    assert_eq!(declaration.requirements.fields[0].alias, "urgency");
    assert_eq!(declaration.requirements.fields[0].values.len(), 1);
    assert_eq!(declaration.requirements.users[0].name, "admin");
    assert_eq!(declaration.requirements.links[0].outward, "depends on");

    // An unknown kind, a duplicate alias and a machine's requirements are compile problems:
    // the problems ride the save answer and block activation (AUT-014).
    let broken = "import { onChange } from 'prostor';
export default onChange({
  title: 'Broken needs',
  requirements: {
    fields: [{ alias: 'stage', kind: 'urgency' }],
    users: [{ alias: 'stage', login: 'admin' }],
  },
  run(ctx) {},
});
";
    let view = set_with_module(pool, &actor, "broken-needs", broken).await;
    let messages: Vec<&str> = view
        .outcome
        .problems
        .iter()
        .map(|problem| problem.message.as_str())
        .collect();
    assert!(
        messages.iter().any(|message| message.contains("kind")),
        "the unknown kind is a problem: {messages:?}"
    );
    assert!(
        messages.iter().any(|message| message.contains("twice")),
        "the duplicate alias is a problem: {messages:?}"
    );

    let machine = "import { stateMachine } from 'prostor';
export default stateMachine({
  title: 'Machine',
  field: 'Stage',
  states: [{ name: 'open', initial: true }, { name: 'done' }],
  transitions: [{ name: 'finish', from: 'open', to: 'done' }],
  requirements: { fields: [{ alias: 'stage', kind: 'state' }] },
});
";
    let view = set_with_module(pool, &actor, "machine-needs", machine).await;
    assert!(
        view.outcome
            .problems
            .iter()
            .any(|problem| problem.message.contains("only rules declare")),
        "a machine's field and values are implied, not declared: {:?}",
        view.outcome.problems
    );
}

/// The field need alone: satisfied by attaching the field, without values to add.
const NEEDS_FIELD: &str = "import { onChange } from 'prostor';
export default onChange({
  title: 'Needs a field',
  requirements: {
    fields: [{ alias: 'urgency', name: 'Urgency', kind: 'enum' }],
  },
  run(ctx) { console.log('ran with', ctx.issue.get('urgency')); },
});
";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_018_unmet_requirements_leave_the_rule_enabled_but_inactive() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "NEED").await;
    let set = marker_set(pool, &actor, project, "needs-setup", NEEDS_FIELD).await;

    // The rule does not run while the project lacks the field.
    let issue = new_issue(pool, &actor, project, "Waiting").await;
    change_description(pool, &actor, &issue, "A body").await;
    let lines: Vec<String> = aut::log(pool, &actor, set, None, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.message)
        .collect();
    assert!(
        !lines.iter().any(|line| line.contains("ran with")),
        "the rule is inactive: {lines:?}"
    );

    // The tab and the admin list both say why, with the rule still enabled.
    let (sets, _) = aut::project_sets(pool, &actor, project).await.unwrap();
    let one = sets.iter().find(|s| s.row.id == set).unwrap();
    let unmet = &one
        .unmet
        .iter()
        .find(|n| n.module == "watch")
        .unwrap()
        .unmet;
    assert!(
        one.states.iter().all(|state| state.enabled),
        "still enabled"
    );
    assert!(
        unmet.iter().any(|u| matches!(u, prostor_domain::automation::requirements::Unmet::Field { alias, .. } if alias == "urgency")),
        "the missing field is named: {unmet:?}"
    );
    let view = aut::get(pool, &actor, set).await.unwrap();
    assert!(
        view.needs
            .iter()
            .any(|need| need.project == project && need.module == "watch"),
        "the admin view carries the badge's reasons: {:?}",
        view.needs
    );

    // A configuration change recomputes the status by itself (AUT-018): once the field stands,
    // the rule runs, and its aliases answer.
    attach_urgency(pool, &actor, project).await;
    let issue = new_issue(pool, &actor, project, "Ready").await;
    change_description(pool, &actor, &issue, "Another body").await;
    let lines: Vec<String> = aut::log(pool, &actor, set, None, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.message)
        .collect();
    assert!(
        lines.iter().any(|line| line.contains("ran with")),
        "the rule runs once the project meets it: {lines:?}"
    );
    let (sets, _) = aut::project_sets(pool, &actor, project).await.unwrap();
    let one = sets.iter().find(|s| s.row.id == set).unwrap();
    assert!(
        !one.unmet.iter().any(|n| n.module == "watch"),
        "the badge cleared: {:?}",
        one.unmet
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_019_auto_fix_creates_fields_values_and_link_types() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "FIX").await;
    let needs_more = NEEDS.replace("'admin'", "'nobody'");
    let set = marker_set(pool, &actor, project, "fixed-up", &needs_more).await;

    // A selective fix creates only what it names.
    let remaining = aut::fix(
        pool,
        actor.user(),
        &actor,
        set,
        project,
        Some(&["field:urgency".to_owned(), "link:depends".to_owned()]),
    )
    .await
    .unwrap();
    assert!(
        !remaining.is_empty(),
        "the manual person stays: {remaining:?}"
    );
    let view = aut::get(pool, &actor, set).await.unwrap();
    let unmet = view
        .needs
        .iter()
        .find(|need| need.project == project)
        .map(|need| need.unmet.clone())
        .unwrap_or_default();
    assert!(
        unmet.iter().all(|u| !u.fixable()),
        "only the manual person stands: {unmet:?}"
    );

    // The field came with its declared value: the fix ran again for the value changed nothing
    // about the person, and the field's own needs no longer stand.
    let view = aut::get(pool, &actor, set).await.unwrap();
    assert!(
        !view.needs.iter().any(|need| need.project == project
            && need.unmet.iter().any(|u| matches!(
                u,
                prostor_domain::automation::requirements::Unmet::Field { .. }
            ))),
        "the field was created with its value: {:?}",
        view.needs
    );

    // An unknown key is refused before anything is created.
    let refused = aut::fix(
        pool,
        actor.user(),
        &actor,
        set,
        project,
        Some(&["field:ghost".to_owned()]),
    )
    .await;
    match refused {
        Err(Error::Invalid(problems)) => {
            assert!(problems.iter().any(|p| p.message.contains("ghost")));
        }
        other => panic!("an unknown fix key is refused: {other:?}"),
    }

    // Fixing everything left fixable clears the badge down to the manual person.
    let remaining = aut::fix(pool, actor.user(), &actor, set, project, None)
        .await
        .unwrap();
    assert_eq!(remaining.len(), 1, "the person alone stands: {remaining:?}");
}

/// aut_019: a project takes the field the instance already has — the backlog of 2.3d-1, where
/// the second project's fix of the same need was refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_019_auto_fix_gives_a_project_the_field_the_instance_already_has() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let first = project(pool, &actor, "OWNR").await;
    let second = project(pool, &actor, "BRWR").await;
    let set = marker_set(pool, &actor, first, "shared-urgency", NEEDS_FIELD).await;
    let made = || async {
        sqlx::query_scalar::<_, i64>("select count(*) from fields where name = 'Urgency'")
            .fetch_one(pool)
            .await
            .unwrap()
    };

    // The first project's fix makes the field.
    aut::fix(
        pool,
        actor.user(),
        &actor,
        set,
        first,
        Some(&["field:urgency".to_owned()]),
    )
    .await
    .unwrap();
    assert_eq!(made().await, 1);

    // The second project's fix of the same need takes that field instead of a second one.
    aut::attach(pool, actor.user(), &actor, set, second)
        .await
        .unwrap();
    let remaining = aut::fix(pool, actor.user(), &actor, set, second, None)
        .await
        .unwrap_or_else(|error| panic!("the second project's fix stands: {error}"));
    assert!(remaining.is_empty(), "nothing stands: {remaining:?}");
    assert_eq!(
        made().await,
        1,
        "the second project took the field the first made"
    );
    aut::fix(pool, actor.user(), &actor, set, second, None)
        .await
        .unwrap();
}

const STAGES: &str = "import { stateMachine } from 'prostor';
export default stateMachine({
  title: 'Stages',
  field: 'Stage',
  states: [
    { name: 'Draft', initial: true },
    { name: 'Approved', terminal: true },
  ],
  transitions: [{ name: 'approve', from: 'Draft', to: 'Approved' }],
});
";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_018_a_machine_without_its_field_or_states_needs_setup() {
    use prostor_domain::automation::requirements::Unmet as Need;
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "NEEDM").await;
    let set = machine_set(pool, &actor, project, "staged", STAGES).await;

    // The machine declares nothing, yet the admin list and the tab say what it lacks: the field
    // it governs, which the engine skips it for.
    let view = aut::get(pool, &actor, set).await.unwrap();
    let unmet = &view
        .needs
        .iter()
        .find(|need| need.project == project && need.module == "machine")
        .expect("the machine needs setup")
        .unmet;
    assert!(
        matches!(
            unmet.as_slice(),
            [Need::Field { alias, multi: false, .. }] if alias == "Stage"
        ),
        "the governed field alone: {unmet:?}"
    );
    let (sets, _) = aut::project_sets(pool, &actor, project).await.unwrap();
    assert!(
        sets.iter()
            .any(|one| one.row.id == set && one.unmet.iter().any(|need| need.module == "machine")),
        "the project tab carries the badge's reason"
    );

    // The fix creates the field with the machine's states; the badge clears.
    let remaining = aut::fix(pool, actor.user(), &actor, set, project, None)
        .await
        .unwrap();
    assert!(remaining.is_empty(), "{remaining:?}");
    let view = aut::get(pool, &actor, set).await.unwrap();
    assert!(view.needs.is_empty(), "{:?}", view.needs);

    // A state the field's set lacks keeps a machine from writing it: a need of its own, fixed
    // as any value.
    let extended = STAGES
        .replace(
            "    { name: 'Approved', terminal: true },",
            "    { name: 'Approved' },\n    { name: 'Archived', terminal: true },",
        )
        .replace(
            "transitions: [{ name: 'approve', from: 'Draft', to: 'Approved' }],",
            "transitions: [{ name: 'approve', from: 'Draft', to: 'Approved' }, { name: 'archive', \
             from: 'Approved', to: 'Archived' }],",
        );
    let other = machine_set(pool, &actor, project, "archived", &extended).await;
    let view = aut::get(pool, &actor, other).await.unwrap();
    let unmet = &view.needs[0].unmet;
    assert!(
        matches!(
            unmet.as_slice(),
            [Need::Value { alias, field, .. }] if alias == "Archived" && field == "Stage"
        ),
        "the missing state alone: {:?}",
        view.needs
    );
    aut::fix(pool, actor.user(), &actor, other, project, None)
        .await
        .unwrap();
    let view = aut::get(pool, &actor, other).await.unwrap();
    assert!(view.needs.is_empty(), "{:?}", view.needs);
    // The first machine still meets everything the field now holds.
    let view = aut::get(pool, &actor, set).await.unwrap();
    assert!(view.needs.is_empty(), "{:?}", view.needs);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_020_attach_is_allowed_despite_unmet_requirements() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let needs_project = project(pool, &actor, "ATT").await;
    let set = set_with_module(pool, &actor, "attaches-unmet", NEEDS).await;
    aut::attach(pool, actor.user(), &actor, set.row.id, needs_project)
        .await
        .unwrap();
    let view = aut::get(pool, &actor, set.row.id).await.unwrap();
    assert!(
        view.attached
            .iter()
            .any(|(project, _)| *project == needs_project),
        "attaching with unmet requirements is allowed"
    );
    assert!(
        view.needs
            .iter()
            .any(|need| need.project == needs_project && need.module == "watch"),
        "the needs-setup status stands"
    );

    // The per-rule toggle is local: another project keeps its own state.
    let other = project(pool, &actor, "ATT2").await;
    aut::attach(pool, actor.user(), &actor, set.row.id, other)
        .await
        .unwrap();
    aut::patch_project(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        other,
        Some(("watch", false)),
        None,
    )
    .await
    .unwrap();
    let (sets, _) = aut::project_sets(pool, &actor, needs_project)
        .await
        .unwrap();
    let here = sets
        .iter()
        .find(|s| s.row.id == set.row.id)
        .unwrap()
        .states
        .iter()
        .find(|s| s.module_id == view.modules[0].id)
        .unwrap();
    assert!(here.enabled, "this project's toggle did not move");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_021_flagged_sets_attach_to_every_new_project() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let set = set_with_module(pool, &actor, "joins-projects", MARKS).await;
    aut::update(pool, actor.user(), &actor, set.row.id, None, Some(true))
        .await
        .unwrap();

    let fresh = project(pool, &actor, "NEW").await;
    let (sets, _) = aut::project_sets(pool, &actor, fresh).await.unwrap();
    assert!(
        sets.iter().any(|s| s.row.id == set.row.id),
        "the flagged set joined the new project"
    );

    // A set that does not compile is skipped, not the project.
    let broken = set_with_module(
        pool,
        &actor,
        "broken-joiner",
        "import { onChange } from 'prostor';\nexport default onChange({\n  title: 'Broken',,\n  run(ctx) {},\n});\n",
    )
    .await;
    aut::update(pool, actor.user(), &actor, broken.row.id, None, Some(true))
        .await
        .unwrap();
    let other = project(pool, &actor, "NEW2").await;
    let (sets, _) = aut::project_sets(pool, &actor, other).await.unwrap();
    assert!(!sets.iter().any(|s| s.row.id == broken.row.id));
    assert!(sets.iter().any(|s| s.row.id == set.row.id));

    // Template dedupe (§6.4): an attach that meets an existing row keeps its enable state —
    // the template's state wins over the flag's.
    aut::patch_project(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        fresh,
        Some(("watch", false)),
        None,
    )
    .await
    .unwrap();
    aut::attach(pool, actor.user(), &actor, set.row.id, fresh)
        .await
        .unwrap();
    let view = aut::get(pool, &actor, set.row.id).await.unwrap();
    let module_id = view.modules[0].id;
    let (sets, _) = aut::project_sets(pool, &actor, fresh).await.unwrap();
    let state = sets
        .iter()
        .find(|s| s.row.id == set.row.id)
        .unwrap()
        .states
        .iter()
        .find(|s| s.module_id == module_id)
        .unwrap();
    assert!(!state.enabled, "the earlier disable stands over the flag");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_026_order_default_and_stored() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "ORD").await;
    let logs = |name: &str| {
        format!(
            "import {{ onChange }} from 'prostor';
export default onChange({{
  title: 'Logs',
  run(ctx) {{ console.log('{name}'); }},
}});
"
        )
    };
    let set = aut::create(pool, actor.user(), &actor, "ordered-rules", "Ordered")
        .await
        .unwrap();
    for (name, text) in [("zenith", logs("zenith")), ("alpha", logs("alpha"))] {
        aut::put_module(
            pool,
            actor.user(),
            &actor,
            set.row.id,
            name,
            ModuleKind::OnChange,
            &text,
        )
        .await
        .unwrap();
    }
    aut::attach(pool, actor.user(), &actor, set.row.id, project)
        .await
        .unwrap();

    // Default order: module names, so alpha before zenith (AUT-026).
    let issue = new_issue(pool, &actor, project, "Ordered").await;
    change_description(pool, &actor, &issue, "Body").await;
    let mut lines: Vec<String> = aut::log(pool, &actor, set.row.id, None, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.message)
        .collect();
    lines.reverse();
    assert_eq!(
        lines,
        vec!["alpha", "zenith", "alpha", "zenith"],
        "the default order is by module name"
    );

    // Stored order: zenith first, and the new order holds over changes.
    aut::patch_project(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        project,
        None,
        Some(&["zenith".to_owned(), "alpha".to_owned()]),
    )
    .await
    .unwrap();
    aut::clear_log(pool, actor.user(), &actor, set.row.id)
        .await
        .unwrap();
    let issue = new_issue(pool, &actor, project, "Ordered again").await;
    change_description(pool, &actor, &issue, "Another body").await;
    let mut lines: Vec<String> = aut::log(pool, &actor, set.row.id, None, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.message)
        .collect();
    lines.reverse();
    // Two runs — the creation and the change — each zenith before alpha: the stored order.
    assert_eq!(
        lines,
        vec!["zenith", "alpha", "zenith", "alpha"],
        "the stored order runs the rules"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_013_helpers_import_by_relative_name() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "HLP").await;
    let set = aut::create(pool, actor.user(), &actor, "with-helper", "Helped")
        .await
        .unwrap();
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        "shared",
        ModuleKind::Helper,
        "export function mark(text) { return text + ' [helped]'; }",
    )
    .await
    .unwrap();
    let imports = "import { onChange } from 'prostor';
import { mark } from './shared';
export default onChange({
  title: 'Uses the helper',
  run(ctx) {
    if (!ctx.issue.summary.endsWith(' [helped]')) {
      ctx.issue.summary = mark(ctx.issue.summary);
    }
  },
});
";
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        "uses",
        ModuleKind::OnChange,
        imports,
    )
    .await
    .unwrap();
    aut::attach(pool, actor.user(), &actor, set.row.id, project)
        .await
        .unwrap();

    let issue = new_issue(pool, &actor, project, "Helped").await;
    change_description(pool, &actor, &issue, "A body").await;
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert!(
        one.0.issue.summary.ends_with(" [helped]"),
        "the rule imported its set's helper by relative name: {}",
        one.0.issue.summary
    );
}

/// AUT-015: the context names what its row promises — the target, the actor, the
/// project, the moment, the change flags and deltas, and the action's own triple.
#[tokio::test(flavor = "multi_thread")]
async fn aut_015_the_context_names_target_actor_project_change_and_action() {
    use prostor_service::automation::action::{self, Target};

    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "CTXT").await;
    let set = aut::create(pool, actor.user(), &actor, "context-probe", "Probe")
        .await
        .unwrap();
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        "probe",
        ModuleKind::OnChange,
        r#"
import { onChange } from 'prostor';
export default onChange({
  title: 'Probe the context',
  run(ctx) {
    if (String(ctx.becomes('summary') ?? '').includes('[')) return;
    const seen = [
      ctx.flags.new ? 'new' : 'change',
      ctx.project.key,
      ctx.user.login,
      typeof Date.now() === 'number' ? 'date' : 'other',
      String(ctx.was('summary')),
      String(ctx.becomes('summary')),
    ].join(' ');
    ctx.issue.summary = String(ctx.becomes('summary')) + ' [' + seen + ']';
  },
});
"#,
    )
    .await
    .unwrap();
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        "stamp",
        ModuleKind::Action,
        r#"
import { action } from 'prostor';
export default action({
  title: 'Stamp the context',
  command: 'stamp-context',
  input: { type: 'string', label: 'What' },
  run(ctx) {
    ctx.issue.summary = ctx.issue.summary + ' [' + ctx.input + ' ' + ctx.silent + ' ' + ctx.target.type + ']';
  },
});
"#,
    )
    .await
    .unwrap();
    aut::attach(pool, actor.user(), &actor, set.row.id, project)
        .await
        .unwrap();

    // Creation: the flags say new, and with no delta was and becomes answer the current value.
    let made = new_issue(pool, &actor, project, "Probe").await;
    let created = issues::get(pool, &actor, made.id)
        .await
        .unwrap()
        .0
        .issue
        .summary;
    assert!(
        created == "Probe [new CTXT admin date Probe Probe]",
        "the context of a creation: {created}"
    );

    // A change: was and becomes name the two sides of it.
    let fresh = issues::get(pool, &actor, made.id).await.unwrap().0;
    issues::update(
        pool,
        &actor,
        Origin::Web,
        made.id,
        IssueChange {
            summary: Some("Probed".to_owned()),
            text_version: Some(fresh.issue.text_version),
            ..IssueChange::default()
        },
    )
    .await
    .unwrap();
    let changed = issues::get(pool, &actor, made.id)
        .await
        .unwrap()
        .0
        .issue
        .summary;
    assert!(
        changed.starts_with(
            "Probed [change CTXT admin date Probe [new CTXT admin date Probe Probe] Probed]"
        ),
        "the context of a change: {changed}"
    );

    // An action: its input, its silent flag and its target reach the run.
    let acted = new_issue(pool, &actor, project, "Acted").await;
    action::run_within_issue(
        pool,
        &actor,
        acted.id,
        Target::Issue(acted.id),
        "stamp-context",
        Some(serde_json::json!("hi")),
    )
    .await
    .unwrap();
    let stamped = issues::get(pool, &actor, acted.id)
        .await
        .unwrap()
        .0
        .issue
        .summary;
    assert!(
        stamped == "Acted [new CTXT admin date Acted Acted] [hi false issue]",
        "the context of an action: {stamped}"
    );
}

// --- 2.3b-1: the links, comments and attachments domains (AUT-039–AUT-041) ---

/// A file store for the rule-added files, registered once per test binary: the temp directory
/// leaks, as the store must outlive every test that reads what another wrote.
fn ensure_file_store() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir = tempfile::tempdir().expect("a temp dir for the rule files");
        let root = dir.keep();
        std::fs::create_dir_all(root.join("tmp")).expect("the store's directories");
        prostor_service::automation::set_file_store(prostor_files::FileStore::new(root));
    });
}

/// Creates an issue and keeps the whole answer, messages included.
async fn created(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    summary: &str,
) -> prostor_service::rules::Answer<issues::One> {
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
}

fn param_of(answer: &prostor_service::rules::Answer<issues::One>, code: &str, key: &str) -> String {
    answer
        .messages
        .iter()
        .find(|message| message.code == code)
        .and_then(|message| message.params.get(key))
        .cloned()
        .unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_039_link_writes_set_both_directions_and_track() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "LNK").await;
    // The other end's own rules must hear the link arrive from their side.
    marker_set(pool, &actor, project, "link-target-marks", MARKS).await;
    let target = new_issue(pool, &actor, project, "Target").await;
    let links = "import { onChange } from 'prostor';
export default onChange({
  title: 'Links domain',
  run(ctx) {
    const type = ctx.linkType('blocks');
    if (type === null) { ctx.message('notype', {}); return; }
    if (ctx.flags.new && ctx.issue.summary.startsWith('link ')) {
      ctx.issue.addLink('blocks', Number(ctx.issue.summary.split(' ')[1]));
      ctx.message('typed', { name: type.name, outward: type.outward, inward: type.inward });
    }
    const added = (ctx.added('links:blocks') || []).map(i => String(i.id)).join(',');
    const back = (ctx.added('links:blocked by') || []).map(i => String(i.id)).join(',');
    if (added || back) ctx.message('tracked', { added, back });
  },
});
";
    marker_set(pool, &actor, project, "links-domain", links).await;

    let made = created(pool, &actor, project, &format!("link {}", target.id)).await;
    let own = made.done.0.issue.id;
    // One row keeps both directions consistent: the issue blocks the target…
    let ends = prostor_store::links::of_issue(pool, own).await.unwrap();
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert!(ends[0].is_source);
    assert_eq!(ends[0].other.id, target.id);
    // …and the target is blocked by it, reading the other direction name.
    let theirs = prostor_store::links::of_issue(pool, target.id)
        .await
        .unwrap();
    assert_eq!(theirs.len(), 1, "{theirs:?}");
    assert!(!theirs[0].is_source);
    assert_eq!(theirs[0].other.id, own);
    // The type lookup answers both direction names; the run heard its own add per direction.
    assert_eq!(param_of(&made, "typed", "inward"), "blocked by");
    assert_eq!(param_of(&made, "typed", "outward"), "blocks");
    assert!(
        made.messages
            .iter()
            .any(|m| m.code == "tracked" && m.params.get("added") == Some(&target.id.to_string()))
    );
    // The target's rules ran from their side and saw the reverse direction arrive.
    assert!(
        made.messages
            .iter()
            .any(|m| m.code == "tracked" && m.params.get("back") == Some(&own.to_string()))
    );
    let seen = issues::get(pool, &actor, target.id).await.unwrap();
    assert!(
        seen.0.issue.summary.ends_with(" [seen]"),
        "the other end's rules ran: {}",
        seen.0.issue.summary
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_040_comments_add_edit_restrict_and_delete() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "CMT").await;
    let bob = prostor_service::users::create(
        pool,
        &passwords(),
        &actor,
        prostor_service::users::NewAccount {
            username: "bob".to_owned(),
            full_name: "Bob Builder".to_owned(),
            email: "bob@example.com".to_owned(),
            password: "correct horse".to_owned(),
            must_change_password: false,
        },
    )
    .await
    .unwrap();
    let comments = "import { onChange } from 'prostor';
export default onChange({
  title: 'Comments domain',
  run(ctx) {
    if (ctx.flags.new && !ctx.issue.comments.some(c => c.text === 'From the rule')) {
      ctx.issue.addComment('From the rule', 'bob');
      ctx.message('queued', { pending: String(ctx.issue.comments.filter(c => c.pending).length) });
    }
    const added = (ctx.added('comments') || []).map(c => String(c.id)).join(',');
    if (added) ctx.message('comments-added', { ids: added });
    const mine = ctx.issue.comments.find(c => !c.pending && !c.deleted);
    if (mine && ctx.issue.description === 'edit please') {
      ctx.issue.editComment(mine.id, 'Edited by the rule');
      ctx.issue.restrictComment(mine.id, { users: ['bob'] });
    }
    if (mine && ctx.issue.description === 'delete please') {
      ctx.issue.deleteComment(mine.id);
    }
  },
});
";
    marker_set(pool, &actor, project, "comments-domain", comments).await;

    let made = created(pool, &actor, project, "Comment me").await;
    // The run's own add shows as pending; the applied comment speaks for the named author.
    assert_eq!(param_of(&made, "queued", "pending"), "1");
    assert!(!param_of(&made, "comments-added", "ids").is_empty());
    let stored = prostor_store::comments::of_issue(pool, made.done.0.issue.id)
        .await
        .unwrap();
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert_eq!(stored[0].author_id, bob.id);
    assert_eq!(stored[0].text, "From the rule");

    let issue = &made.done.0.issue;
    change_description(pool, &actor, issue, "edit please").await;
    let stored = prostor_store::comments::of_issue(pool, issue.id)
        .await
        .unwrap();
    assert_eq!(stored[0].text, "Edited by the rule");
    assert_eq!(stored[0].audience_users, vec![bob.id]);
    assert!(stored[0].audience_groups.is_empty());

    let issue = &issues::get(pool, &actor, issue.id).await.unwrap().0.issue;
    change_description(pool, &actor, issue, "delete please").await;
    let stored = prostor_store::comments::of_issue(pool, issue.id)
        .await
        .unwrap();
    assert!(stored[0].is_deleted(), "a placeholder stays: {stored:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_041_attachments_add_read_and_delete() {
    ensure_file_store();
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "FIL").await;
    // "hello from the rule" as the script hands it over.
    const AS_BASE64: &str = "aGVsbG8gZnJvbSB0aGUgcnVsZQ==";
    let files = format!(
        "import {{ onChange }} from 'prostor';
export default onChange({{
  title: 'Files domain',
  run(ctx) {{
    if (ctx.flags.new && !ctx.issue.attachments.some(f => f.name.startsWith('note'))) {{
      ctx.issue.addAttachment({{ name: 'note.txt', base64: '{AS_BASE64}' }});
    }}
    const added = (ctx.added('attachments') || []).map(f => f.name).join(',');
    if (added) ctx.message('files-added', {{ names: added }});
    const mine = ctx.issue.attachments.find(f => f.name === 'note.txt' && f.id !== null);
    if (mine && ctx.issue.description === 'read and delete') {{
      const content = ctx.issue.attachmentContent(mine.id);
      ctx.message('read', {{ base64: content ? String(content.base64) : 'none' }});
      ctx.issue.deleteAttachment(mine.id);
    }}
    if (ctx.issue.description === 'clear all') {{
      ctx.issue.clearAttachments();
    }}
  }},
}});
"
    );
    marker_set(pool, &actor, project, "files-domain", &files).await;

    let made = created(pool, &actor, project, "File me").await;
    assert_eq!(param_of(&made, "files-added", "names"), "note.txt");
    let issue = &made.done.0.issue;
    let stored = prostor_store::attachments::of_issue(pool, issue.id)
        .await
        .unwrap();
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert_eq!(stored[0].name, "note.txt");
    assert_eq!(stored[0].content_type, "application/octet-stream");
    assert_eq!(stored[0].size, 19);

    // A later run reads the stored bytes back and deletes the file.
    let answer = change_description(pool, &actor, issue, "read and delete").await;
    assert_eq!(param_of(&answer, "read", "base64"), AS_BASE64);
    let stored = prostor_store::attachments::of_issue(pool, issue.id)
        .await
        .unwrap();
    assert!(stored.is_empty(), "the file left: {stored:?}");

    // `clearAttachments` empties the issue in one write.
    let again = created(pool, &actor, project, "File me").await;
    change_description(pool, &actor, &again.done.0.issue, "clear all").await;
    let stored = prostor_store::attachments::of_issue(pool, again.done.0.issue.id)
        .await
        .unwrap();
    assert!(stored.is_empty(), "every file left: {stored:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_040_a_file_can_land_on_the_comment_it_names() {
    ensure_file_store();
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "CMTF").await;
    const AS_BASE64: &str = "aGVsbG8gZnJvbSB0aGUgcnVsZQ==";
    let files = format!(
        "import {{ onChange }} from 'prostor';
export default onChange({{
  title: 'Files on comments',
  run(ctx) {{
    if (ctx.flags.new && !ctx.issue.comments.some(c => c.text === 'The note')) {{
      ctx.issue.addComment('The note', null);
    }}
    const mine = ctx.issue.comments.find(c => !c.pending && !c.deleted);
    if (mine && ctx.issue.description === 'attach' && !ctx.issue.attachments.some(f => f.name.startsWith('note'))) {{
      ctx.issue.addAttachment({{ name: 'note.txt', base64: '{AS_BASE64}', comment: mine.id }});
    }}
  }},
}});
"
    );
    marker_set(pool, &actor, project, "comment-files", &files).await;

    let made = created(pool, &actor, project, "Note first").await;
    let issue = &made.done.0.issue;
    let comment = prostor_store::comments::of_issue(pool, issue.id)
        .await
        .unwrap()
        .pop()
        .expect("the rule commented");
    change_description(pool, &actor, issue, "attach").await;
    let stored = prostor_store::attachments::of_issue(pool, issue.id)
        .await
        .unwrap();
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert_eq!(stored[0].comment_id, Some(comment.id));
    assert_eq!(stored[0].name, "note.txt");
}

// --- 2.3b-2: the people, projects, tags and boards domains (§4.4) ---

async fn bob(pool: &PgPool, actor: &Access) -> prostor_store::users::User {
    prostor_service::users::create(
        pool,
        &passwords(),
        actor,
        prostor_service::users::NewAccount {
            username: "bob".to_owned(),
            full_name: "Bob Builder".to_owned(),
            email: "bob@example.com".to_owned(),
            password: "correct horse".to_owned(),
            must_change_password: false,
        },
    )
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acc_063_permission_role_and_group_checks() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "ACC").await;
    let bob = bob(pool, &actor).await;
    let group = prostor_service::groups::create(
        pool,
        &actor,
        prostor_service::groups::NewGroup {
            name: "Developers".to_owned(),
            description: "The people who build".to_owned(),
            auto_join: false,
        },
    )
    .await
    .unwrap();
    prostor_service::groups::add_members(pool, &actor, group.id, &[bob.id])
        .await
        .unwrap();

    let checks = "import { onChange } from 'prostor';
export default onChange({
  title: 'Access checks',
  run(ctx) {
    const me = ctx.user;
    const bob = ctx.users.find('bob@example.com');
    ctx.message('me', {
      login: me.login,
      reads: me.hasPermission('issue.read'),
      admin: me.hasRole('System administrator'),
      everyone: me.inGroup('Everyone'),
    });
    ctx.message('bob', {
      login: bob.login,
      name: bob.name,
      updates: bob.hasPermission('issue.update'),
      updatesHere: bob.hasPermission('issue.update', 'ACC'),
      admin: bob.hasRole('System administrator'),
      viewer: bob.hasRole('Directory viewer'),
      everyone: bob.inGroup('Everyone'),
      developers: bob.inGroup('Developers'),
    });
    const developers = ctx.groups.find('Developers');
    ctx.message('group', {
      name: developers.name,
      members: developers.members.join(','),
      team: developers.team,
      autoJoin: developers.autoJoin,
      none: ctx.groups.find('Nope') === null,
    });
  },
});
";
    marker_set(pool, &actor, project, "access-checks", checks).await;
    let issue = new_issue(pool, &actor, project, "Checks").await;
    let made = change_description(pool, &actor, &issue, "checked").await;
    assert_eq!(param_of(&made, "me", "login"), "admin");
    assert_eq!(param_of(&made, "me", "reads"), "true");
    assert_eq!(param_of(&made, "me", "admin"), "true");
    assert_eq!(param_of(&made, "me", "everyone"), "true");
    assert_eq!(param_of(&made, "bob", "login"), "bob");
    assert_eq!(param_of(&made, "bob", "name"), "Bob Builder");
    assert_eq!(param_of(&made, "bob", "updates"), "false");
    assert_eq!(param_of(&made, "bob", "updatesHere"), "false");
    assert_eq!(param_of(&made, "bob", "admin"), "false");
    assert_eq!(param_of(&made, "bob", "viewer"), "true");
    assert_eq!(param_of(&made, "bob", "everyone"), "true");
    assert_eq!(param_of(&made, "bob", "developers"), "true");
    assert_eq!(param_of(&made, "group", "name"), "Developers");
    assert_eq!(param_of(&made, "group", "members"), "bob");
    assert_eq!(param_of(&made, "group", "team"), "false");
    assert_eq!(param_of(&made, "group", "autoJoin"), "false");
    assert_eq!(param_of(&made, "group", "none"), "true");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_044_users_votes_and_watchers() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "PPL").await;
    let bob = bob(pool, &actor).await;
    let people = "import { onChange } from 'prostor';
export default onChange({
  title: 'People domain',
  run(ctx) {
    const bob = ctx.users.find('bob');
    if (ctx.flags.new) {
      ctx.message('who', { login: bob.login, email: bob.email, system: bob.system,
                           gone: ctx.users.find('nobody') === null });
      ctx.issue.vote('bob');
      ctx.issue.watch('bob');
    } else {
      ctx.message('counts', { votes: ctx.issue.votes.count, voted: ctx.issue.voted('bob'),
                              watchers: ctx.issue.watchers.count,
                              watched: ctx.issue.watched('bob') });
    }
  },
});
";
    marker_set(pool, &actor, project, "people-domain", people).await;
    let issue = new_issue(pool, &actor, project, "People").await;
    // The vote and the watch landed for bob, credited to the rule.
    let voted = prostor_store::issues::voted(pool, &[issue.id], bob.id)
        .await
        .unwrap();
    assert_eq!(voted, vec![issue.id]);
    let watched = prostor_store::issues::watched(pool, &[issue.id], bob.id)
        .await
        .unwrap();
    assert_eq!(watched, vec![issue.id]);
    // The re-run after the apply sees them.
    let made = change_description(pool, &actor, &issue, "counted").await;
    assert_eq!(param_of(&made, "counts", "votes"), "1");
    assert_eq!(param_of(&made, "counts", "voted"), "true");
    assert_eq!(param_of(&made, "counts", "watchers"), "2");
    assert_eq!(param_of(&made, "counts", "watched"), "true");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_043_tags_find_or_create_and_saved_searches() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "TAG").await;
    prostor_service::tags::create(pool, &actor, "urgent", None)
        .await
        .unwrap();
    prostor_service::saved_searches::create(pool, &actor, "My open", "project: TAG unresolved")
        .await
        .unwrap();
    let tags = "import { onChange } from 'prostor';
export default onChange({
  title: 'Tag domain',
  run(ctx) {
    if (ctx.flags.new) {
      ctx.issue.addTag('urgent');
      ctx.issue.addTag('fresh');
    } else {
      const urgent = ctx.tags.find('urgent');
      const search = ctx.searches.find('My open');
      ctx.message('tags', {
        names: ctx.issue.tags.map(t => t.name).sort().join(','),
        owner: urgent === null ? 'none' : urgent.owner,
        shared: urgent === null ? 'none' : String(urgent.shared),
        search: search === null ? 'none' : search.owner,
        noSearch: ctx.searches.find('Nope') === null,
        added: (ctx.added('tags') || []).map(t => t.name).sort().join(','),
      });
    }
  },
});
";
    marker_set(pool, &actor, project, "tag-domain", tags).await;
    let issue = new_issue(pool, &actor, project, "Tagged").await;
    // 'urgent' was the actor's own; 'fresh' was created as a private tag of theirs.
    let on_issue = prostor_store::tags::all_on_issues(pool, &[issue.id])
        .await
        .unwrap();
    let mut names: Vec<String> = on_issue.iter().map(|(_, tag)| tag.name.clone()).collect();
    names.sort();
    assert_eq!(names, vec!["fresh".to_owned(), "urgent".to_owned()]);
    let made = change_description(pool, &actor, &issue, "tagged").await;
    assert_eq!(param_of(&made, "tags", "names"), "fresh,urgent");
    assert_eq!(param_of(&made, "tags", "owner"), "admin");
    assert_eq!(param_of(&made, "tags", "shared"), "false");
    assert_eq!(param_of(&made, "tags", "search"), "admin");
    assert_eq!(param_of(&made, "tags", "noSearch"), "true");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_043_removing_an_unknown_tag_refuses_the_change() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "TAR").await;
    marker_set(
        pool,
        &actor,
        project,
        "tag-unknown",
        "import { onChange } from 'prostor';
export default onChange({
  title: 'Removes unknown tags',
  run(ctx) { ctx.issue.removeTag('nope'); },
});
",
    )
    .await;
    // The rule runs at the create itself: the unknown tag refuses the whole change.
    let outcome = issues::create(
        pool,
        &actor,
        Origin::Web,
        NewIssue {
            project,
            summary: "Removal".to_owned(),
            description: "The body".to_owned(),
            publish: true,
            ..NewIssue::default()
        },
    )
    .await;
    assert!(
        matches!(outcome, Err(Error::Refused(_))),
        "the unknown tag refuses: {outcome:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_045_projects_find_and_fields() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let made = projects::create(
        pool,
        &actor,
        NewProjectInput {
            template: Template::Scrum,
            name: "Scrum home".to_owned(),
            key: Some("SCR".to_owned()),
            first_number: None,
            description: "The scrum project".to_owned(),
        },
        Language::En,
    )
    .await
    .unwrap();
    let project = made.project.id;
    let projects_rule = "import { onChange } from 'prostor';
export default onChange({
  title: 'Project domain',
  run(ctx) {
    const byKey = ctx.projects.find('SCR');
    const byName = ctx.projects.find('Scrum Home');
    ctx.message('p', {
      key: byKey.key,
      name: byName.name,
      leader: byKey.leader,
      archived: String(byKey.archived),
      fields: byName.fields.length > 0,
      none: ctx.projects.find('Nope') === null,
    });
  },
});
";
    marker_set(pool, &actor, project, "project-domain", projects_rule).await;
    let issue = new_issue(pool, &actor, project, "Project").await;
    let made = change_description(pool, &actor, &issue, "looked").await;
    assert_eq!(param_of(&made, "p", "key"), "SCR");
    assert_eq!(param_of(&made, "p", "name"), "Scrum home");
    assert_eq!(param_of(&made, "p", "leader"), "admin");
    assert_eq!(param_of(&made, "p", "archived"), "false");
    assert_eq!(param_of(&made, "p", "fields"), "true");
    assert_eq!(param_of(&made, "p", "none"), "true");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_046_boards_sprints_membership_and_deltas() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "BRD").await;
    let board = prostor_service::boards::create(
        pool,
        &actor,
        Language::En,
        prostor_service::boards::NewBoard {
            preset: prostor_domain::boards::Preset::Scrum,
            name: "Sprint board".to_owned(),
            projects: vec![project],
            sharing: prostor_service::boards::Sharing {
                view: prostor_domain::sharing::Audience::default(),
                edit: prostor_domain::sharing::Audience::default(),
                view_readers: true,
                edit_updaters: true,
            },
        },
    )
    .await
    .unwrap();
    let sprint = prostor_service::boards::sprints::create(
        pool,
        &actor,
        Origin::Web,
        board.full.board.id,
        prostor_service::boards::sprints::NewSprint {
            name: "Sprint 2".to_owned(),
            goal: "Everything".to_owned(),
            starts_on: None,
            ends_on: None,
            carry_from: None,
            auto_target: true,
        },
        T0,
    )
    .await
    .unwrap();
    let boards_rule = "import { onChange } from 'prostor';
export default onChange({
  title: 'Board domain',
  run(ctx) {
    if (ctx.flags.new) {
      ctx.issue.addToSprint('Sprint board', 'Sprint 2');
    } else {
      const joined = (ctx.added('boards') || [])
        .map(b => b.board.name + (b.sprint ? ':' + b.sprint.name : '')).join(',');
      ctx.message('on', {
        boards: ctx.issue.boards.map(b => b.name + (b.sprint ? ':' + b.sprint.name : '')).join(','),
        joined,
        sprints: (ctx.boards.find('Sprint board').sprints || []).map(s => s.name).join(','),
        current: (ctx.boards.find('Sprint board').currentSprint || {name: 'none'}).name,
      });
      if (ctx.issue.boards.length > 0) {
        ctx.issue.removeFromSprint('Sprint board');
      }
    }
  },
});
";
    marker_set(pool, &actor, project, "board-domain", boards_rule).await;
    let issue = new_issue(pool, &actor, project, "Placed").await;
    // The apply put the card on the board's current sprint.
    let places = prostor_store::boards::cards::places(pool, board.full.board.id, issue.id)
        .await
        .unwrap();
    assert_eq!(places.len(), 1, "{places:?}");
    assert_eq!(places[0].sprint, sprint.sprint.id);
    // A later change reads the membership, then takes the issue off.
    let made = change_description(pool, &actor, &issue, "moved").await;
    assert_eq!(param_of(&made, "on", "boards"), "Sprint board:Sprint 2");
    assert_eq!(param_of(&made, "on", "sprints"), "Sprint 1,Sprint 2");
    assert_eq!(param_of(&made, "on", "current"), "Sprint 2");
    let left = prostor_store::boards::cards::places(pool, board.full.board.id, issue.id)
        .await
        .unwrap();
    assert!(left.is_empty(), "{left:?}");
}

// ---- The search, command, mail, HTTP, settings, message and date domains (2.3b-3, §4.5) ----

/// A local HTTP listener standing in for the world (AUT-053): answers every request with a
/// small JSON body, and hands the first request's headers and body to the test. It keeps
/// answering the calls after the first, so a cap-burning loop finds its socket.
async fn echo_listener() -> (String, tokio::sync::oneshot::Receiver<Vec<String>>) {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (seen_tx, seen_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let answer = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nset-cookie: jar=cookie\r\ncontent-length: 13\r\nconnection: close\r\n\r\n{\"echo\":true}";
        let mut first: Option<Vec<String>> = None;
        let mut seen_tx = Some(seen_tx);
        for _ in 0..32 {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let read = socket.read(&mut chunk).await.unwrap_or(0);
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
                let text = String::from_utf8_lossy(&buffer).into_owned();
                if headers_done(&text) {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&buffer).into_owned();
            let _ = socket.write_all(answer.as_bytes()).await;
            let _ = socket.shutdown().await;
            if first.is_none() {
                let mut seen = Vec::new();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    seen.extend(
                        head.split("\r\n")
                            .skip(1)
                            .map(str::to_owned)
                            .collect::<Vec<_>>(),
                    );
                    seen.push(format!("body {body}"));
                }
                first = Some(seen);
                // The first request's facts go out at once: the test need not wait for the
                // listener's window to close.
                if let Some(seen_tx) = seen_tx.take() {
                    let _ = seen_tx.send(first.clone().unwrap_or_default());
                }
            }
        }
    });
    (address, seen_rx)
}

/// Whether the request's head is whole: a `content-length` whose body has arrived.
fn headers_done(text: &str) -> bool {
    let (head, body) = match text.split_once("\r\n\r\n") {
        Some(parts) => parts,
        None => return false,
    };
    let length = head
        .lines()
        .find(|line| line.to_ascii_lowercase().starts_with("content-length:"))
        .and_then(|line| line.split(':').nth(1))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    body.len() >= length
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_049_search_runs_as_a_user_within_a_scope() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let alpha = project(pool, &actor, "SEE").await;
    let beta = project(pool, &actor, "OTH").await;
    let _bob = prostor_service::users::create(
        pool,
        &passwords(),
        &actor,
        prostor_service::users::NewAccount {
            username: "bob".to_owned(),
            full_name: "Bob Builder".to_owned(),
            email: "bob@example.com".to_owned(),
            password: "correct horse".to_owned(),
            must_change_password: false,
        },
    )
    .await
    .unwrap();
    let _ = new_issue(pool, &actor, alpha, "Visible needle").await;
    let _ = new_issue(pool, &actor, beta, "Hidden needle").await;
    let rule = "import { onChange } from 'prostor';
export default onChange({
  title: 'Search domain',
  run(ctx) {
    const mine = ctx.search('needle');
    const asBob = ctx.search('needle', { as: 'bob' });
    const scoped = ctx.search('needle', { project: 'OTH' });
    ctx.message('found', {
      mine: mine.total, asBob: asBob.total, scoped: scoped.total,
      number: mine.issues.map(i => i.number).join(','),
      summaries: mine.issues.map(i => i.summary).join('|'),
    });
  },
});
";
    marker_set(pool, &actor, alpha, "search-domain", rule).await;
    let issue = new_issue(pool, &actor, alpha, "Fire the search").await;
    let made = change_description(pool, &actor, &issue, "searched").await;
    // The admin sees both projects' needles; bob, in nothing, sees none; the scope narrows.
    assert_eq!(param_of(&made, "found", "mine"), "2");
    assert_eq!(param_of(&made, "found", "asBob"), "0");
    assert_eq!(param_of(&made, "found", "scoped"), "1");
    assert_eq!(param_of(&made, "found", "number"), "SEE-1,OTH-1");
    assert_eq!(
        param_of(&made, "found", "summaries"),
        "Visible needle|Hidden needle"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_050_a_rule_applies_a_command_line() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "CMD").await;
    let rule = "import { onChange } from 'prostor';
export default onChange({
  title: 'Command domain',
  run(ctx) {
    if (!ctx.flags.new) {
      const done = ctx.issue.applyCommand('deadline today');
      ctx.message('applied', { ok: String(done.ok), problems: (done.problems || []).join(';') });
    }
  },
});
";
    prostor_service::project_fields::attach(
        pool,
        &actor,
        project,
        prostor_service::project_fields::AttachInput::New {
            name: "Deadline".to_owned(),
            kind: prostor_domain::fields::FieldKind::Date,
            multi: false,
            aliases: Vec::new(),
        },
    )
    .await
    .unwrap();
    marker_set(pool, &actor, project, "command-domain", rule).await;
    let made = issues::create(
        pool,
        &actor,
        Origin::Web,
        NewIssue {
            project,
            summary: "Commanded".to_owned(),
            description: "The body".to_owned(),
            publish: true,
            ..NewIssue::default()
        },
    )
    .await
    .unwrap();
    let issue = made.done.0.issue;
    let made = change_description(pool, &actor, &issue, "command me").await;
    assert_eq!(
        param_of(&made, "applied", "ok"),
        "true",
        "problems: {}",
        param_of(&made, "applied", "problems")
    );
    assert_eq!(param_of(&made, "applied", "problems"), "");
    // The command the rule applied set the due date field.
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert!(
        one.0
            .fields
            .iter()
            .any(|field| field.field.field.name == "Deadline" && field.value.is_some()),
        "the deadline command left no date"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cmd_036_run_as_uses_that_accounts_rights_and_credits_the_actor() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "RUN").await;
    let _bob = prostor_service::users::create(
        pool,
        &passwords(),
        &actor,
        prostor_service::users::NewAccount {
            username: "bob".to_owned(),
            full_name: "Bob Builder".to_owned(),
            email: "bob@example.com".to_owned(),
            password: "correct horse".to_owned(),
            must_change_password: false,
        },
    )
    .await
    .unwrap();
    let rule = "import { onChange } from 'prostor';
export default onChange({
  title: 'Run-as',
  run(ctx) {
    if (ctx.issue.summary === 'as bob') {
      const done = ctx.issue.applyCommand('deadline today', 'bob');
      ctx.message('as-bob', { ok: String(done.ok), problems: (done.problems || []).join(';') });
    } else if (ctx.issue.summary === 'as me') {
      const done = ctx.issue.applyCommand('deadline today');
      ctx.message('as-me', { ok: String(done.ok) });
    }
  },
});
";
    prostor_service::project_fields::attach(
        pool,
        &actor,
        project,
        prostor_service::project_fields::AttachInput::New {
            name: "Deadline".to_owned(),
            kind: prostor_domain::fields::FieldKind::Date,
            multi: false,
            aliases: Vec::new(),
        },
    )
    .await
    .unwrap();
    marker_set(pool, &actor, project, "run-as", rule).await;
    // Bob holds nothing in any project: a command run as him refuses on his rights, while the
    // same line under the triggering admin's own rights applies.
    let refused = new_issue(pool, &actor, project, "as bob").await;
    let made = change_description(pool, &actor, &refused, "tried").await;
    assert_eq!(param_of(&made, "as-bob", "ok"), "false");
    assert!(
        !param_of(&made, "as-bob", "problems").is_empty(),
        "the refusal names its problem"
    );
    let applied = new_issue(pool, &actor, project, "as me").await;
    let made = change_description(pool, &actor, &applied, "tried").await;
    assert_eq!(
        param_of(&made, "as-me", "ok"),
        "true",
        "problems: {}",
        param_of(&made, "as-bob", "problems")
    );
    let one = issues::get(pool, &actor, applied.id).await.unwrap();
    assert!(
        one.0
            .fields
            .iter()
            .any(|field| field.field.field.name == "Deadline" && field.value.is_some()),
        "the run-as command left no date"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_051_email_rides_the_transaction_and_dedupes() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "MAL").await;
    let count = |pool: &PgPool| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar!(r#"select count(*) as "count!" from jobs where kind = 'mail.send'"#)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    let rule = "import { onChange } from 'prostor';
export default onChange({
  title: 'Mails the reporter',
  run(ctx) {
    ctx.email({ to: ctx.issue.reporter, subject: 'Seen', text: 'The issue changed.' });
    ctx.email({ to: 'other@example.com', subject: 'Again', text: 'The same change.' });
    ctx.email({ to: ctx.issue.reporter, subject: 'Duplicate', text: 'Same address, once.' });
  },
});
";
    marker_set(pool, &actor, project, "mail-domain", rule).await;
    let issue = new_issue(pool, &actor, project, "Mailed").await;
    // The reporter resolves to one address: three asks, two letters — one per address; a
    // fixpoint re-run of the same rule for the same change says nothing more.
    let queued = count(pool).await;
    assert_eq!(queued, 2, "one per address per issue per run");
    let made = change_description(pool, &actor, &issue, "again").await;
    assert!(made.done.0.issue.id == issue.id);
    assert_eq!(count(pool).await, 4, "a new change mails again");
    // A rollback drops what the run queued: the blocking rule takes its letter with it.
    let blocker = "import { onChange } from 'prostor';
export default onChange({
  title: 'Blocks and mails',
  run(ctx) {
    ctx.email({ to: 'anna@example.com', subject: 'Never', text: 'Rolled back.' });
    ctx.block('not this time');
  },
});
";
    marker_set(pool, &actor, project, "mail-blocked", blocker).await;
    let before = count(pool).await;
    let refused = issues::update(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        IssueChange {
            description: Some("blocked".to_owned()),
            text_version: Some(issue.text_version + 1),
            ..IssueChange::default()
        },
    )
    .await;
    assert!(refused.is_err(), "the blocking rule refused the change");
    let after = count(pool).await;
    assert_eq!(before, after, "the rolled-back letter never queued");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_053_http_posts_json_injects_secrets_and_caps() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "WEB").await;
    prostor_service::automation::http::set_shared(true);
    let (address, seen) = echo_listener().await;
    let rule = "import { onChange } from 'prostor';
export default onChange({
  title: 'HTTP domain',
  run(ctx) {
    if (ctx.issue.summary === 'fire http') {
      const answer = ctx.http.request('POST', 'ADDRESS', {
        headers: { 'x-token': ctx.settings.get('token') },
        body: { json: { hello: 'world' } },
      });
      ctx.message('answer', { status: String(answer.status), echo: String(answer.json.echo) });
    } else if (ctx.issue.summary === 'fire caps') {
      let failed = '';
      for (let i = 0; i < 21; i++) {
        try { ctx.http.request('GET', 'ADDRESS'); } catch (error) { failed = String(error); }
      }
      ctx.message('capped', { failed });
    }
  },
});
";
    let set = set_with_module(
        pool,
        &actor,
        "http-domain",
        &rule.replace("ADDRESS", &address),
    )
    .await;
    // A secret setting the HTTP header carries (AUT-054's injection point).
    let key = prostor_domain::secret::Key::from([7u8; 32]);
    prostor_service::automation::set_secret_key(prostor_domain::secret::Key::clone(&key));
    aut::put_settings(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        None,
        &[(
            "token".to_owned(),
            aut::SettingInput::Secret("s3cret-value".to_owned()),
        )],
        Some(&key),
    )
    .await
    .unwrap();
    aut::attach(pool, actor.user(), &actor, set.row.id, project)
        .await
        .unwrap();
    let issue = new_issue(pool, &actor, project, "fire http").await;
    let made = change_description(pool, &actor, &issue, "done").await;
    assert_eq!(param_of(&made, "answer", "status"), "200");
    assert_eq!(param_of(&made, "answer", "echo"), "true");
    let seen = seen.await.unwrap();
    let token = seen
        .iter()
        .find(|line| line.to_ascii_lowercase().starts_with("x-token:"))
        .expect("the header crossed");
    assert_eq!(token, "x-token: s3cret-value");
    assert!(
        seen.iter()
            .any(|line| line.contains("{\"hello\":\"world\"}")),
        "{seen:?}"
    );
    // The request cap: the twenty-first call of one execution fails with the cap's words.
    let other = new_issue(pool, &actor, project, "fire caps").await;
    let capped = change_description(pool, &actor, &other, "capped").await;
    let failed = param_of(&capped, "capped", "failed");
    assert!(failed.contains("20 HTTP requests"), "{failed}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_054_secret_settings_never_become_text() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "SEC").await;
    let key = prostor_domain::secret::Key::from([9u8; 32]);
    prostor_service::automation::set_secret_key(prostor_domain::secret::Key::clone(&key));
    let rule = "import { onChange } from 'prostor';
export default onChange({
  title: 'Settings domain',
  run(ctx) {
    const token = ctx.settings.get('token');
    const plain = ctx.settings.get('attempts');
    ctx.message('settings', {
      masked: '' + token, joined: `x${token}`,
      plain: String(plain), missing: String(ctx.settings.get('nope')),
    });
  },
});
";
    let set = set_with_module(pool, &actor, "settings-domain", rule).await;
    aut::put_settings(
        pool,
        actor.user(),
        &actor,
        set.row.id,
        None,
        &[
            (
                "token".to_owned(),
                aut::SettingInput::Secret("hidden".to_owned()),
            ),
            (
                "attempts".to_owned(),
                aut::SettingInput::Plain(serde_json::json!(3)),
            ),
        ],
        Some(&key),
    )
    .await
    .unwrap();
    aut::attach(pool, actor.user(), &actor, set.row.id, project)
        .await
        .unwrap();
    let issue = new_issue(pool, &actor, project, "Settings").await;
    let made = change_description(pool, &actor, &issue, "read").await;
    assert_eq!(param_of(&made, "settings", "masked"), "***");
    assert_eq!(param_of(&made, "settings", "joined"), "x***");
    assert_eq!(param_of(&made, "settings", "plain"), "3");
    assert_eq!(param_of(&made, "settings", "missing"), "null");
    // The stored answer of the settings endpoint never carries the secret either.
    let rows = aut::settings(pool, &actor, set.row.id, None).await.unwrap();
    let token = rows.iter().find(|row| row.key == "token").unwrap();
    assert!(token.has_secret);
    assert!(token.value.is_null());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_055_periods_zones_and_calendar_days() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "DAT").await;
    let rule = "import { onChange } from 'prostor';
import { period, periodText, format, parse, startOfDay, dateOnly, sameDay, iso, fromIso, now } from 'prostor/dates';
export default onChange({
  title: 'Date domain',
  run(ctx) {
    // 2026-11-05T09:00Z in Kirov (UTC+3) is 12:00 the same day.
    const at = fromIso('2026-11-05T09:00:00Z');
    ctx.message('dates', {
      period: String(period('2w4d3h15m')),
      back: periodText(period('1h30m')),
      kirrov: format(at, 'YYYY-MM-DD HH:mm', 'Europe/Kirov'),
      read: String(parse('2026-11-05 12:00', 'YYYY-MM-DD HH:mm', 'Europe/Kirov')),
      start: String(startOfDay(at, 'Europe/Kirov')),
      noon: String(dateOnly(at, 'Europe/Kirov')),
      same: String(sameDay(at, at + 3600e3, 'Europe/Kirov')),
      other: String(sameDay(at, at + 86400e3, 'Europe/Kirov')),
      iso: iso(at, 'Europe/Kirov'),
      readBack: String(fromIso(iso(at, 'Europe/Kirov'))),
      clock: now() > 0 ? 'set' : 'unset',
    });
  },
});
";
    marker_set(pool, &actor, project, "date-domain", rule).await;
    let issue = new_issue(pool, &actor, project, "Dated").await;
    let made = change_description(pool, &actor, &issue, "dated").await;
    assert_eq!(param_of(&made, "dates", "period"), "1566900000");
    assert_eq!(param_of(&made, "dates", "back"), "1h30m");
    assert_eq!(param_of(&made, "dates", "kirrov"), "2026-11-05 12:00");
    // 12:00 Kirov is 09:00 UTC — the same moment.
    assert_eq!(param_of(&made, "dates", "read"), "1793869200000");
    // Midnight Kirov is 21:00 UTC of the day before.
    assert_eq!(param_of(&made, "dates", "start"), "1793826000000");
    // The stored date-only form: 12:00 UTC of the local day.
    assert_eq!(param_of(&made, "dates", "noon"), "1793880000000");
    assert_eq!(param_of(&made, "dates", "same"), "true");
    assert_eq!(param_of(&made, "dates", "other"), "false");
    assert_eq!(param_of(&made, "dates", "iso"), "2026-11-05T12:00:00+03:00");
    assert_eq!(param_of(&made, "dates", "readBack"), "1793869200000");
    assert_eq!(param_of(&made, "dates", "clock"), "set");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_057_i18n_reads_the_sets_catalog_in_the_instance_language() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "MSG").await;
    // A package with two catalogs: the instance speaks English, so the English line answers,
    // the Russian one waits, and a missing key says its own name.
    let module = "import { onChange } from 'prostor';
export default onChange({
  title: 'Messages',
  run(ctx) {
    ctx.message('said', {
      hello: ctx.i18n('hello', { name: 'Anna' }),
      bye: ctx.i18n('bye'),
      missing: ctx.i18n('no-such-key'),
    });
  },
});
";
    let manifest = serde_json::json!({
        "format": 1,
        "machine_name": "messages",
        "title": "Messages",
        "messages": {
            "en": { "hello": "Hello, {name}!", "bye": "Bye" },
            "ru": { "hello": "Привет, {name}!", "bye": "Пока" }
        },
        "modules": [{ "name": "hello", "kind": "on-change", "file": "modules/hello.on-change" }]
    });
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("manifest.json", options).unwrap();
    std::io::Write::write_all(&mut zip, manifest.to_string().as_bytes()).unwrap();
    zip.start_file("modules/hello.on-change", options).unwrap();
    std::io::Write::write_all(&mut zip, module.as_bytes()).unwrap();
    let archive = zip.finish().unwrap().into_inner();
    let set = aut::import(pool, actor.user(), &actor, &archive)
        .await
        .unwrap();
    aut::attach(pool, actor.user(), &actor, set.row.id, project)
        .await
        .unwrap();
    let issue = new_issue(pool, &actor, project, "Messaged").await;
    let made = change_description(pool, &actor, &issue, "said").await;
    assert_eq!(param_of(&made, "said", "hello"), "Hello, Anna!");
    assert_eq!(param_of(&made, "said", "bye"), "Bye");
    assert_eq!(param_of(&made, "said", "missing"), "no-such-key");
    // The exported archive carries the catalogs, so a re-import keeps them.
    let (_, bytes) = aut::export(pool, &actor, set.row.id).await.unwrap();
    let again = aut::import(pool, actor.user(), &actor, &bytes)
        .await
        .unwrap();
    let stored: serde_json::Value = serde_json::from_value(again.row.messages.clone()).unwrap();
    assert_eq!(stored["ru"]["hello"], "Привет, {name}!");
}

// ---------------------------------------------------------------------------
// State machines (2.3c-2): AUT-010–AUT-012, AUT-011's timers.

/// The names of the issue's State values, sorted — what a machine governs.
async fn state_names(pool: &PgPool, actor: &Access, issue: &Issue) -> Vec<String> {
    let view = issues::get(pool, actor, issue.id).await.unwrap();
    let Some(found) = view.0.fields.iter().find(|f| f.field.field.name == "State") else {
        return Vec::new();
    };
    let Some(value) = &found.value else {
        return Vec::new();
    };
    let mut conn = pool.acquire().await.unwrap();
    let mut rows = prostor_store::value_sets::get_values(&mut *conn, value.refs())
        .await
        .unwrap();
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    rows.iter().map(|v| v.name.clone()).collect()
}

/// The State field's id and the id of one of its values, by name.
async fn state_ids(
    pool: &PgPool,
    actor: &Access,
    issue: &Issue,
    name: &str,
) -> (prostor_domain::FieldId, i64) {
    let view = issues::get(pool, actor, issue.id).await.unwrap();
    let found = view
        .0
        .fields
        .iter()
        .find(|f| f.field.field.name == "State")
        .unwrap();
    let field = found.field.id();
    let set = found.field.attached.set_id.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let rows = prostor_store::value_sets::values_of(&mut *conn, &[set])
        .await
        .unwrap();
    let value = rows
        .iter()
        .find(|v| v.name.eq_ignore_ascii_case(name))
        .unwrap();
    (field, value.id)
}

/// Sets the issue's State by value name, the way the field use case does.
async fn set_state(
    pool: &PgPool,
    actor: &Access,
    issue: &Issue,
    name: &str,
) -> Result<prostor_service::rules::Answer<issues::One>, Error> {
    let (field, value) = state_ids(pool, actor, issue, name).await;
    issues::set_field(
        pool,
        actor,
        Origin::Web,
        issue.id,
        field,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![
            value,
        ]))),
        false,
    )
    .await
}

/// A one-machine set attached to the project.
async fn machine_set(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    name: &str,
    text: &str,
) -> i64 {
    let set = aut::create(pool, actor.user(), actor, name, "Machines")
        .await
        .unwrap();
    aut::put_module(
        pool,
        actor.user(),
        actor,
        set.row.id,
        "machine",
        ModuleKind::StateMachine,
        text,
    )
    .await
    .unwrap();
    aut::attach(pool, actor.user(), actor, set.row.id, project)
        .await
        .unwrap();
    set.row.id
}

async fn timers_of(pool: &PgPool, issue: prostor_domain::IssueId) -> i64 {
    sqlx::query_scalar::<_, i64>("select count(*) from rule_timers where issue_id = $1")
        .bind(issue)
        .fetch_one(pool)
        .await
        .unwrap()
}

const GOVERNED: &str = "import { stateMachine } from 'prostor';
export default stateMachine({
  title: 'Governed states',
  field: 'State',
  states: [
    { name: 'New', initial: true, exit(ctx) { console.log('left New'); } },
    { name: 'In progress', enter(ctx) {
      if (!ctx.issue.summary.endsWith(' [started]')) {
        ctx.issue.summary = ctx.issue.summary + ' [started]';
      }
    } },
    { name: 'Fixed', terminal: true, enter(ctx) {
      if (!ctx.issue.summary.endsWith(' [fixed]')) {
        ctx.issue.summary = ctx.issue.summary + ' [fixed]';
      }
    } },
  ],
  transitions: [
    { name: 'start', from: 'New', to: 'In progress' },
    { name: 'finish', from: 'In progress', to: 'Fixed' },
  ],
});
";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_010_a_machine_governs_the_field_from_every_source() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "SM1").await;
    machine_set(pool, &actor, project, "governed", GOVERNED).await;

    // A new issue is given the initial state; the enter step ran its hook-less pass fine.
    let issue = new_issue(pool, &actor, project, "Governed").await;
    assert_eq!(state_names(pool, &actor, &issue).await, ["New".to_owned()]);

    // An undeclared transition is refused, the value unchanged, the reason given (AUT-010).
    let refused = set_state(pool, &actor, &issue, "Duplicate")
        .await
        .unwrap_err();
    assert!(
        format!("{refused:?}").contains("undeclared"),
        "the refusal says why: {refused:?}"
    );
    assert_eq!(state_names(pool, &actor, &issue).await, ["New".to_owned()]);

    // A declared transition lands and runs its hooks: exit → action → enter (AUT-010).
    set_state(pool, &actor, &issue, "In progress")
        .await
        .unwrap();
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert!(
        one.0.issue.summary.ends_with(" [started]"),
        "{:?}",
        one.0.issue.summary
    );
    set_state(pool, &actor, &issue, "Fixed").await.unwrap();
    assert_eq!(
        state_names(pool, &actor, &issue).await,
        ["Fixed".to_owned()]
    );
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert!(
        one.0.issue.summary.ends_with(" [fixed]"),
        "{:?}",
        one.0.issue.summary
    );

    // A terminal state starts nothing.
    let refused = set_state(pool, &actor, &issue, "New").await.unwrap_err();
    assert!(
        format!("{refused:?}").contains("undeclared"),
        "the terminal state refuses: {refused:?}"
    );

    // Automation is a source like any other: a rule writing an undeclared value is refused and
    // the whole transaction rolls back.
    let writes_blindly = "import { onChange } from 'prostor';
export default onChange({
  title: 'Writes blindly',
  guard(ctx) { return !ctx.flags.new; },
  run(ctx) { ctx.issue.set('State', 'Obsolete'); },
});
";
    marker_set(pool, &actor, project, "blind", writes_blindly).await;
    let other = new_issue(pool, &actor, project, "To be blocked").await;
    let refused = issues::update(
        pool,
        &actor,
        Origin::Web,
        other.id,
        IssueChange {
            description: Some("A body that never lands".to_owned()),
            text_version: Some(other.text_version),
            ..IssueChange::default()
        },
    )
    .await
    .unwrap_err();
    assert!(
        format!("{refused:?}").contains("undeclared"),
        "the rule's write is refused: {refused:?}"
    );
    let one = issues::get(pool, &actor, other.id).await.unwrap();
    assert_eq!(one.0.issue.description, "The body");
    assert_eq!(state_names(pool, &actor, &other).await, ["New".to_owned()]);
}

/// aut_010: the field's control asks the options and gets the machine's list: from the state
/// the issue holds, its transitions, each with the value the choice saves. The list follows
/// the state, and the terminal one offers nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_010_the_options_of_a_governed_field_are_its_transitions() {
    use prostor_service::issues::{options, values};
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "SM7").await;
    machine_set(pool, &actor, project, "options", GOVERNED).await;
    let issue = new_issue(pool, &actor, project, "Listed").await;
    let mut conn = pool.acquire().await.unwrap();
    let state = values::of_project(&mut conn, project)
        .await
        .unwrap()
        .0
        .iter()
        .find(|field| field.field.name == "State")
        .unwrap()
        .id();
    conn.close().await.unwrap();

    async fn steps(
        pool: &PgPool,
        actor: &Access,
        issue: prostor_domain::IssueId,
        state: prostor_domain::FieldId,
        text: &str,
    ) -> (bool, Vec<(Option<String>, String)>) {
        let found = options::field_options(pool, actor, issue, state, text, 20)
            .await
            .unwrap();
        (
            found.governed,
            found
                .transitions
                .into_iter()
                .map(|step| (step.name, step.value.name))
                .collect(),
        )
    }

    // From the initial state: the one transition that leaves it.
    assert_eq!(
        steps(pool, &actor, issue.id, state, "").await,
        (
            true,
            vec![(Some("start".to_owned()), "In progress".to_owned())]
        )
    );
    // The search reads the transition's name and the state it lands on.
    assert_eq!(
        steps(pool, &actor, issue.id, state, "Prog").await.1.len(),
        1
    );
    assert!(
        steps(pool, &actor, issue.id, state, "finish")
            .await
            .1
            .is_empty()
    );
    // The list follows the state; the terminal one offers nothing.
    set_state(pool, &actor, &issue, "In progress")
        .await
        .unwrap();
    assert_eq!(
        steps(pool, &actor, issue.id, state, "").await,
        (true, vec![(Some("finish".to_owned()), "Fixed".to_owned())])
    );
    set_state(pool, &actor, &issue, "Fixed").await.unwrap();
    assert_eq!(
        steps(pool, &actor, issue.id, state, "").await,
        (true, Vec::<(Option<String>, String)>::new())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_010_a_conditions_false_leaves_the_value_with_a_reason() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "SM2").await;
    let guarded = "import { stateMachine } from 'prostor';
export default stateMachine({
  title: 'Guarded',
  field: 'State',
  states: [
    { name: 'New', initial: true },
    { name: 'Fixed', terminal: true },
  ],
  transitions: [
    { name: 'quick', from: 'New', to: 'Fixed',
      when(ctx) { return ctx.issue.summary.includes('hurry'); } },
  ],
});
";
    machine_set(pool, &actor, project, "guarded", guarded).await;
    let issue = new_issue(pool, &actor, project, "Take your time").await;

    let refused = set_state(pool, &actor, &issue, "Fixed").await.unwrap_err();
    assert!(
        format!("{refused:?}").contains("condition"),
        "the refusal names the condition: {refused:?}"
    );
    assert_eq!(state_names(pool, &actor, &issue).await, ["New".to_owned()]);

    // The condition reads the issue as it stands: with the word, the transition takes.
    issues::update(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        IssueChange {
            summary: Some("hurry now".to_owned()),
            text_version: Some(issue.text_version),
            ..IssueChange::default()
        },
    )
    .await
    .unwrap();
    set_state(pool, &actor, &issue, "Fixed").await.unwrap();
    assert_eq!(
        state_names(pool, &actor, &issue).await,
        ["Fixed".to_owned()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_010_the_initial_state_is_given_to_a_new_issue() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "SM3").await;
    machine_set(pool, &actor, project, "initial", GOVERNED).await;

    // The probe gives the field and value ids; a new issue naming a state the machine does not
    // know is brought to the initial state instead.
    let probe = new_issue(pool, &actor, project, "Probe").await;
    let (field, duplicate) = state_ids(pool, &actor, &probe, "Duplicate").await;
    let made = issues::create(
        pool,
        &actor,
        Origin::Web,
        NewIssue {
            project,
            summary: "Started foreign".to_owned(),
            description: "The body".to_owned(),
            fields: vec![issues::FieldInput {
                field,
                value: Some(prostor_domain::issues::values::Input::Ids(vec![duplicate])),
            }],
            publish: true,
            ..NewIssue::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        state_names(pool, &actor, &made.done.0.issue).await,
        ["New".to_owned()]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_011_a_timed_transition_fires_once_as_the_system_user() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    aut::ensure_system(pool).await.unwrap();
    let project = project(pool, &actor, "SM4").await;
    let expiring = "import { stateMachine } from 'prostor';
export default stateMachine({
  title: 'Expiring',
  field: 'State',
  states: [
    { name: 'New', initial: true },
    { name: 'Fixed', terminal: true, enter(ctx) {
      if (!ctx.issue.summary.endsWith(' [expired]')) {
        ctx.issue.summary = ctx.issue.summary + ' [expired]';
      }
    } },
  ],
  transitions: [
    { name: 'expire', from: 'New', to: 'Fixed', after: '1s' },
  ],
});
";
    machine_set(pool, &actor, project, "expiring", expiring).await;
    let issue = new_issue(pool, &actor, project, "Will expire").await;

    // The timer is persistent from the moment the initial state was entered (AUT-011).
    assert_eq!(timers_of(pool, issue.id).await, 1);

    // The ticker queues the due firing as a job of its own kind (§7.2's door).
    let queued = aut::tick(pool, OffsetDateTime::now_utc() + time::Duration::seconds(5))
        .await
        .unwrap();
    assert_eq!(queued, 1, "one due timer queued");

    let own = pool.clone();
    let mut handlers = prostor_store::jobs::Handlers::new();
    handlers.add::<aut::TimerFire, _, _>(move |context, job| {
        let pool = own.clone();
        async move { aut::run_timer(&pool, &context, job).await }
    });
    let runner = prostor_store::jobs::Runner::start(
        pool.clone(),
        handlers,
        prostor_store::jobs::RunnerConfig {
            workers: 1,
            poll_interval: Duration::from_millis(50),
            ..prostor_store::jobs::RunnerConfig::default()
        },
        None,
    );

    // It fires once, as the automation account (AUT-011, AUT-016).
    let mut fired = false;
    for _ in 0..200 {
        if state_names(pool, &actor, &issue)
            .await
            .first()
            .is_some_and(|n| n == "Fixed")
        {
            fired = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    runner.shutdown().await;
    assert!(fired, "the timer fired");
    assert_eq!(
        timers_of(pool, issue.id).await,
        0,
        "not re-armed: Fixed has no timers"
    );

    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert!(one.0.issue.summary.ends_with(" [expired]"));
    let mut conn = pool.acquire().await.unwrap();
    let automation = prostor_store::users::find_by_login(&mut conn, aut::SYSTEM_LOGIN)
        .await
        .unwrap()
        .unwrap()
        .user
        .id;
    assert_eq!(one.0.issue.updated_by, Some(automation));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_011_a_self_transition_re_arms_its_timer() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    aut::ensure_system(pool).await.unwrap();
    let project = project(pool, &actor, "SM5").await;
    let nagging = "import { stateMachine } from 'prostor';
export default stateMachine({
  title: 'Nagging',
  field: 'State',
  states: [{ name: 'New', initial: true }],
  transitions: [
    { name: 'nag', from: 'New', to: 'New', after: '1s',
      run(ctx) {
        if (!ctx.issue.summary.endsWith(' [nag]')) {
          ctx.issue.summary = ctx.issue.summary + ' [nag]';
        }
      } },
  ],
});
";
    machine_set(pool, &actor, project, "nagging", nagging).await;
    let issue = new_issue(pool, &actor, project, "Reminded").await;
    assert_eq!(timers_of(pool, issue.id).await, 1);

    aut::tick(pool, OffsetDateTime::now_utc() + time::Duration::seconds(5))
        .await
        .unwrap();
    let own = pool.clone();
    let mut handlers = prostor_store::jobs::Handlers::new();
    handlers.add::<aut::TimerFire, _, _>(move |context, job| {
        let pool = own.clone();
        async move { aut::run_timer(&pool, &context, job).await }
    });
    let runner = prostor_store::jobs::Runner::start(
        pool.clone(),
        handlers,
        prostor_store::jobs::RunnerConfig {
            workers: 1,
            poll_interval: Duration::from_millis(50),
            ..prostor_store::jobs::RunnerConfig::default()
        },
        None,
    );
    let mut fired = false;
    for _ in 0..200 {
        let one = issues::get(pool, &actor, issue.id).await.unwrap();
        if one.0.issue.summary.ends_with(" [nag]") {
            fired = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    runner.shutdown().await;
    assert!(fired, "the periodic reminder fired");
    // The self-transition re-entered its source state: the timer stands again, replaced, not
    // duplicated.
    assert_eq!(timers_of(pool, issue.id).await, 1);
    assert_eq!(state_names(pool, &actor, &issue).await, ["New".to_owned()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_012_a_selector_picks_the_machine_and_resets_foreign_states() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "SM6").await;
    let typed = "import { stateMachine } from 'prostor';
export default stateMachine({
  title: 'Typed',
  field: 'State',
  selector: 'Type',
  states: [
    { name: 'New', initial: true },
    { name: 'Fixed', terminal: true },
  ],
  transitions: [{ name: 'close', from: 'New', to: 'Fixed' }],
  variants: [{
    for: 'Task',
    states: [
      { name: 'Reopened', initial: true },
      { name: 'Fixed', terminal: true },
    ],
    transitions: [{ name: 'close', from: 'Reopened', to: 'Fixed' }],
  }],
});
";
    machine_set(pool, &actor, project, "typed", typed).await;

    let issue = new_issue(pool, &actor, project, "Typed issue").await;
    // The template's default type is Task: the variant governs from creation, and its initial
    // state is what the issue holds (AUT-012).
    assert_eq!(
        state_names(pool, &actor, &issue).await,
        ["Reopened".to_owned()]
    );

    // The Type field's id, through the view.
    let view = issues::get(pool, &actor, issue.id).await.unwrap();
    let type_field = view
        .0
        .fields
        .iter()
        .find(|f| f.field.field.name == "Type")
        .unwrap()
        .field
        .id();
    let task = {
        let set = view
            .0
            .fields
            .iter()
            .find(|f| f.field.field.name == "Type")
            .and_then(|f| f.field.attached.set_id)
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        prostor_store::value_sets::values_of(&mut *conn, &[set])
            .await
            .unwrap()
            .iter()
            .find(|v| v.name == "Task")
            .unwrap()
            .id
    };

    // Selecting the Task type resets the foreign state to the variant's initial (AUT-012).
    issues::set_field(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        type_field,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![task]))),
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        state_names(pool, &actor, &issue).await,
        ["Reopened".to_owned()],
        "the variant's initial replaced the foreign state"
    );

    // The variant governs now: New is not one of its states.
    let refused = set_state(pool, &actor, &issue, "New").await.unwrap_err();
    assert!(
        format!("{refused:?}").contains("undeclared"),
        "the variant refuses: {refused:?}"
    );
    set_state(pool, &actor, &issue, "Fixed").await.unwrap();

    // Back to the default machine: Fixed is one of its states, so it stands.
    let feature = {
        let mut conn = pool.acquire().await.unwrap();
        let view = issues::get(pool, &actor, issue.id).await.unwrap();
        let set = view
            .0
            .fields
            .iter()
            .find(|f| f.field.field.name == "Type")
            .and_then(|f| f.field.attached.set_id)
            .unwrap();
        prostor_store::value_sets::values_of(&mut *conn, &[set])
            .await
            .unwrap()
            .iter()
            .find(|v| v.name == "Feature")
            .unwrap()
            .id
    };
    issues::set_field(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        type_field,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![
            feature,
        ]))),
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        state_names(pool, &actor, &issue).await,
        ["Fixed".to_owned()]
    );
}

// --- 2.3c-3: action rules and the removal trigger (AUT-004, AUT-007–AUT-009, CMD-022) ---

/// A set with one module of any kind, attached to the project.
async fn rule_set(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    machine_name: &str,
    module: &str,
    kind: ModuleKind,
    text: &str,
) -> i64 {
    let set = aut::create(pool, actor.user(), actor, machine_name, "Rules")
        .await
        .unwrap();
    aut::put_module(pool, actor.user(), actor, set.row.id, module, kind, text)
        .await
        .unwrap();
    aut::attach(pool, actor.user(), actor, set.row.id, project)
        .await
        .unwrap();
    set.row.id
}

/// A project member: the daily-work role of a project — the person an action is for.
async fn member(pool: &PgPool, admin: &Access, username: &str, of: ProjectId) -> Access {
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
    let role = prostor_store::roles::builtin_id(pool, PredefinedRole::ProjectMember.key())
        .await
        .unwrap()
        .unwrap();
    roles::assign(pool, admin, role, Holder::User(user), &[Some(of)])
        .await
        .unwrap();
    access::load(pool, user).await.unwrap()
}

/// The log lines of one set, as text.
async fn log_lines(pool: &PgPool, actor: &Access, set: i64) -> Vec<String> {
    aut::log(pool, actor, set, None, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.message)
        .collect()
}

/// aut_004: a removal fires only the rules that opted in — the plain rule never runs on the
/// delete, the opted-in one sees `being removed`, and its blocking check vetoes the deletion.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_004_the_removal_trigger_fires_opted_in_rules_and_a_check_vetoes_the_delete() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "REM").await;
    let plain = rule_set(
        pool,
        &actor,
        project,
        "removal-plain",
        "plain",
        ModuleKind::OnChange,
        "import { onChange } from 'prostor';
export default onChange({ title: 'Plain', run(ctx) { console.log('plain ran'); } });
",
    )
    .await;
    let veto = rule_set(
        pool,
        &actor,
        project,
        "removal-veto",
        "veto",
        ModuleKind::OnChange,
        "import { onChange } from 'prostor';
export default onChange({
  title: 'No deleting',
  onRemove: true,
  run(ctx) {
    console.log('veto sees removed=' + ctx.flags.removed);
    if (ctx.flags.removed) ctx.block('nobody deletes here');
  },
});
",
    )
    .await;
    let issue = new_issue(pool, &actor, project, "To delete").await;

    // The veto rolls the whole deletion back: the refusal carries the rule's message and the
    // issue is still there.
    let refused = issues::delete(pool, &actor, Origin::Web, issue.id).await;
    assert!(
        refused
            .unwrap_err()
            .to_string()
            .contains("nobody deletes here"),
        "the blocking check vetoes the delete"
    );
    assert!(issues::get(pool, &actor, issue.id).await.is_ok());
    let lines = log_lines(pool, &actor, veto).await;
    assert!(
        lines.iter().any(|line| line.contains("removed=true")),
        "the opted-in rule saw the removal: {lines:?}"
    );
    // The plain rule, without the opt-in, never ran on the deletion.
    let lines = log_lines(pool, &actor, plain).await;
    assert!(
        !lines
            .iter()
            .any(|line| line.contains("plain sees removed=true")),
        "a removal fires no change-only rule: {lines:?}"
    );

    // Without the veto (a new issue, the veto detached) the opted-in rule still fires and the
    // deletion goes through.
    aut::detach(pool, actor.user(), &actor, veto, project)
        .await
        .unwrap();
    let issue = new_issue(pool, &actor, project, "To delete too").await;
    issues::delete(pool, &actor, Origin::Web, issue.id)
        .await
        .unwrap();
}

/// aut_007, aut_008: what the «Ещё» menus list (2.3d-3) and the run they call — over the issue
/// or over one of its comments; a false guard hides the item, another issue's comment is not
/// found, and the value the action asks for must come.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_007_the_menus_list_what_the_guard_allows_and_run_over_the_entity() {
    use prostor_service::automation::action::{self, Target};
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let elsewhere = project(pool, &actor, "MENO").await;
    let project = project(pool, &actor, "MENU").await;
    rule_set(
        pool,
        &actor,
        project,
        "menus",
        "shout",
        ModuleKind::Action,
        "import { action } from 'prostor';
export default action({
  title: 'Shout',
  command: 'shout',
  guard(ctx) { return ctx.issue.summary !== 'quiet'; },
  input: { type: 'string', label: 'What to shout' },
  run(ctx) { ctx.issue.summary = ctx.issue.summary + ' ' + ctx.input; },
});
",
    )
    .await;
    let issue = new_issue(pool, &actor, project, "Loud").await;
    let quiet = new_issue(pool, &actor, project, "quiet").await;
    let other = new_issue(pool, &actor, project, "Other").await;
    let comment = |of| {
        let pool = pool.clone();
        let actor = actor.clone();
        async move {
            prostor_service::comments::create(
                &pool,
                &actor,
                Origin::Web,
                of,
                prostor_service::comments::NewComment {
                    text: "The comment".to_owned(),
                    ..prostor_service::comments::NewComment::default()
                },
            )
            .await
            .unwrap()
            .done
            .0
            .comment
            .id
        }
    };
    let own = comment(issue.id).await;
    let foreign = comment(other.id).await;
    let shout = |target: Target, input: Option<serde_json::Value>| {
        let pool = pool.clone();
        let actor = actor.clone();
        async move { action::run_within_issue(&pool, &actor, issue.id, target, "shout", input).await }
    };
    let summary = || async {
        issues::get(pool, &actor, issue.id)
            .await
            .unwrap()
            .0
            .issue
            .summary
    };

    // The list is the project's actions whose guard allows the issue, with what they ask for.
    let listed = action::listed(pool, &actor, issue.id).await.unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|item| (item.title.as_str(), item.word.as_str()))
            .collect::<Vec<_>>(),
        [("Shout", "shout")]
    );
    assert_eq!(
        listed[0]
            .input
            .as_ref()
            .map(|asked| (asked.kind.as_str(), asked.label.as_deref())),
        Some(("string", Some("What to shout")))
    );
    assert!(
        action::listed(pool, &actor, quiet.id)
            .await
            .unwrap()
            .is_empty(),
        "a false guard hides the item"
    );
    // A person who cannot change the issue gets nothing to run.
    let outsider = member(pool, &actor, "Outsider", elsewhere).await;
    match action::listed(pool, &outsider, issue.id).await {
        Ok(listed) => assert!(listed.is_empty(), "{listed:?}"),
        Err(Error::NotFound(_)) => {}
        other => panic!("nothing to run for an outsider: {other:?}"),
    }

    // The run the menus call: over the issue, with the value the action asked for.
    let answer = shout(Target::Issue(issue.id), Some(serde_json::json!("louder")))
        .await
        .unwrap();
    assert!(answer.applied);
    assert_eq!(summary().await, "Loud louder");

    // Over a comment of the issue.
    let answer = shout(Target::Comment(own), Some(serde_json::json!("again")))
        .await
        .unwrap();
    assert!(answer.applied);
    assert_eq!(summary().await, "Loud louder again");

    // A comment of another issue is not found; a missing value is refused — nothing runs.
    assert!(matches!(
        shout(Target::Comment(foreign), Some(serde_json::json!("no"))).await,
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        shout(Target::Issue(issue.id), None).await,
        Err(Error::Refused(_))
    ));
    assert_eq!(summary().await, "Loud louder again");
}

/// aut_007: the action runs once per issue as the invoking user, in the request's transaction;
/// a false guard means the action does not apply — the word leaves the single issue's
/// completion and the apply skips the issue without failing it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_007_an_action_runs_as_the_invoking_user_and_a_false_guard_skips() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let elsewhere = project(pool, &actor, "OUT").await;
    let project = project(pool, &actor, "ACT").await;
    rule_set(
        pool,
        &actor,
        project,
        "actions",
        "shout",
        ModuleKind::Action,
        "import { action } from 'prostor';
export default action({
  title: 'Shout',
  command: 'shout',
  guard(ctx) { return ctx.issue.summary !== 'quiet'; },
  run(ctx) {
    ctx.issue.summary = ctx.issue.summary + (ctx.silent ? ' [quiet]' : ' [shouted]');
    ctx.message('shouted');
  },
});
",
    )
    .await;
    let issue = new_issue(pool, &actor, project, "Loud").await;
    let quiet = new_issue(pool, &actor, project, "quiet").await;

    // The word applies as a command: once per issue, its writes and messages in the answer.
    let answer = commands::apply(
        pool,
        &actor,
        Origin::Web,
        &commands::ApplyInput {
            text: "shout".to_owned(),
            issues: vec![issue.id],
            ..commands::ApplyInput::default()
        },
    )
    .await
    .unwrap();
    assert!(answer.issues[0].ok, "{:?}", answer.issues[0].problem);
    assert!(
        answer
            .plan
            .operations
            .iter()
            .any(|planned| matches!(planned.operation, commands::Operation::Action { .. }))
    );
    assert!(
        answer.issues[0]
            .messages
            .iter()
            .any(|message| message.code == "shouted"),
        "the rule's message rides the answer"
    );
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert_eq!(one.0.issue.summary, "Loud [shouted]");

    // A silent command tells the action so (AUT-007): the rule decides what it keeps to itself.
    let answer = commands::apply(
        pool,
        &actor,
        Origin::Web,
        &commands::ApplyInput {
            text: "shout".to_owned(),
            issues: vec![issue.id],
            silent: true,
            ..commands::ApplyInput::default()
        },
    )
    .await
    .unwrap();
    assert!(answer.issues[0].ok, "{:?}", answer.issues[0].problem);
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert_eq!(one.0.issue.summary, "Loud [shouted] [quiet]");

    // The guard refuses the quiet issue: the apply stands, nothing happened.
    let answer = commands::apply(
        pool,
        &actor,
        Origin::Web,
        &commands::ApplyInput {
            text: "shout".to_owned(),
            issues: vec![quiet.id],
            ..commands::ApplyInput::default()
        },
    )
    .await
    .unwrap();
    assert!(answer.issues[0].ok);
    let one = issues::get(pool, &actor, quiet.id).await.unwrap();
    assert_eq!(one.0.issue.summary, "quiet");

    // An action is the invoking user's own act: a person who cannot change the issue does not
    // run it — the plan says so before anything, and nothing happens.
    let outsider = member(pool, &actor, "Outsider", elsewhere).await;
    let answer = commands::apply(
        pool,
        &outsider,
        Origin::Web,
        &commands::ApplyInput {
            text: "shout".to_owned(),
            issues: vec![issue.id],
            ..commands::ApplyInput::default()
        },
    )
    .await
    .unwrap();
    assert!(
        answer
            .plan
            .problems
            .iter()
            .any(|problem| problem.code == CommandCode::CmdNoPermission),
        "{:?}",
        answer.plan.problems
    );
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert_eq!(one.0.issue.summary, "Loud [shouted] [quiet]");

    // The guard answers per issue: the service says so, and the completion follows.
    let verdicts = prostor_service::automation::action::guards(pool, &actor, project, quiet.id)
        .await
        .unwrap();
    assert!(
        verdicts.values().all(|allowed| !allowed),
        "the guard refuses the quiet issue: {verdicts:?}"
    );
    let offered = |issue| {
        let pool = pool.clone();
        let actor = actor.clone();
        async move {
            let found = prostor_service::assist::commands(
                &pool,
                &actor,
                &prostor_service::assist::CommandAssist {
                    text: String::new(),
                    caret: 0,
                    issues: vec![issue],
                    query: None,
                    project: None,
                    hide_resolved: false,
                    comment: None,
                    action_input: None,
                    time_zone: None,
                },
            )
            .await
            .unwrap();
            found
                .suggestions
                .iter()
                .any(|s| s.text == "shout" && s.group == prostor_query::completion::Group::Action)
        }
    };
    assert!(offered(issue.id).await, "the guard allows: the word shows");
    assert!(
        !offered(quiet.id).await,
        "the guard refuses: the word leaves the completion"
    );
}

/// aut_008: actions run over issue comments and attachments too, with the entity as the
/// target — the article targets wait for their entities (2.6).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_008_actions_target_comments_and_attachments() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "TGT").await;
    rule_set(
        pool,
        &actor,
        project,
        "targets",
        "note",
        ModuleKind::Action,
        "import { action } from 'prostor';
export default action({
  title: 'Note the target',
  command: 'note-target',
  run(ctx) { console.log('target=' + ctx.target.type); ctx.issue.addTag('target-' + ctx.target.type); },
});
",
    )
    .await;
    let issue = new_issue(pool, &actor, project, "Targeted").await;
    let comment = prostor_service::comments::create(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        prostor_service::comments::NewComment {
            text: "The comment".to_owned(),
            ..prostor_service::comments::NewComment::default()
        },
    )
    .await
    .unwrap();

    // Over a comment: the run sees the comment as its target and writes through the issue.
    let answer = prostor_service::automation::action::run(
        pool,
        &actor,
        prostor_service::automation::action::Target::Comment(comment.done.0.comment.id),
        "note-target",
        None,
    )
    .await
    .unwrap();
    assert!(answer.applied);
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    let tags: Vec<String> = one.0.tags.iter().map(|t| t.name.clone()).collect();
    assert!(
        tags.iter().any(|name| name == "target-comment"),
        "the comment action tagged the issue: {tags:?}"
    );

    // Over an attachment: a row is enough — the target is what the run reads.
    let attachment = sqlx::query_scalar::<_, i64>(
        "insert into attachments (issue_id, author_id, name, size, content_type, sha256,
         storage_key, secret)
         values ($1, $2, 'notes.txt', 4, 'text/plain', decode('00', 'hex'), 'k',
         decode('00', 'hex'))
         returning id",
    )
    .bind(issue.id)
    .bind(actor.user())
    .fetch_one(pool)
    .await
    .unwrap();
    let answer = prostor_service::automation::action::run(
        pool,
        &actor,
        prostor_service::automation::action::Target::Attachment(attachment),
        "note-target",
        None,
    )
    .await
    .unwrap();
    assert!(answer.applied);
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    let tags: Vec<String> = one.0.tags.iter().map(|t| t.name.clone()).collect();
    assert!(
        tags.iter().any(|name| name == "target-attachment"),
        "the attachment action tagged the issue: {tags:?}"
    );
}

/// aut_009: an action may ask for exactly one value; it reaches the run as `ctx.input`, and a
/// missing value is a plan problem before anything runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_009_the_input_value_reaches_the_action() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "INP").await;
    rule_set(
        pool,
        &actor,
        project,
        "inputs",
        "label",
        ModuleKind::Action,
        "import { action } from 'prostor';
export default action({
  title: 'Label',
  command: 'label-with',
  input: { type: 'string', label: 'The label' },
  run(ctx) { ctx.issue.summary = ctx.issue.summary + ' [' + ctx.input + ']'; },
});
",
    )
    .await;
    let issue = new_issue(pool, &actor, project, "Labelled").await;

    // Without the value the plan says so and nothing runs.
    let answer = commands::apply(
        pool,
        &actor,
        Origin::Web,
        &commands::ApplyInput {
            text: "label-with".to_owned(),
            issues: vec![issue.id],
            ..commands::ApplyInput::default()
        },
    )
    .await
    .unwrap();
    let expected = answer
        .plan
        .problems
        .iter()
        .find(|problem| problem.code == CommandCode::CmdValueExpected)
        .unwrap_or_else(|| panic!("{:?}", answer.plan.problems));
    // The dialog asks under the line: the problem names what the action wants.
    assert_eq!(
        expected.params.get("kind").map(String::as_str),
        Some("string")
    );
    assert_eq!(
        expected.params.get("label").map(String::as_str),
        Some("The label")
    );
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert_eq!(one.0.issue.summary, "Labelled");

    // A value of the wrong shape is a plan problem too: the declared kind is a contract.
    let answer = commands::apply(
        pool,
        &actor,
        Origin::Web,
        &commands::ApplyInput {
            text: "label-with".to_owned(),
            issues: vec![issue.id],
            action_input: Some(serde_json::json!(42)),
            ..commands::ApplyInput::default()
        },
    )
    .await
    .unwrap();
    assert!(
        answer
            .plan
            .problems
            .iter()
            .any(|problem| problem.code == CommandCode::CmdWrongKind),
        "{:?}",
        answer.plan.problems
    );

    // With it, the run sees the value as it was collected.
    let answer = commands::apply(
        pool,
        &actor,
        Origin::Web,
        &commands::ApplyInput {
            text: "label-with".to_owned(),
            issues: vec![issue.id],
            action_input: Some(serde_json::json!("urgent")),
            ..commands::ApplyInput::default()
        },
    )
    .await
    .unwrap();
    assert!(answer.issues[0].ok, "{:?}", answer.issues[0].problem);
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert_eq!(one.0.issue.summary, "Labelled [urgent]");
}

/// cmd_022: the action words are unique across the whole instance — a duplicate fails its own
/// set's save — and the generic `action` prefix reaches a word the vocabulary owns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cmd_022_command_words_are_unique_across_the_instance() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "WRD").await;
    rule_set(
        pool,
        &actor,
        project,
        "words-one",
        "first",
        ModuleKind::Action,
        "import { action } from 'prostor';
export default action({ title: 'First', command: 'check-it', run(ctx) {} });
",
    )
    .await;

    // A second set declaring the same word does not save clean: the problem names the word
    // and the other set (AUT-014's instance-wide half).
    let second = aut::create(pool, actor.user(), &actor, "words-two", "Second")
        .await
        .unwrap();
    let view = aut::put_module(
        pool,
        actor.user(),
        &actor,
        second.row.id,
        "second",
        ModuleKind::Action,
        "import { action } from 'prostor';
export default action({ title: 'Second', command: 'check-it', run(ctx) {} });
",
    )
    .await
    .unwrap();
    assert!(
        view.outcome
            .problems
            .iter()
            .any(|problem| problem.message.contains("check-it")
                && problem.message.contains("words-one")),
        "the duplicate word is a problem of this set's module: {:?}",
        view.outcome.problems
    );

    // The generic prefix runs the word (`action check-it` = `check-it`).
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        second.row.id,
        "second",
        ModuleKind::Action,
        "import { action } from 'prostor';
export default action({ title: 'Second', command: 'other-word', run(ctx) { ctx.message('ran'); } });
",
    )
    .await
    .unwrap();
    aut::attach(pool, actor.user(), &actor, second.row.id, project)
        .await
        .unwrap();
    let issue = new_issue(pool, &actor, project, "Prefixed").await;
    let answer = commands::apply(
        pool,
        &actor,
        Origin::Web,
        &commands::ApplyInput {
            text: "action other-word".to_owned(),
            issues: vec![issue.id],
            ..commands::ApplyInput::default()
        },
    )
    .await
    .unwrap();
    assert!(answer.issues[0].ok, "{:?}", answer.issues[0].problem);
    assert!(
        answer.issues[0]
            .messages
            .iter()
            .any(|message| message.code == "ran"),
        "the prefixed form ran the action"
    );
}

// ---------------------------------------------------------------------------
// The built-in sets, batch 1 (2.3e-1, §8.4): the twelve simple on-change sets
// ship inert (attached nowhere), speak through their catalogs, and show
// needs-setup where their requirements go unmet. Tests run in the English
// instance, so the English catalog answers.

/// Seeds the shipped sets and returns one by its machine name.
/// A listener that answers `500` to the first request and `200` to every later one, telling
/// each request's head and body as it goes (AUT-102's retry): the channel names what arrived.
async fn flaky_listener() -> (String, tokio::sync::mpsc::Receiver<String>) {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (seen_tx, seen_rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(async move {
        for attempt in 0..8 {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 8192];
            loop {
                let read = socket.read(&mut chunk).await.unwrap_or(0);
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
                if headers_done(&String::from_utf8_lossy(&buffer)) {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&buffer).into_owned();
            let answer = if attempt == 0 {
                "HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            } else {
                "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"
            };
            let _ = socket.write_all(answer.as_bytes()).await;
            let _ = socket.shutdown().await;
            let mut seen = text.split("\r\n").map(str::to_owned).collect::<Vec<_>>();
            if let Some(body) = seen.pop() {
                seen.push(format!("body {body}"));
            }
            let _ = seen_tx.send(seen.join("\n")).await;
        }
    });
    (address, seen_rx)
}

/// A runner of one worker with the webhook kind's handler, as the server registers it, and the
/// retry delay the tests can live with.
fn webhook_runner(pool: &PgPool) -> prostor_store::jobs::Runner {
    let handler_pool = pool.clone();
    let mut handlers = prostor_store::jobs::Handlers::new();
    handlers.add::<aut::WebhookDelivery, _, _>(move |_context, job| {
        let pool = handler_pool.clone();
        async move { aut::webhooks::deliver(&pool, job).await }
    });
    prostor_store::jobs::Runner::start(
        pool.clone(),
        handlers,
        prostor_store::jobs::RunnerConfig {
            workers: 1,
            poll_interval: Duration::from_millis(50),
            retry_base: Duration::from_millis(100),
            ..prostor_store::jobs::RunnerConfig::default()
        },
        None,
    )
}

/// AUT-102 (§8.5): an attached outgoing-webhooks set posts the event's JSON to the project's
/// list, the shared token rides its header, a failing address is retried, and every attempt
/// lands in the rule log.
#[tokio::test(flavor = "multi_thread")]
async fn aut_102_webhooks_deliver_with_retries() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "HOOK").await;
    prostor_service::automation::http::set_shared(true);
    let key = prostor_domain::secret::Key::from([9u8; 32]);
    prostor_service::automation::set_secret_key(prostor_domain::secret::Key::clone(&key));
    let (address, mut seen) = flaky_listener().await;
    let set = attach_builtin(pool, &actor, project, "outgoing-webhooks").await;
    aut::put_settings(
        pool,
        actor.user(),
        &actor,
        set,
        Some(project),
        &[
            (
                "urls-created".to_owned(),
                aut::SettingInput::Plain(serde_json::json!(address)),
            ),
            (
                "token".to_owned(),
                aut::SettingInput::Secret("a-shared-token-of-32-characters!".to_owned()),
            ),
        ],
        Some(&key),
    )
    .await
    .unwrap();
    let issue = new_issue(pool, &actor, project, "Something happened").await;

    let _runner = webhook_runner(pool);
    let mut attempts = Vec::new();
    for _ in 0..200 {
        while let Ok(line) = seen.try_recv() {
            attempts.push(line);
        }
        if attempts.len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        attempts.len() >= 2,
        "the delivery retried after the failure; saw {attempts:?}"
    );
    assert!(attempts[0].starts_with("POST /"), "{:?}", attempts[0]);
    assert!(
        attempts.iter().any(|line| line
            .to_ascii_lowercase()
            .contains("x-prostor-token: a-shared-token-of-32-characters!")),
        "the token rides the header: {attempts:?}"
    );
    let body = attempts[1]
        .split_once("body ")
        .map(|(_, body)| body)
        .unwrap_or_default();
    let payload: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(payload["event"], "issue.created");
    assert_eq!(payload["issue"]["summary"], "Something happened");
    assert_eq!(payload["actor"]["login"], "admin");
    // Every attempt is logged per delivery (§8.5). The listener names a request before its
    // answer has travelled back, so the retry's line is waited for like the request was.
    let mut lines = Vec::new();
    for _ in 0..200 {
        let mut conn = pool.acquire().await.unwrap();
        lines = prostor_store::automation::log_where(&mut *conn, set, None, None, None, 50)
            .await
            .unwrap();
        drop(conn);
        if lines.iter().any(|line| line.message.contains("HTTP 200")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let messages = || {
        lines
            .iter()
            .map(|line| line.message.as_str())
            .collect::<Vec<_>>()
    };
    assert!(
        lines.iter().any(|line| line.message.contains("HTTP 500")),
        "the failed attempt is in the log: {:?}",
        messages()
    );
    assert!(
        lines.iter().any(|line| line.message.contains("HTTP 200")),
        "the retry is in the log: {:?}",
        messages()
    );
    let _ = issue;
}

/// AUT-029: restoring a modified built-in resets it to the shipped definition — the override
/// and the added module go, the digest matches again.
#[tokio::test(flavor = "multi_thread")]
async fn aut_029_restore_resets_a_modified_builtin() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let set = builtin(pool, "clear-fix-versions").await;
    // A local override and a module the shipped set does not name: both count as a change.
    let module = "import { onChange } from 'prostor';
export default onChange({
  title: 'Extra',
  run(ctx) { if (ctx.issue.summary === 'never') ctx.message('x', {}); },
});
";
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        set,
        "extra",
        ModuleKind::OnChange,
        module,
    )
    .await
    .unwrap();
    let before = aut::get(pool, &actor, set).await.unwrap();
    assert!(before.modified, "the built-in counts as modified");
    assert!(before.modules.iter().any(|m| m.name == "extra"));

    let restored = aut::restore(pool, actor.user(), &actor, &[]).await.unwrap();
    assert_eq!(restored, vec![set], "restore-all names the modified one");
    let after = aut::get(pool, &actor, set).await.unwrap();
    assert!(!after.modified, "the shipped definition stands again");
    assert!(
        !after.modules.iter().any(|m| m.name == "extra"),
        "the added module is gone"
    );
}

/// AUT-088 with AUT-057: the Slack set posts its notice to the per-project secret URL, and
/// the words follow the instance language.
#[tokio::test(flavor = "multi_thread")]
async fn aut_088_slack_notices_follow_the_instance_language() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "CHAT").await;
    prostor_service::automation::http::set_shared(true);
    let key = prostor_domain::secret::Key::from([11u8; 32]);
    prostor_service::automation::set_secret_key(prostor_domain::secret::Key::clone(&key));
    let (address, seen) = echo_listener().await;
    let set = attach_builtin(pool, &actor, project, "slack-notices").await;
    aut::put_settings(
        pool,
        actor.user(),
        &actor,
        set,
        Some(project),
        &[("urls".to_owned(), aut::SettingInput::Secret(address))],
        Some(&key),
    )
    .await
    .unwrap();
    new_issue(pool, &actor, project, "The first notice").await;
    let english = seen.await.unwrap();
    let body = english
        .iter()
        .find_map(|line| line.strip_prefix("body "))
        .unwrap_or_default();
    assert!(body.contains("submitted"), "the EN words: {body}");

    // The instance language flips: the next notice speaks Russian (AUT-057).
    let (address, seen) = echo_listener().await;
    aut::put_settings(
        pool,
        actor.user(),
        &actor,
        set,
        Some(project),
        &[("urls".to_owned(), aut::SettingInput::Secret(address))],
        Some(&key),
    )
    .await
    .unwrap();
    {
        let mut conn = pool.acquire().await.unwrap();
        prostor_store::settings::upsert(
            &mut conn,
            "system_language",
            &serde_json::json!("ru"),
            prostor_domain::Actor::System,
        )
        .await
        .unwrap();
    }
    new_issue(pool, &actor, project, "Второе уведомление").await;
    let russian = seen.await.unwrap();
    let body = russian
        .iter()
        .find_map(|line| line.strip_prefix("body "))
        .unwrap_or_default();
    assert!(body.contains("принята"), "the RU words: {body}");
}

async fn builtin(pool: &PgPool, machine_name: &str) -> i64 {
    aut::ensure_system(pool).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    prostor_store::automation::by_machine_name(&mut *conn, machine_name)
        .await
        .unwrap()
        .unwrap()
        .id
}

/// Attaches a shipped set to a project and returns the set's id.
async fn attach_builtin(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    machine_name: &str,
) -> i64 {
    let id = builtin(pool, machine_name).await;
    aut::attach(pool, actor.user(), actor, id, project)
        .await
        .unwrap();
    id
}

/// The id of one field, by its built-in key, from an issue's view.
async fn field_id(
    pool: &PgPool,
    actor: &Access,
    issue: &Issue,
    key: &str,
) -> prostor_domain::FieldId {
    let view = issues::get(pool, actor, issue.id).await.unwrap();
    view.0
        .fields
        .iter()
        .find(|f| f.field.field.builtin.as_deref() == Some(key))
        .unwrap()
        .field
        .id()
}

/// One value's id of a field's set, by name.
async fn value_id(pool: &PgPool, actor: &Access, issue: &Issue, key: &str, name: &str) -> i64 {
    let view = issues::get(pool, actor, issue.id).await.unwrap();
    let set = view
        .0
        .fields
        .iter()
        .find(|f| f.field.field.builtin.as_deref() == Some(key))
        .unwrap()
        .field
        .attached
        .set_id
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let rows = prostor_store::value_sets::values_of(&mut *conn, &[set])
        .await
        .unwrap();
    rows.into_iter()
        .find(|v| v.name.eq_ignore_ascii_case(name))
        .unwrap()
        .id
}

/// Whether a field holds no value, by built-in key.
async fn field_empty(pool: &PgPool, actor: &Access, issue: &Issue, key: &str) -> bool {
    let view = issues::get(pool, actor, issue.id).await.unwrap();
    view.0
        .fields
        .iter()
        .find(|f| f.field.field.builtin.as_deref() == Some(key))
        .map(|f| f.value.is_none())
        .unwrap_or(true)
}

/// Reads the login of a user field's value, if any.
async fn user_value(pool: &PgPool, actor: &Access, issue: &Issue, key: &str) -> Option<String> {
    let view = issues::get(pool, actor, issue.id).await.unwrap();
    let found = view
        .0
        .fields
        .iter()
        .find(|f| f.field.field.builtin.as_deref() == Some(key))?;
    let Some(value) = &found.value else {
        return None;
    };
    let refs = value.refs();
    let mut conn = pool.acquire().await.unwrap();
    let users = prostor_store::users::get_many(&mut *conn, refs)
        .await
        .unwrap();
    users.into_iter().map(|u| u.username).next()
}

/// Sets a field by its built-in key to one value of its set.
async fn set_field_to(
    pool: &PgPool,
    actor: &Access,
    issue: &Issue,
    key: &str,
    value: i64,
) -> prostor_service::rules::Answer<issues::One> {
    let field = field_id(pool, actor, issue, key).await;
    issues::set_field(
        pool,
        actor,
        Origin::Web,
        issue.id,
        field,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![
            value,
        ]))),
        false,
    )
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_064_clear_fix_versions_on_the_not_fix_states() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "CLR").await;
    attach_builtin(pool, &actor, project, "clear-fix-versions").await;
    let issue = new_issue(pool, &actor, project, "Reported").await;

    let set = {
        let view = issues::get(pool, &actor, issue.id).await.unwrap();
        view.0
            .fields
            .iter()
            .find(|f| f.field.field.builtin.as_deref() == Some("fix_versions"))
            .unwrap()
            .field
            .attached
            .set_id
            .unwrap()
    };
    prostor_service::value_sets::add_value(
        pool,
        &actor,
        set,
        prostor_service::value_sets::ValueInput {
            name: Some("1.0".to_owned()),
            ..Default::default()
        },
        None,
    )
    .await
    .unwrap();
    let version = value_id(pool, &actor, &issue, "fix_versions", "1.0").await;
    set_field_to(pool, &actor, &issue, "fix_versions", version).await;
    assert!(!field_empty(pool, &actor, &issue, "fix_versions").await);

    // The state reaches a non-fix value: the versions clear and the answer says so.
    let made = set_state(pool, &actor, &issue, "Won’t fix").await.unwrap();
    assert!(field_empty(pool, &actor, &issue, "fix_versions").await);
    let said = made
        .messages
        .iter()
        .find(|message| message.code == "cleared")
        .unwrap();
    assert!(said.params["text"].contains("cleared"), "{said:?}");

    // An ordinary change of a non-fix issue clears nothing (there is nothing to clear);
    // a change of an issue on its way to Fixed keeps the versions.
    let second = new_issue(pool, &actor, project, "Kept").await;
    let version = value_id(pool, &actor, &second, "fix_versions", "1.0").await;
    set_field_to(pool, &actor, &second, "fix_versions", version).await;
    let made = set_state(pool, &actor, &second, "Fixed").await.unwrap();
    assert!(
        made.messages
            .iter()
            .all(|message| message.code != "cleared")
    );
    assert!(!field_empty(pool, &actor, &second, "fix_versions").await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_067_no_comments_on_verified_issues() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "VRF").await;
    let bob = member(pool, &actor, "bob", project).await;
    attach_builtin(pool, &actor, project, "verified-no-comments").await;

    let issue = new_issue(pool, &actor, project, "Done").await;
    set_state(pool, &actor, &issue, "Verified").await.unwrap();
    // A comment now is refused: the issue was verified before this change.
    let refused = prostor_service::comments::create(
        pool,
        &bob,
        Origin::Web,
        issue.id,
        prostor_service::comments::NewComment {
            text: "a late note".to_owned(),
            ..Default::default()
        },
    )
    .await;
    match refused {
        Err(Error::Refused(text)) => assert!(text.contains("verified"), "{text}"),
        other => panic!("the verified issue takes no comments: {other:?}"),
    }
    // Nothing landed.
    let kept = prostor_store::comments::of_issue(pool, issue.id)
        .await
        .unwrap();
    assert!(kept.is_empty());

    // An issue becoming Verified in the same command may still get its comment.
    let fresh = new_issue(pool, &actor, project, "Closing").await;
    let answer = commands::apply(
        pool,
        &actor,
        Origin::Web,
        &commands::ApplyInput {
            text: "state Verified comment".to_owned(),
            comment: Some("the closing note".to_owned()),
            issues: vec![fresh.id],
            ..commands::ApplyInput::default()
        },
    )
    .await
    .unwrap();
    assert!(answer.issues[0].ok, "{:?}", answer.issues[0].problem);
    let kept = prostor_store::comments::of_issue(pool, fresh.id)
        .await
        .unwrap();
    assert_eq!(kept.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_068_the_description_template_lands_in_a_draft() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "TPL").await;
    attach_builtin(pool, &actor, project, "default-description").await;

    // A draft that only names its summary: the first change fills the template in.
    let draft = issues::create(
        pool,
        &actor,
        Origin::Web,
        issues::NewIssue {
            project,
            summary: "Broken clock".to_owned(),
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
    issues::update(
        pool,
        &actor,
        Origin::Web,
        draft.id,
        IssueChange {
            summary: Some("Broken clock again".to_owned()),
            text_version: Some(draft.text_version),
            ..IssueChange::default()
        },
    )
    .await
    .unwrap();
    let one = issues::get(pool, &actor, draft.id).await.unwrap();
    assert!(
        one.0
            .issue
            .description
            .starts_with("## What steps will reproduce the problem?"),
        "{}",
        one.0.issue.description
    );

    // An author who starts in the description keeps their own words.
    let own = issues::create(
        pool,
        &actor,
        Origin::Web,
        issues::NewIssue {
            project,
            summary: "Mine".to_owned(),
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
    issues::update(
        pool,
        &actor,
        Origin::Web,
        own.id,
        IssueChange {
            description: Some("My own words".to_owned()),
            text_version: Some(own.text_version),
            ..IssueChange::default()
        },
    )
    .await
    .unwrap();
    let one = issues::get(pool, &actor, own.id).await.unwrap();
    assert_eq!(one.0.issue.description, "My own words");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_072_the_forgotten_attachment_reminder_speaks() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "FRG").await;
    attach_builtin(pool, &actor, project, "forgotten-attachment").await;

    // Submitted without files: the reminder rides the creation's answer.
    let answer = issues::create(
        pool,
        &actor,
        Origin::Web,
        issues::NewIssue {
            project,
            summary: "Where are the files".to_owned(),
            description: "The body".to_owned(),
            publish: true,
            ..issues::NewIssue::default()
        },
    )
    .await
    .unwrap();
    assert!(answer.messages.iter().any(
        |message| message.code == "reminded" && message.params["text"].contains("attachments")
    ));

    // A description that gains a mention reminds; a quiet one does not.
    let issue = new_issue(pool, &actor, project, "Mentioned").await;
    let made = change_description(pool, &actor, &issue, "Please see the attached screenshot").await;
    assert!(
        made.messages
            .iter()
            .any(|message| message.code == "reminded"
                && message.params["text"].contains("mentioned"))
    );
    let issue = issues::get(pool, &actor, issue.id).await.unwrap().0.issue;
    let made = change_description(pool, &actor, &issue, "A quiet body").await;
    assert!(made.messages.is_empty(), "{:?}", made.messages);

    // A new comment mentioning attaching without files reminds too.
    let made = prostor_service::comments::create(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        prostor_service::comments::NewComment {
            text: "as promised, see attached".to_owned(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(
        made.messages
            .iter()
            .any(|message| message.code == "reminded")
    );
    let made = prostor_service::comments::create(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        prostor_service::comments::NewComment {
            text: "nothing to see here".to_owned(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(made.messages.is_empty(), "{:?}", made.messages);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_074_the_forbidden_combinations_refuse_the_change() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "CMB").await;
    let bob = member(pool, &actor, "bob", project).await;
    attach_builtin(pool, &actor, project, "forbidden-combinations").await;
    let issue = new_issue(pool, &actor, project, "Mixed").await;

    // A blocking priority on a new issue is refused.
    let blocking = value_id(pool, &actor, &issue, "priority", "Blocking").await;
    let refused = issues::set_field(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        field_id(pool, &actor, &issue, "priority").await,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![
            blocking,
        ]))),
        false,
    )
    .await;
    match refused {
        Err(Error::Refused(text)) => assert!(text.contains("blocking"), "{text}"),
        other => panic!("the combination is refused: {other:?}"),
    }

    // An open issue without an assignee is refused; with one it stands.
    let high = value_id(pool, &actor, &issue, "priority", "High").await;
    set_field_to(pool, &actor, &issue, "priority", high).await;
    let open = "Open".to_owned();
    let refused = {
        let field = field_id(pool, &actor, &issue, "state").await;
        let value = value_id(pool, &actor, &issue, "state", &open).await;
        issues::set_field(
            pool,
            &actor,
            Origin::Web,
            issue.id,
            field,
            issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![
                value,
            ]))),
            false,
        )
        .await
    };
    match refused {
        Err(Error::Refused(text)) => assert!(text.contains("assignee"), "{text}"),
        other => panic!("an open issue needs an assignee: {other:?}"),
    }
    let assignees = {
        let view = issues::get(pool, &actor, issue.id).await.unwrap();
        view.0
            .fields
            .iter()
            .find(|f| f.field.field.builtin.as_deref() == Some("assignee"))
            .unwrap()
            .field
            .attached
            .set_id
            .unwrap()
    };
    prostor_service::value_sets::add_members(pool, &actor, assignees, &[bob.user()], &[])
        .await
        .unwrap();
    set_field_to(pool, &actor, &issue, "assignee", bob.user()).await;
    set_state(pool, &actor, &issue, &open).await.unwrap();
    assert_eq!(
        user_value(pool, &actor, &issue, "assignee").await,
        Some("bob".to_owned())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_082_the_stop_word_list_blocks_and_names_the_word() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "STW").await;
    let set = attach_builtin(pool, &actor, project, "stop-words").await;
    let issue = new_issue(pool, &actor, project, "Clean").await;

    // The list starts empty: nothing refuses yet.
    let made = change_description(pool, &actor, &issue, "anything goes").await;
    assert!(made.messages.is_empty());
    let issue = issues::get(pool, &actor, issue.id).await.unwrap().0.issue;

    // The list lives in the helper's text; editing it takes effect at once.
    aut::put_module(
        pool,
        actor.user(),
        &actor,
        set,
        "words",
        ModuleKind::Helper,
        r#"// The stop words the blocker refuses: whole words, case-insensitive.
export const STOP_WORDS = ['badword', 'запрещено'];

export function found(text) {
  const body = String(text ?? '');
  for (const word of STOP_WORDS) {
    const needle = String(word).trim();
    if (needle === '') continue;
    const re = new RegExp('(^|[^\\p{L}\\p{N}])' + quote(needle) + '($|[^\\p{L}\\p{N}])', 'iu');
    if (re.test(body)) return needle;
  }
  return null;
}

function quote(word) {
  return word.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}
"#,
    )
    .await
    .unwrap();

    // A summary, a description and a new comment each refuse, naming the word.
    let refused = issues::update(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        IssueChange {
            summary: Some("a badword slips in".to_owned()),
            text_version: Some(issue.text_version),
            ..IssueChange::default()
        },
    )
    .await;
    match refused {
        Err(Error::Refused(text)) => assert!(text.contains("badword"), "{text}"),
        other => panic!("the summary is refused: {other:?}"),
    }
    let refused = issues::update(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        IssueChange {
            description: Some("это запрещено правилами".to_owned()),
            text_version: Some(issue.text_version),
            ..IssueChange::default()
        },
    )
    .await;
    match refused {
        Err(Error::Refused(text)) => assert!(text.contains("запрещено"), "{text}"),
        other => panic!("the description is refused: {other:?}"),
    }
    let refused = prostor_service::comments::create(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        prostor_service::comments::NewComment {
            text: "just a badword note".to_owned(),
            ..Default::default()
        },
    )
    .await;
    match refused {
        Err(Error::Refused(text)) => assert!(text.contains("badword"), "{text}"),
        other => panic!("the comment is refused: {other:?}"),
    }
    // A whole word only: a longer word that holds it stands.
    let made = issues::update(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        IssueChange {
            summary: Some("about badwords generally".to_owned()),
            text_version: Some(issue.text_version),
            ..IssueChange::default()
        },
    )
    .await
    .unwrap();
    assert!(made.messages.is_empty(), "{:?}", made.messages);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_086_a_fixed_issue_needs_a_fix_version() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "FVR").await;
    attach_builtin(pool, &actor, project, "fix-version-required").await;
    let issue = new_issue(pool, &actor, project, "Ready to ship").await;

    // Fixed without a version is refused, naming the field.
    let refused = set_state(pool, &actor, &issue, "Fixed").await;
    match refused {
        Err(Error::Refused(text)) => assert!(text.contains("fix version"), "{text}"),
        other => panic!("a fixed issue needs a version: {other:?}"),
    }
    let one = issues::get(pool, &actor, issue.id).await.unwrap();
    assert_eq!(one.0.issue.summary, "Ready to ship");

    // With a version the state lands, and clearing it on a fixed issue stays allowed.
    let set = {
        let view = issues::get(pool, &actor, issue.id).await.unwrap();
        view.0
            .fields
            .iter()
            .find(|f| f.field.field.builtin.as_deref() == Some("fix_versions"))
            .unwrap()
            .field
            .attached
            .set_id
            .unwrap()
    };
    prostor_service::value_sets::add_value(
        pool,
        &actor,
        set,
        prostor_service::value_sets::ValueInput {
            name: Some("2.0".to_owned()),
            ..Default::default()
        },
        None,
    )
    .await
    .unwrap();
    let version = value_id(pool, &actor, &issue, "fix_versions", "2.0").await;
    set_field_to(pool, &actor, &issue, "fix_versions", version).await;
    set_state(pool, &actor, &issue, "Fixed").await.unwrap();
    let field = field_id(pool, &actor, &issue, "fix_versions").await;
    issues::set_field(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        field,
        issues::FieldChange::Set(None),
        false,
    )
    .await
    .unwrap();
    assert!(field_empty(pool, &actor, &issue, "fix_versions").await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_095_starting_the_work_assigns_the_mover_if_allowed() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "ASG").await;
    let bob = member(pool, &actor, "bob", project).await;
    attach_builtin(pool, &actor, project, "assign-on-start").await;
    let issue = new_issue(pool, &bob, project, "Started unlisted").await;

    // The allowed list holds the project's team — the owner — and nobody else: bob starts
    // the work but takes nothing.
    let made = set_state(pool, &bob, &issue, "In progress").await.unwrap();
    assert!(
        made.messages
            .iter()
            .all(|message| message.code != "assigned")
    );
    assert_eq!(user_value(pool, &actor, &issue, "assignee").await, None);

    // bob joins the allowed list and takes the issue on the next start.
    let assignees = {
        let view = issues::get(pool, &actor, issue.id).await.unwrap();
        view.0
            .fields
            .iter()
            .find(|f| f.field.field.builtin.as_deref() == Some("assignee"))
            .unwrap()
            .field
            .attached
            .set_id
            .unwrap()
    };
    prostor_service::value_sets::add_members(pool, &actor, assignees, &[bob.user()], &[])
        .await
        .unwrap();
    set_state(pool, &bob, &issue, "New").await.unwrap();
    set_state(pool, &bob, &issue, "In progress").await.unwrap();
    assert_eq!(
        user_value(pool, &actor, &issue, "assignee").await,
        Some("bob".to_owned())
    );

    // An account off the list starts the work and still takes nothing.
    let carol = member(pool, &actor, "carol", project).await;
    let second = new_issue(pool, &carol, project, "Carol starts").await;
    let made = set_state(pool, &carol, &second, "In progress")
        .await
        .unwrap();
    assert!(
        made.messages
            .iter()
            .all(|message| message.code != "assigned")
    );
    assert_eq!(user_value(pool, &actor, &second, "assignee").await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_097_the_confirmed_tag_leaves_on_reopen() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "RTG").await;
    attach_builtin(pool, &actor, project, "confirmed-tag-reopen").await;
    let tag = prostor_service::tags::create(pool, &actor, "confirmed", None)
        .await
        .unwrap();
    let issue = new_issue(pool, &actor, project, "Confirmed once").await;
    set_state(pool, &actor, &issue, "Fixed").await.unwrap();
    prostor_service::tags::set_on_issue(pool, &actor, Origin::Web, issue.id, tag.id, true)
        .await
        .unwrap();

    // The reopen takes the tag back and says so.
    let made = set_state(pool, &actor, &issue, "Reopened").await.unwrap();
    let said = made
        .messages
        .iter()
        .find(|message| message.code == "untagged")
        .unwrap();
    assert!(said.params["text"].contains("confirmed"), "{said:?}");
    let on_issue = prostor_store::tags::all_on_issues(pool, &[issue.id])
        .await
        .unwrap();
    assert!(on_issue.iter().all(|(_, tag)| tag.name != "confirmed"));

    // A reopen without the tag removes nothing and says nothing.
    set_state(pool, &actor, &issue, "Fixed").await.unwrap();
    let made = set_state(pool, &actor, &issue, "Reopened").await.unwrap();
    assert!(made.messages.is_empty(), "{:?}", made.messages);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_099_a_resolved_issue_takes_no_votes() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "NVT").await;
    let bob = member(pool, &actor, "bob", project).await;
    attach_builtin(pool, &actor, project, "no-votes-on-resolved").await;
    let issue = new_issue(pool, &actor, project, "Voteable").await;

    // On an open issue the vote stands.
    issues::set_vote(pool, &bob, issue.id, true).await.unwrap();
    assert_eq!(
        prostor_store::issues::voted(pool, &[issue.id], bob.user())
            .await
            .unwrap(),
        vec![issue.id]
    );
    set_state(pool, &actor, &issue, "Fixed").await.unwrap();

    // On a resolved issue a vote taken back is refused, and the vote stands.
    let refused = issues::set_vote(pool, &bob, issue.id, false).await;
    match refused {
        Err(Error::Refused(text)) => assert!(text.contains("votes"), "{text}"),
        other => panic!("a resolved issue takes no votes: {other:?}"),
    }
    assert_eq!(
        prostor_store::issues::voted(pool, &[issue.id], bob.user())
            .await
            .unwrap(),
        vec![issue.id],
        "the refusal rolled the vote back"
    );

    // A vote cast on an issue resolved before it is refused too.
    let closed = new_issue(pool, &actor, project, "Closed first").await;
    set_state(pool, &actor, &closed, "Fixed").await.unwrap();
    let refused = issues::set_vote(pool, &bob, closed.id, true).await;
    match refused {
        Err(Error::Refused(text)) => assert!(text.contains("votes"), "{text}"),
        other => panic!("a resolved issue takes no votes: {other:?}"),
    }
    assert!(
        prostor_store::issues::voted(pool, &[closed.id], bob.user())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_100_the_leader_watches_when_votes_cross_the_threshold() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "POP").await;
    let bob = member(pool, &actor, "bob", project).await;
    let carol = member(pool, &actor, "carol", project).await;
    let set = attach_builtin(pool, &actor, project, "popular-watcher").await;
    aut::put_settings(
        pool,
        actor.user(),
        &actor,
        set,
        Some(project),
        &[(
            "threshold".to_owned(),
            aut::SettingInput::Plain(serde_json::json!(1)),
        )],
        None,
    )
    .await
    .unwrap();

    // bob reports; carol votes: the count crosses the threshold, so the leader — the
    // project's owner — starts watching. The leader watches nothing of their own here.
    let issue = new_issue(pool, &bob, project, "Popular").await;
    assert!(
        !prostor_store::issues::watched(pool, &[issue.id], actor.user())
            .await
            .unwrap()
            .contains(&issue.id)
    );
    issues::set_vote(pool, &carol, issue.id, true)
        .await
        .unwrap();
    assert!(
        prostor_store::issues::watched(pool, &[issue.id], actor.user())
            .await
            .unwrap()
            .contains(&issue.id)
    );

    // A later crossing changes nothing: the leader watches already.
    issues::set_vote(pool, &carol, issue.id, false)
        .await
        .unwrap();
    issues::set_vote(pool, &carol, issue.id, true)
        .await
        .unwrap();
    assert!(
        prostor_store::issues::watched(pool, &[issue.id], actor.user())
            .await
            .unwrap()
            .contains(&issue.id)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_101_wont_fix_sets_the_build_to_never() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "WFB").await;
    let set = attach_builtin(pool, &actor, project, "wont-fix-build").await;

    // The Never value the requirement asks for does not exist: needs-setup says so, and the
    // auto-fix creates it.
    let view = aut::get(pool, &actor, set).await.unwrap();
    let need = view
        .needs
        .iter()
        .find(|need| need.project == project)
        .unwrap();
    assert!(!need.unmet.is_empty(), "{:?}", need.unmet);
    let remaining = aut::fix(pool, actor.user(), &actor, set, project, None)
        .await
        .unwrap();
    assert!(remaining.is_empty(), "{remaining:?}");
    let view = aut::get(pool, &actor, set).await.unwrap();
    assert!(!view.needs.iter().any(|need| need.project == project));

    // Won’t fix sets the build to Never; other states leave it alone.
    let issue = new_issue(pool, &actor, project, "Abandoned").await;
    let made = set_state(pool, &actor, &issue, "Won’t fix").await.unwrap();
    assert!(
        made.messages
            .iter()
            .any(|message| message.code == "build_set")
    );
    let view = issues::get(pool, &actor, issue.id).await.unwrap();
    let held = view
        .0
        .fields
        .iter()
        .find(|f| f.field.field.builtin.as_deref() == Some("fixed_in_build"))
        .unwrap()
        .value
        .as_ref()
        .unwrap()
        .refs()[0];
    assert_eq!(
        held,
        value_id(pool, &actor, &issue, "fixed_in_build", "Never").await
    );
    let second = new_issue(pool, &actor, project, "Reproducible").await;
    set_state(pool, &actor, &second, "Can’t reproduce")
        .await
        .unwrap();
    assert!(field_empty(pool, &actor, &second, "fixed_in_build").await);
}

// --- batch 2 (2.3e-2): the linked and scheduled sets ---

/// One link added from an issue's side, by the type's direction name.
async fn link(
    pool: &PgPool,
    actor: &Access,
    from: IssueId,
    direction: &str,
    others: &[IssueId],
) -> prostor_service::rules::Answer<prostor_service::issue_links::Added> {
    let mut conn = pool.acquire().await.unwrap();
    let types = prostor_store::links::all_types(&mut *conn).await.unwrap();
    drop(conn);
    let kind = types
        .iter()
        .find(|kind| {
            kind.source_name.eq_ignore_ascii_case(direction)
                || kind
                    .target_name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(direction))
                || kind.name.eq_ignore_ascii_case(direction)
        })
        .unwrap();
    let side = if kind.source_name.eq_ignore_ascii_case(direction) {
        prostor_domain::links::Side::Source
    } else {
        prostor_domain::links::Side::Target
    };
    prostor_service::issue_links::add(
        pool,
        actor,
        Origin::Web,
        from,
        prostor_service::issue_links::NewLinks {
            link_type: kind.id,
            side,
            issues: others.to_vec(),
        },
        false,
    )
    .await
    .unwrap()
}

/// The letters waiting to leave: their addressees and subjects.
async fn mail(pool: &PgPool) -> Vec<(String, String)> {
    sqlx::query!(
        r#"select payload->>'to' as to, payload->>'subject' as subject
           from jobs where kind = 'mail.send' order by id"#
    )
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.to.unwrap_or_default(), row.subject.unwrap_or_default()))
    .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_069_resolving_with_open_dependencies_is_refused() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "DEP").await;
    attach_builtin(pool, &actor, project, "open-dependencies-gate").await;
    let blocker = new_issue(pool, &actor, project, "The blocker").await;
    let issue = new_issue(pool, &actor, project, "Waits for it").await;
    link(pool, &actor, issue.id, "blocked by", &[blocker.id]).await;

    // The dependency stands unresolved: Fixed is refused and names the blocker.
    let refused = set_state(pool, &actor, &issue, "Fixed").await;
    match refused {
        Err(Error::Refused(text)) => {
            assert!(text.contains("DEP-1"), "names the blocker: {text}");
        }
        other => panic!("the open dependency blocks resolving: {other:?}"),
    }
    // Once the dependency resolves, the gate opens.
    set_state(pool, &actor, &blocker, "Fixed").await.unwrap();
    set_state(pool, &actor, &issue, "Fixed").await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_070_a_submitted_issue_needs_its_due_date() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "DUE").await;
    let set = attach_builtin(pool, &actor, project, "due-date-discipline").await;
    // The field ships unattached: the set's fix brings it in.
    aut::fix(pool, actor.user(), &actor, set, project, None)
        .await
        .unwrap();

    let draft = issues::create(
        pool,
        &actor,
        Origin::Web,
        issues::NewIssue {
            project,
            summary: "No date".to_owned(),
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
    match issues::publish(pool, &actor, Origin::Web, draft.id).await {
        Err(Error::Refused(text)) => assert!(text.contains("due date"), "{text}"),
        other => panic!("submitting needs the due date: {other:?}"),
    }
    // A date on the draft lets it through.
    let field = field_id(pool, &actor, &draft, "due_date").await;
    issues::set_field(
        pool,
        &actor,
        Origin::Web,
        draft.id,
        field,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Text(
            "2027-01-20".to_owned(),
        ))),
        false,
    )
    .await
    .unwrap();
    issues::publish(pool, &actor, Origin::Web, draft.id)
        .await
        .unwrap();
}

/// One field of an issue's project, by its display name.
async fn field_by_name(
    pool: &PgPool,
    actor: &Access,
    issue: &Issue,
    name: &str,
) -> prostor_domain::FieldId {
    let view = issues::get(pool, actor, issue.id).await.unwrap();
    view.0
        .fields
        .iter()
        .find(|f| f.field.field.name.eq_ignore_ascii_case(name))
        .unwrap()
        .field
        .id()
}

/// One value's id of a field of an issue's project, by the field's and the value's names.
async fn value_by_name(
    pool: &PgPool,
    actor: &Access,
    issue: &Issue,
    field: &str,
    value: &str,
) -> i64 {
    let view = issues::get(pool, actor, issue.id).await.unwrap();
    let set = view
        .0
        .fields
        .iter()
        .find(|f| f.field.field.name.eq_ignore_ascii_case(field))
        .unwrap()
        .field
        .attached
        .set_id
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let rows = prostor_store::value_sets::values_of(&mut *conn, &[set])
        .await
        .unwrap();
    rows.into_iter()
        .find(|v| v.name.eq_ignore_ascii_case(value))
        .unwrap()
        .id
}

/// Sets a field by its display name to one value of its set.
async fn set_named_field_to(
    pool: &PgPool,
    actor: &Access,
    issue: &Issue,
    name: &str,
    value: i64,
) -> prostor_service::rules::Answer<issues::One> {
    let field = field_by_name(pool, actor, issue, name).await;
    issues::set_field(
        pool,
        actor,
        Origin::Web,
        issue.id,
        field,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![
            value,
        ]))),
        false,
    )
    .await
    .unwrap_or_else(|error| panic!("set {name}: {error:?}"))
}

/// One field's current value, by the field's display name.
async fn named_field_value(
    pool: &PgPool,
    actor: &Access,
    issue: &Issue,
    field: &str,
) -> Option<prostor_domain::issues::values::Value> {
    let view = issues::get(pool, actor, issue.id).await.unwrap();
    view.0
        .fields
        .iter()
        .find(|f| f.field.field.name.eq_ignore_ascii_case(field))
        .unwrap()
        .value
        .clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_076_the_kanban_gate_ships_off_and_pulls() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = projects::create(
        pool,
        &actor,
        NewProjectInput {
            template: Template::Kanban,
            name: "Kanban board".to_owned(),
            key: Some("KBN".to_owned()),
            first_number: None,
            description: String::new(),
        },
        Language::En,
    )
    .await
    .unwrap()
    .project
    .id;
    let set = attach_builtin(pool, &actor, project, "kanban-pull").await;
    let issue = new_issue(pool, &actor, project, "A card").await;

    // The gate arrives off (D-048's revisit): a blocked card moves anyway…
    let develop = value_by_name(pool, &actor, &issue, "Stage", "Develop").await;
    let blocked = value_by_name(pool, &actor, &issue, "Readiness", "Blocked").await;
    set_named_field_to(pool, &actor, &issue, "Readiness", blocked).await;
    set_named_field_to(pool, &actor, &issue, "Stage", develop).await;

    // …until the project turns the rule on: now a blocked card stays.
    aut::patch_project(
        pool,
        actor.user(),
        &actor,
        set,
        project,
        Some(("gate", true)),
        None,
    )
    .await
    .unwrap();
    let backlog = value_by_name(pool, &actor, &issue, "Stage", "Backlog").await;
    let stage = field_by_name(pool, &actor, &issue, "Stage").await;
    match issues::set_field(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        stage,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![
            backlog,
        ]))),
        false,
    )
    .await
    {
        Err(Error::Refused(text)) => assert!(text.contains("ready to pull"), "{text}"),
        other => panic!("a blocked card does not move: {other:?}"),
    }
    let ready = value_by_name(pool, &actor, &issue, "Readiness", "Ready to pull").await;
    set_named_field_to(pool, &actor, &issue, "Readiness", ready).await;
    let review = value_by_name(pool, &actor, &issue, "Stage", "Review").await;
    let made = set_named_field_to(pool, &actor, &issue, "Stage", review).await;
    assert!(made.messages.iter().any(|message| message.code == "pulled"));
    assert_eq!(
        named_field_value(pool, &actor, &issue, "Readiness")
            .await
            .unwrap()
            .refs()[0],
        blocked,
        "the pull blocks the card again"
    );

    // Assign on move: the mover took the unassigned card with the pull.
    assert_eq!(
        user_value(pool, &actor, &issue, "assignee").await,
        Some("admin".to_owned())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_077_pending_verification_hands_the_issue_to_the_reporter() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "VER").await;
    let bob = member(pool, &actor, "bob", project).await;
    let set = attach_builtin(pool, &actor, project, "reporter-approval").await;
    // The state ships without the value: the set's fix adds it.
    aut::fix(pool, actor.user(), &actor, set, project, None)
        .await
        .unwrap();
    let probe = new_issue(pool, &actor, project, "Probe").await;
    let assignees = {
        let view = issues::get(pool, &actor, probe.id).await.unwrap();
        view.0
            .fields
            .iter()
            .find(|f| f.field.field.builtin.as_deref() == Some("assignee"))
            .unwrap()
            .field
            .attached
            .set_id
            .unwrap()
    };
    prostor_service::value_sets::add_members(pool, &actor, assignees, &[bob.user()], &[])
        .await
        .unwrap();
    let issue = issues::create(
        pool,
        &bob,
        Origin::Web,
        issues::NewIssue {
            project,
            summary: "Bob's report".to_owned(),
            description: String::new(),
            publish: true,
            ..issues::NewIssue::default()
        },
    )
    .await
    .unwrap()
    .done
    .0
    .issue;

    let made = set_state(pool, &actor, &issue, "Pending verification")
        .await
        .unwrap();
    assert_eq!(
        user_value(pool, &actor, &issue, "assignee").await,
        Some("bob".to_owned()),
        "the reporter takes the verification"
    );
    assert!(
        made.messages
            .iter()
            .any(|message| message.code == "assigned")
    );
    let letters = mail(pool).await;
    assert_eq!(letters.len(), 1, "{letters:?}");
    assert_eq!(letters[0].0, "bob@example.com");
    let readable = format!("VER-{}", issue.number.unwrap());
    assert!(letters[0].1.contains(&readable), "{letters:?}");

    // The reporter who moved the state themselves already knows: no second letter.
    set_state(pool, &bob, &issue, "Open").await.unwrap();
    let before = mail(pool).await.len();
    set_state(pool, &bob, &issue, "Pending verification")
        .await
        .unwrap();
    assert_eq!(mail(pool).await.len(), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_078_a_resolved_blocker_mails_the_dependents() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "BLK").await;
    let bob = member(pool, &actor, "bob", project).await;
    attach_builtin(pool, &actor, project, "dependents-mail").await;
    let blocker = new_issue(pool, &actor, project, "The blocker").await;
    let dependent = new_issue(pool, &actor, project, "Waits for it").await;
    let unassigned = new_issue(pool, &actor, project, "Nobody's waiting").await;
    link(
        pool,
        &actor,
        blocker.id,
        "blocks",
        &[dependent.id, unassigned.id],
    )
    .await;
    let assignee = field_id(pool, &actor, &dependent, "assignee").await;
    let bob_id = {
        let mut conn = pool.acquire().await.unwrap();
        prostor_store::users::find_by_login(&mut conn, "bob")
            .await
            .unwrap()
            .unwrap()
            .user
            .id
    };
    let assignees = {
        let view = issues::get(pool, &actor, dependent.id).await.unwrap();
        view.0
            .fields
            .iter()
            .find(|f| f.field.field.builtin.as_deref() == Some("assignee"))
            .unwrap()
            .field
            .attached
            .set_id
            .unwrap()
    };
    prostor_service::value_sets::add_members(pool, &actor, assignees, &[bob_id], &[])
        .await
        .unwrap();
    issues::set_field(
        pool,
        &actor,
        Origin::Web,
        dependent.id,
        assignee,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![
            bob_id,
        ]))),
        false,
    )
    .await
    .unwrap();

    // The blocker resolves: the dependent's assignee hears of it, once; an unassigned
    // dependent has nobody to tell.
    set_state(pool, &actor, &blocker, "Fixed").await.unwrap();
    let letters = mail(pool).await;
    assert_eq!(letters.len(), 1, "{letters:?}");
    assert_eq!(letters[0].0, "bob@example.com");
    assert!(letters[0].1.contains("BLK-2"), "{letters:?}");

    // Bob resolving his own blocker writes no letter to himself.
    let second = new_issue(pool, &actor, project, "Another blocker").await;
    link(pool, &actor, second.id, "blocks", &[dependent.id]).await;
    let before = mail(pool).await.len();
    set_state(pool, &bob, &second, "Fixed").await.unwrap();
    assert_eq!(mail(pool).await.len(), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_083_named_issues_become_links() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "REF").await;
    attach_builtin(pool, &actor, project, "reference-links").await;
    let first = new_issue(pool, &actor, project, "First").await;
    let second = new_issue(pool, &actor, project, "Second").await;

    // A comment naming the second issue links it, and the answer says so.
    let made = prostor_service::comments::create(
        pool,
        &actor,
        Origin::Web,
        first.id,
        prostor_service::comments::NewComment {
            text: "It began with REF-2 and REF-99 (there is none).".to_owned(),
            ..prostor_service::comments::NewComment::default()
        },
    )
    .await
    .unwrap();
    assert!(
        made.messages.iter().any(|message| message.code == "linked"
            && message
                .params
                .get("text")
                .map(|text| text.as_str())
                .is_some_and(|text| text.contains("REF-2"))),
        "{:?}",
        made.messages
    );
    let ends = prostor_store::links::of_issue(pool, first.id)
        .await
        .unwrap();
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert_eq!(ends[0].other.id, second.id);
    // The same reference again adds nothing.
    prostor_service::comments::create(
        pool,
        &actor,
        Origin::Web,
        first.id,
        prostor_service::comments::NewComment {
            text: "Still REF-2.".to_owned(),
            ..prostor_service::comments::NewComment::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        prostor_store::links::of_issue(pool, first.id)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_084_the_newest_link_between_two_issues_wins() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "ONE").await;
    attach_builtin(pool, &actor, project, "newest-link-wins").await;
    let first = new_issue(pool, &actor, project, "First").await;
    let second = new_issue(pool, &actor, project, "Second").await;
    link(pool, &actor, first.id, "blocks", &[second.id]).await;

    // A relates link to the same issue takes the dependency off.
    let made = link(pool, &actor, first.id, "related to", &[second.id]).await;
    assert!(
        made.messages
            .iter()
            .any(|message| message.code == "replaced"),
        "{:?}",
        made.messages
    );
    let ends = prostor_store::links::of_issue(pool, first.id)
        .await
        .unwrap();
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert_eq!(ends[0].type_id, {
        let mut conn = pool.acquire().await.unwrap();
        prostor_store::links::all_types(&mut *conn)
            .await
            .unwrap()
            .into_iter()
            .find(|kind| kind.builtin.as_deref() == Some("related"))
            .unwrap()
            .id
    });

    // A duplicate of the same issue arrives from the reverse side: the pair still keeps one
    // link — the cleanup ran where the addition shows outward, on the original.
    link(pool, &actor, first.id, "duplicate of", &[second.id]).await;
    let ends = prostor_store::links::of_issue(pool, first.id)
        .await
        .unwrap();
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert_eq!(ends[0].type_id, {
        let mut conn = pool.acquire().await.unwrap();
        prostor_store::links::all_types(&mut *conn)
            .await
            .unwrap()
            .into_iter()
            .find(|kind| kind.builtin.as_deref() == Some("duplicate"))
            .unwrap()
            .id
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_091_subtasks_take_and_follow_the_parent_assignee() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "SUB").await;
    let bob = member(pool, &actor, "bob", project).await;
    let carol = member(pool, &actor, "carol", project).await;
    let _ = &bob;
    attach_builtin(pool, &actor, project, "subtask-assignee").await;
    let probe = new_issue(pool, &actor, project, "Probe").await;
    let assignees = {
        let view = issues::get(pool, &actor, probe.id).await.unwrap();
        view.0
            .fields
            .iter()
            .find(|f| f.field.field.builtin.as_deref() == Some("assignee"))
            .unwrap()
            .field
            .attached
            .set_id
            .unwrap()
    };
    prostor_service::value_sets::add_members(
        pool,
        &actor,
        assignees,
        &[bob.user(), carol.user()],
        &[],
    )
    .await
    .unwrap();
    let parent = new_issue(pool, &actor, project, "The parent").await;
    let subtask = new_issue(pool, &actor, project, "The subtask").await;
    let other = new_issue(pool, &actor, project, "Someone else's").await;

    let assignee = field_id(pool, &actor, &parent, "assignee").await;
    let bob_id = {
        let mut conn = pool.acquire().await.unwrap();
        prostor_store::users::find_by_login(&mut conn, "bob")
            .await
            .unwrap()
            .unwrap()
            .user
            .id
    };
    let carol_id = {
        let mut conn = pool.acquire().await.unwrap();
        prostor_store::users::find_by_login(&mut conn, "carol")
            .await
            .unwrap()
            .unwrap()
            .user
            .id
    };
    issues::set_field(
        pool,
        &actor,
        Origin::Web,
        parent.id,
        assignee,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![
            bob_id,
        ]))),
        false,
    )
    .await
    .unwrap();
    issues::set_field(
        pool,
        &actor,
        Origin::Web,
        other.id,
        assignee,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![
            carol_id,
        ]))),
        false,
    )
    .await
    .unwrap();

    // A subtask linked without an assignee takes its parent's.
    link(pool, &actor, subtask.id, "child of", &[parent.id]).await;
    assert_eq!(
        user_value(pool, &actor, &subtask, "assignee").await,
        Some("bob".to_owned())
    );

    // The parent moves to carol: the subtask on bob follows, the unrelated issue stays.
    issues::set_field(
        pool,
        &actor,
        Origin::Web,
        parent.id,
        assignee,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![
            carol_id,
        ]))),
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        user_value(pool, &actor, &subtask, "assignee").await,
        Some("carol".to_owned())
    );
    assert_eq!(
        user_value(pool, &actor, &other, "assignee").await,
        Some("carol".to_owned())
    );

    // Clearing the parent carries an unassigned subtask along; an assigned one keeps its own.
    let third = new_issue(pool, &actor, project, "Another subtask").await;
    link(pool, &actor, third.id, "child of", &[parent.id]).await;
    issues::set_field(
        pool,
        &actor,
        Origin::Web,
        third.id,
        assignee,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![
            bob_id,
        ]))),
        false,
    )
    .await
    .unwrap();
    issues::set_field(
        pool,
        &actor,
        Origin::Web,
        parent.id,
        assignee,
        issues::FieldChange::Set(None),
        false,
    )
    .await
    .unwrap();
    assert_eq!(user_value(pool, &actor, &subtask, "assignee").await, None);
    assert_eq!(
        user_value(pool, &actor, &third, "assignee").await,
        Some("bob".to_owned()),
        "a subtask away from the old assignee keeps its own"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_093_subtasks_take_and_follow_the_parent_component() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "CMP").await;
    attach_builtin(pool, &actor, project, "subtask-component").await;
    let set = {
        let view = issues::get(pool, &actor, {
            let probe = new_issue(pool, &actor, project, "Probe").await;
            probe.id
        })
        .await
        .unwrap();
        view.0
            .fields
            .iter()
            .find(|f| f.field.field.builtin.as_deref() == Some("component"))
            .unwrap()
            .field
            .attached
            .set_id
            .unwrap()
    };
    prostor_service::value_sets::add_value(
        pool,
        &actor,
        set,
        prostor_service::value_sets::ValueInput {
            name: Some("Frontend".to_owned()),
            ..Default::default()
        },
        None,
    )
    .await
    .unwrap();
    prostor_service::value_sets::add_value(
        pool,
        &actor,
        set,
        prostor_service::value_sets::ValueInput {
            name: Some("Backend".to_owned()),
            ..Default::default()
        },
        None,
    )
    .await
    .unwrap();

    let parent = new_issue(pool, &actor, project, "The parent").await;
    let subtask = new_issue(pool, &actor, project, "The subtask").await;
    let frontend = value_id(pool, &actor, &parent, "component", "Frontend").await;
    set_field_to(pool, &actor, &parent, "component", frontend).await;

    // A subtask linked with an empty component copies the parent's value by name.
    link(pool, &actor, subtask.id, "child of", &[parent.id]).await;
    assert_eq!(
        value_id(pool, &actor, &subtask, "component", "Frontend").await,
        {
            let view = issues::get(pool, &actor, subtask.id).await.unwrap();
            view.0
                .fields
                .iter()
                .find(|f| f.field.field.builtin.as_deref() == Some("component"))
                .unwrap()
                .value
                .as_ref()
                .unwrap()
                .refs()[0]
        }
    );

    // The parent moves to Backend: the subtask on Frontend follows.
    let backend = value_id(pool, &actor, &parent, "component", "Backend").await;
    set_field_to(pool, &actor, &parent, "component", backend).await;
    let view = issues::get(pool, &actor, subtask.id).await.unwrap();
    assert_eq!(
        view.0
            .fields
            .iter()
            .find(|f| f.field.field.builtin.as_deref() == Some("component"))
            .unwrap()
            .value
            .as_ref()
            .unwrap()
            .refs()[0],
        backend
    );
}

// --- The shipped sets in a project of either language (AUT-018, D-076) ---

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

/// Sets the issue's state by the value's name in the project's own language: the field by its
/// built-in key — `set_state` looks for a field called State.
async fn set_state_in(
    pool: &PgPool,
    actor: &Access,
    issue: &Issue,
    name: &str,
) -> Result<prostor_service::rules::Answer<issues::One>, Error> {
    let field = field_id(pool, actor, issue, "state").await;
    let value = value_id(pool, actor, issue, "state", name).await;
    issues::set_field(
        pool,
        actor,
        Origin::Web,
        issue.id,
        field,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![
            value,
        ]))),
        false,
    )
    .await
}

/// A project with its fields, values and link sides in the given language: every set test
/// above speaks English, the ones below speak Russian — the instance's other language.
async fn project_in(
    pool: &PgPool,
    actor: &Access,
    template: Template,
    key: &str,
    language: Language,
) -> ProjectId {
    projects::create(
        pool,
        actor,
        NewProjectInput {
            template,
            name: key.to_owned(),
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

/// The set of one field of an issue, by its built-in key.
async fn set_of(pool: &PgPool, actor: &Access, issue: &Issue, key: &str) -> i64 {
    let view = issues::get(pool, actor, issue.id).await.unwrap();
    view.0
        .fields
        .iter()
        .find(|f| f.field.field.builtin.as_deref() == Some(key))
        .unwrap()
        .field
        .attached
        .set_id
        .unwrap()
}

/// The first value a field holds, by its built-in key.
async fn held_value(pool: &PgPool, actor: &Access, issue: &Issue, key: &str) -> Option<i64> {
    let view = issues::get(pool, actor, issue.id).await.unwrap();
    let found = view
        .0
        .fields
        .iter()
        .find(|f| f.field.field.builtin.as_deref() == Some(key))?;
    found.value.as_ref().map(|value| value.refs()[0])
}

/// A value added to a set, by name.
async fn add_value(pool: &PgPool, actor: &Access, set: i64, name: &str) {
    prostor_service::value_sets::add_value(
        pool,
        actor,
        set,
        prostor_service::value_sets::ValueInput {
            name: Some(name.to_owned()),
            ..Default::default()
        },
        None,
    )
    .await
    .unwrap();
}

/// Whether the set still needs setup in the project.
async fn needs_setup(pool: &PgPool, actor: &Access, set: i64, project: ProjectId) -> bool {
    let view = aut::get(pool, actor, set).await.unwrap();
    view.needs.iter().any(|need| need.project == project)
}

/// AUT-018 (D-076): a requirement's name matches its twin — the same shipped name in the
/// instance's other language — so the sets need no setup in a Russian project.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_018_a_requirement_matches_a_name_in_either_language() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin_in(pool, "ru").await;
    let project = project_in(pool, &actor, Template::Blank, "RUS", Language::Ru).await;
    for machine_name in [
        "clear-fix-versions",
        "verified-no-comments",
        "forbidden-combinations",
        "fix-version-required",
        "assign-on-start",
        "open-dependencies-gate",
        "dependents-mail",
        "reference-links",
        "newest-link-wins",
        "subtask-assignee",
        "subtask-component",
        "priority-escalation",
    ] {
        let set = attach_builtin(pool, &actor, project, machine_name).await;
        assert!(
            !needs_setup(pool, &actor, set, project).await,
            "{machine_name} needs setup in a Russian project"
        );
    }
}

/// AUT-064, AUT-086, AUT-095 in a Russian project: the rules read «Исправлена», «Не будет
/// исправлена» and «В работе» as their own English names.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_064_the_sets_read_the_states_in_the_project_language() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin_in(pool, "ru").await;
    let project = project_in(pool, &actor, Template::Blank, "RST", Language::Ru).await;
    for machine_name in [
        "clear-fix-versions",
        "fix-version-required",
        "assign-on-start",
    ] {
        attach_builtin(pool, &actor, project, machine_name).await;
    }
    let issue = new_issue(pool, &actor, project, "Результат").await;
    let versions = set_of(pool, &actor, &issue, "fix_versions").await;
    add_value(pool, &actor, versions, "1.0").await;
    let version = value_id(pool, &actor, &issue, "fix_versions", "1.0").await;
    set_field_to(pool, &actor, &issue, "fix_versions", version).await;
    // «Исправлена» without a version is refused.
    let bare = new_issue(pool, &actor, project, "Без версии").await;
    let refused = set_state_in(pool, &actor, &bare, "Исправлена").await;
    assert!(
        matches!(refused, Err(Error::Refused(_))),
        "a fixed issue needs a version: {refused:?}"
    );
    // «Не будет исправлена» clears them and says so.
    let made = set_state_in(pool, &actor, &issue, "Не будет исправлена")
        .await
        .unwrap();
    assert!(field_empty(pool, &actor, &issue, "fix_versions").await);
    assert!(
        made.messages
            .iter()
            .any(|message| message.code == "cleared"),
        "{:?}",
        made.messages
    );
    // «В работе» takes the issue for whoever moved it.
    let second = new_issue(pool, &actor, project, "Начата").await;
    set_state_in(pool, &actor, &second, "В работе")
        .await
        .unwrap();
    assert_eq!(
        user_value(pool, &actor, &second, "assignee").await,
        Some("admin".to_owned())
    );
}

/// AUT-069, AUT-093 in a Russian project: the links speak «заблокирована» and «подзадача для».
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_069_the_sets_read_the_links_in_the_project_language() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin_in(pool, "ru").await;
    let project = project_in(pool, &actor, Template::Blank, "RLN", Language::Ru).await;
    attach_builtin(pool, &actor, project, "open-dependencies-gate").await;
    attach_builtin(pool, &actor, project, "subtask-component").await;
    let blocker = new_issue(pool, &actor, project, "Блокирует").await;
    let issue = new_issue(pool, &actor, project, "Ждёт").await;
    link(pool, &actor, issue.id, "заблокирована", &[blocker.id]).await;
    let refused = set_state_in(pool, &actor, &issue, "Исправлена").await;
    match refused {
        Err(Error::Refused(text)) => assert!(text.contains("RLN-1"), "names the blocker: {text}"),
        other => panic!("the open dependency blocks resolving: {other:?}"),
    }
    set_state_in(pool, &actor, &blocker, "Исправлена")
        .await
        .unwrap();
    set_state_in(pool, &actor, &issue, "Исправлена")
        .await
        .unwrap();

    // A new subtask takes its parent's component.
    let components = set_of(pool, &actor, &issue, "component").await;
    add_value(pool, &actor, components, "Ядро").await;
    let core = value_id(pool, &actor, &issue, "component", "Ядро").await;
    set_field_to(pool, &actor, &blocker, "component", core).await;
    let child = new_issue(pool, &actor, project, "Подзадача").await;
    link(pool, &actor, child.id, "подзадача для", &[blocker.id]).await;
    assert_eq!(
        held_value(pool, &actor, &child, "component").await,
        Some(core)
    );
}

/// AUT-077, AUT-101 in a Russian project: a value a requirement names is found by its Russian
/// name — «Никогда» for Never, «На проверке» for Pending verification.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_077_a_required_value_matches_in_either_language() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin_in(pool, "ru").await;
    let project = project_in(pool, &actor, Template::Blank, "RVAL", Language::Ru).await;
    let issue = new_issue(pool, &actor, project, "Зонд").await;
    // The set's fix creates the value the project lacks, named as the instance speaks.
    let set = attach_builtin(pool, &actor, project, "wont-fix-build").await;
    let remaining = aut::fix(pool, actor.user(), &actor, set, project, None)
        .await
        .unwrap();
    assert!(remaining.is_empty(), "{remaining:?}");
    assert!(!needs_setup(pool, &actor, set, project).await);
    set_state_in(pool, &actor, &issue, "Не будет исправлена")
        .await
        .unwrap();
    let never = value_id(pool, &actor, &issue, "fixed_in_build", "Никогда").await;
    assert_eq!(
        held_value(pool, &actor, &issue, "fixed_in_build").await,
        Some(never)
    );

    let states = set_of(pool, &actor, &issue, "state").await;
    add_value(pool, &actor, states, "На проверке").await;
    let set = attach_builtin(pool, &actor, project, "reporter-approval").await;
    assert!(!needs_setup(pool, &actor, set, project).await);
    // The reporter — the owner here, who is allowed — takes the issue back to verify it.
    set_state_in(pool, &actor, &issue, "На проверке")
        .await
        .unwrap();
    assert_eq!(
        user_value(pool, &actor, &issue, "assignee").await,
        Some("admin".to_owned())
    );
}

/// AUT-076 in a Russian kanban project: «Этап» and «Готовность» answer for Stage and Readiness.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_076_the_kanban_set_reads_a_russian_project() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin_in(pool, "ru").await;
    let project = project_in(pool, &actor, Template::Kanban, "RKB", Language::Ru).await;
    let set = attach_builtin(pool, &actor, project, "kanban-pull").await;
    assert!(!needs_setup(pool, &actor, set, project).await);
    let issue = new_issue(pool, &actor, project, "Карточка").await;
    // Assign on move: the mover takes a card nobody holds.
    let develop = value_by_name(pool, &actor, &issue, "Этап", "Разработка").await;
    set_named_field_to(pool, &actor, &issue, "Этап", develop).await;
    assert_eq!(
        user_value(pool, &actor, &issue, "assignee").await,
        Some("admin".to_owned())
    );
    // The gate, once on, reads «Готовность»: a blocked card stays where it is.
    aut::patch_project(
        pool,
        actor.user(),
        &actor,
        set,
        project,
        Some(("gate", true)),
        None,
    )
    .await
    .unwrap();
    let blocked = value_by_name(pool, &actor, &issue, "Готовность", "Заблокирована").await;
    set_named_field_to(pool, &actor, &issue, "Готовность", blocked).await;
    let backlog = value_by_name(pool, &actor, &issue, "Этап", "Бэклог").await;
    let stage = field_by_name(pool, &actor, &issue, "Этап").await;
    let moved = issues::set_field(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        stage,
        issues::FieldChange::Set(Some(prostor_domain::issues::values::Input::Ids(vec![
            backlog,
        ]))),
        false,
    )
    .await;
    assert!(
        matches!(moved, Err(Error::Refused(_))),
        "a blocked card stays: {moved:?}"
    );
}

// --- The time domain of the script API (AUT-042, plan step 2.4 §12) and its requirement ---

/// A project with tracking on over a spent duration field made for it.
async fn tracked_project(pool: &PgPool, actor: &Access, key: &str) -> ProjectId {
    let id = project(pool, actor, key).await;
    track(pool, actor, id).await;
    id
}

/// Turns tracking on over a spent duration field made for the project.
async fn track(pool: &PgPool, actor: &Access, id: ProjectId) {
    use prostor_service::project_fields::{self, AttachInput};
    use prostor_service::time::tracking;
    let spent = project_fields::attach(
        pool,
        actor,
        id,
        AttachInput::New {
            name: "Spent".to_owned(),
            kind: prostor_domain::fields::FieldKind::Duration,
            multi: false,
            aliases: Vec::new(),
        },
    )
    .await
    .unwrap()
    .field
    .id;
    let version = tracking::get(pool, actor, id).await.unwrap().version;
    tracking::set(
        pool,
        actor,
        id,
        tracking::Change {
            enabled: Some(true),
            estimation_field_id: Some(None),
            spent_field_id: Some(Some(spent)),
        },
        version,
    )
    .await
    .unwrap();
}

/// The id of a value of the built-in work type, as the project offers it.
async fn work_type(pool: &PgPool, actor: &Access, of: ProjectId, name: &str) -> i64 {
    use prostor_service::time::tracking;
    tracking::get(pool, actor, of)
        .await
        .unwrap()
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

/// A rule over the whole time domain: it logs on request, and on later changes edits its own
/// entry and removes it — each step keyed on the description, so no step repeats itself.
const TIME_DOMAIN: &str = "import { onChange } from 'prostor';
export default onChange({
  title: 'Works with the time',
  run(ctx) {
    if (ctx.issue.description === 'log' && ctx.issue.time.added().length === 0) {
      ctx.issue.time.add({ date: '2026-11-10', duration: 90, type: '  DEVELOPMENT  ', author: 'bob',
                           description: 'From the rule',
                           attributes: [{ attribute: 'BILLABLE', value: 'yes' }] });
      ctx.issue.time.add({ date: '2026-11-11', duration: 30 });
      ctx.message('queued', { pending: String(ctx.issue.time.all().filter(e => e.pending).length) });
    }
    const added = ctx.issue.time.added();
    if (added.length) {
      ctx.message('added', { count: String(added.length), minutes: String(added[0].minutes),
                             type: String(added[0].type), author: String(added[0].author) });
    }
    const edited = ctx.issue.time.edited();
    if (edited.length) ctx.message('edited', { count: String(edited.length) });
    const removed = ctx.issue.time.removed();
    if (removed.length) ctx.message('removed', { count: String(removed.length) });
    if (ctx.issue.description === 'edit' || ctx.issue.description === 'remove') {
      const mine = ctx.issue.time.all().find(e => e.description === 'From the rule');
      ctx.message('tracked', { tracking: JSON.stringify(ctx.project.timeTracking),
                               types: ctx.project.workTypes().map(t => t.name).join(','),
                               lists: String(ctx.project.timeAttributes().length),
                               minutes: String(ctx.workingMinutes(__START__, __END__)),
                               author: String(mine.author) });
      if (ctx.issue.description === 'edit') mine.set({ duration: 120, type: null });
      else if (!mine.deleted) mine.remove();
    }
  },
});
";

/// Whether a line of the set's rule log says a rule ran.
async fn ran(pool: &PgPool, actor: &Access, set: i64) -> bool {
    aut::log(pool, actor, set, None, 100)
        .await
        .unwrap()
        .into_iter()
        .any(|row| row.message.contains("ran with"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_042_a_rule_logs_edits_and_removes_time() {
    use prostor_service::time::attributes::{self, ValueInput};
    use prostor_service::time::entries;
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = tracked_project(pool, &actor, "TIME").await;
    let bob = bob(pool, &actor).await;
    let development = work_type(pool, &actor, project, "Development").await;
    let billable = attributes::create(
        pool,
        &actor,
        "Billable",
        vec![
            ValueInput {
                name: "No".to_owned(),
                color: 0,
            },
            ValueInput {
                name: "Yes".to_owned(),
                color: 11,
            },
        ],
    )
    .await
    .unwrap()
    .attribute
    .id;
    prostor_service::time::project::set_attributes(pool, &actor, project, vec![billable], vec![])
        .await
        .unwrap();
    // The test setup creates no automation account: a node does at its startup.
    prostor_service::automation::ensure_system(pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let system =
        prostor_store::users::find_by_login(&mut conn, prostor_service::automation::SYSTEM_LOGIN)
            .await
            .unwrap()
            .unwrap()
            .user
            .id;
    drop(conn);
    // The working minutes the rule asks for — Tuesday morning to Wednesday noon in the
    // instance's zone (UTC), as the domain function counts them by the default schedule.
    let zone = jiff::tz::TimeZone::UTC;
    let start = "2026-11-10T09:00:00Z"
        .parse::<jiff::Timestamp>()
        .unwrap()
        .to_zoned(zone.clone());
    let end = "2026-11-11T13:00:00Z"
        .parse::<jiff::Timestamp>()
        .unwrap()
        .to_zoned(zone);
    let minutes = prostor_domain::time::working_minutes(
        &prostor_domain::time::WorkSchedule::default(),
        &start,
        &end,
    );
    assert!(minutes > 0, "the default schedule has working days");
    let script = TIME_DOMAIN
        .replace("__START__", &start.timestamp().as_millisecond().to_string())
        .replace("__END__", &end.timestamp().as_millisecond().to_string());
    marker_set(pool, &actor, project, "time-domain", &script).await;

    // The rule logs two entries: one for bob, with a type and a list named in any case, and
    // one for the system account with minutes alone; its own adds show as pending.
    let issue = new_issue(pool, &actor, project, "Log please").await;
    let answer = change_description(pool, &actor, &issue, "log").await;
    assert_eq!(param_of(&answer, "queued", "pending"), "2");
    assert_eq!(param_of(&answer, "added", "count"), "2");
    // A pending add shows the type as the rule named it, trimmed; the stored entry answers by
    // its id above.
    let stored = entries::list(pool, &actor, issue.id, None, 100)
        .await
        .unwrap()
        .entries;
    assert_eq!(stored.len(), 2, "{stored:?}");
    let mine = stored
        .iter()
        .find(|entry| entry.description.as_deref() == Some("From the rule"))
        .unwrap();
    let plain = stored
        .iter()
        .find(|entry| entry.description.is_none())
        .unwrap();
    assert_eq!(
        (mine.minutes, mine.type_id, mine.author_id),
        (90, Some(development), bob.id)
    );
    assert_eq!(
        (plain.minutes, plain.type_id, plain.author_id),
        (30, None, system)
    );
    let values = prostor_store::time::entries::entry_values(pool, &[mine.id])
        .await
        .unwrap();
    let held: Vec<(&str, &str)> = values
        .iter()
        .map(|value| (value.attribute_name.as_str(), value.value_name.as_str()))
        .collect();
    assert_eq!(held, [("Billable", "Yes")]);

    // The rule edits its own entry: the duration changes and the type clears. The project's
    // tracking, types and lists answer as the script API says, and the working minutes equal
    // the domain function.
    let issue = &issues::get(pool, &actor, issue.id).await.unwrap().0.issue;
    let answer = change_description(pool, &actor, issue, "edit").await;
    assert_eq!(param_of(&answer, "edited", "count"), "1");
    assert_eq!(
        param_of(&answer, "tracked", "tracking"),
        r#"{"enabled":true,"estimation":null,"spent":"Spent"}"#
    );
    assert_eq!(
        param_of(&answer, "tracked", "types"),
        "Development,Documentation,Testing"
    );
    assert_eq!(param_of(&answer, "tracked", "lists"), "1");
    assert_eq!(param_of(&answer, "tracked", "author"), "bob");
    assert_eq!(param_of(&answer, "tracked", "minutes"), minutes.to_string());
    let stored = entries::list(pool, &actor, issue.id, None, 100)
        .await
        .unwrap()
        .entries;
    let mine = stored
        .iter()
        .find(|entry| entry.description.as_deref() == Some("From the rule"))
        .unwrap();
    assert_eq!((mine.minutes, mine.type_id), (120, None));

    // The rule removes it: a placeholder stays.
    let issue = &issues::get(pool, &actor, issue.id).await.unwrap().0.issue;
    let answer = change_description(pool, &actor, issue, "remove").await;
    assert_eq!(param_of(&answer, "removed", "count"), "1");
    let stored = entries::list(pool, &actor, issue.id, None, 100)
        .await
        .unwrap()
        .entries;
    let mine = stored
        .iter()
        .find(|entry| entry.description.as_deref() == Some("From the rule"))
        .unwrap();
    assert!(mine.is_deleted(), "{stored:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_042_a_rule_that_blocks_an_entry_vetoes_the_change() {
    use prostor_service::time::entries::{self, NewEntry};
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = tracked_project(pool, &actor, "VETO").await;
    const VETO: &str = "import { onChange } from 'prostor';
export default onChange({
  title: 'No time today',
  run(ctx) {
    const added = ctx.issue.time.added();
    if (added.length > 0) ctx.block('no time today: ' + added[0].minutes);
  },
});
";
    marker_set(pool, &actor, project, "time-veto", VETO).await;
    let issue = new_issue(pool, &actor, project, "Hold").await;
    let refused = entries::add(
        pool,
        &actor,
        Origin::Web,
        issue.id,
        vec![NewEntry {
            date: time::Date::from_calendar_date(2026, time::Month::November, 3).unwrap(),
            minutes: 60,
            r#type: None,
            attributes: Vec::new(),
            author: actor.user(),
            description: None,
        }],
    )
    .await;
    assert!(
        matches!(&refused, Err(Error::Refused(message)) if message.contains("no time today: 60")),
        "{refused:?}"
    );
    assert!(
        entries::list(pool, &actor, issue.id, None, 100)
            .await
            .unwrap()
            .entries
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_017_time_tracking_requirement_leaves_the_rule_inactive_where_tracking_is_off() {
    use prostor_domain::automation::requirements::Unmet;
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let tracked = tracked_project(pool, &actor, "TTON").await;
    let plain = project(pool, &actor, "TTOFF").await;
    const NEEDS_TIME: &str = "import { onChange } from 'prostor';
export default onChange({
  title: 'Needs the time tracking',
  requirements: { timeTracking: true },
  run(ctx) { console.log('ran with', ctx.project.timeTracking.enabled); },
});
";
    let set = marker_set(pool, &actor, plain, "needs-time", NEEDS_TIME).await;
    aut::attach(pool, actor.user(), &actor, set, tracked)
        .await
        .unwrap();
    assert!(!Unmet::TimeTracking.fixable());
    assert_eq!(Unmet::TimeTracking.alias(), "");

    // Off: the rule stays enabled but inactive, and both views say why.
    let issue = new_issue(pool, &actor, plain, "Untracked").await;
    change_description(pool, &actor, &issue, "A body").await;
    assert!(
        !ran(pool, &actor, set).await,
        "the rule is inactive where tracking is off"
    );
    let (sets, _) = aut::project_sets(pool, &actor, plain).await.unwrap();
    let one = sets.iter().find(|s| s.row.id == set).unwrap();
    let unmet = &one
        .unmet
        .iter()
        .find(|n| n.module == "watch")
        .unwrap()
        .unmet;
    assert!(
        matches!(unmet.as_slice(), [Unmet::TimeTracking]),
        "{unmet:?}"
    );
    assert!(
        one.states.iter().all(|state| state.enabled),
        "still enabled"
    );
    let view = aut::get(pool, &actor, set).await.unwrap();
    let need = view
        .needs
        .iter()
        .find(|need| need.project == plain && need.module == "watch")
        .unwrap();
    assert!(matches!(need.unmet.as_slice(), [Unmet::TimeTracking]));
    assert!(
        !view.needs.iter().any(|need| need.project == tracked),
        "{:?}",
        view.needs
    );

    // On: the same rule runs there, and the project's badge is clear.
    let issue = new_issue(pool, &actor, tracked, "Tracked").await;
    change_description(pool, &actor, &issue, "Another body").await;
    let lines: Vec<String> = aut::log(pool, &actor, set, None, 100)
        .await
        .unwrap()
        .into_iter()
        .map(|row| row.message)
        .collect();
    assert!(
        lines.iter().any(|line| line.contains("ran with true")),
        "{lines:?}"
    );
    let (sets, _) = aut::project_sets(pool, &actor, tracked).await.unwrap();
    assert!(
        !sets
            .iter()
            .find(|s| s.row.id == set)
            .unwrap()
            .unmet
            .iter()
            .any(|n| n.module == "watch")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_076_own_names_match_in_any_case() {
    let db = TestDb::new().await;
    let pool = db.pool();
    let actor = admin(pool).await;
    let project = project(pool, &actor, "FOLD").await;
    const UNTAG: &str = "import { onChange } from 'prostor';
export default onChange({
  title: 'Takes the urgent tag off',
  run(ctx) {
    if (ctx.issue.description === 'untag') ctx.issue.removeTag('СРОЧНАЯ ЗАДАЧА');
  },
});
";
    marker_set(pool, &actor, project, "own-names", UNTAG).await;
    let issue = new_issue(pool, &actor, project, "Folded").await;
    // A tag of the project's own, in a script the Latin fold never covered.
    let mut conn = pool.acquire().await.unwrap();
    let tag = prostor_store::tags::insert(&mut conn, actor.user(), "Срочная задача", None)
        .await
        .unwrap();
    prostor_store::tags::add(&mut conn, issue.id, tag)
        .await
        .unwrap();
    drop(conn);
    change_description(pool, &actor, &issue, "untag").await;
    let held = prostor_store::tags::all_on_issues(pool, std::slice::from_ref(&issue.id))
        .await
        .unwrap();
    assert!(held.is_empty(), "the tag left in any case: {held:?}");
}

// --- The time sets of step 2.4 (§13): the two timers and the spent time policy, each in a
// project of the instance's either language (D-076), and the time events of the webhooks ---

use prostor_domain::automation::requirements::Unmet;
use prostor_domain::issues::values::Value;
use prostor_service::time::entries::{self, EntryPatch, NewEntry};

/// What the timer sets name in the instance's language: the fields they require and the texts
/// their catalogs answer.
struct TimerWords {
    language: Language,
    timer_time: &'static str,
    timer: &'static str,
    start: &'static str,
    stop: &'static str,
    in_progress: &'static str,
    other: &'static str,
    work_description: &'static str,
    stopwatch_description: &'static str,
    too_old: &'static str,
}

fn timer_words(language: &str) -> TimerWords {
    match language {
        "ru" => TimerWords {
            language: Language::Ru,
            timer_time: "Начало отсчёта",
            timer: "Таймер",
            start: "Старт",
            stop: "Стоп",
            in_progress: "В работе",
            other: "Открыта",
            work_description: "Таймер: время в работе",
            stopwatch_description: "Таймер-секундомер",
            too_old: "слишком давняя",
        },
        _ => TimerWords {
            language: Language::En,
            timer_time: "Timer time",
            timer: "Timer",
            start: "Start",
            stop: "Stop",
            in_progress: "In progress",
            other: "Open",
            work_description: "Work timer: the time in progress",
            stopwatch_description: "Stopwatch timer",
            too_old: "too far back",
        },
    }
}

/// A project with tracking on, in the given language.
async fn tracked_project_in(
    pool: &PgPool,
    actor: &Access,
    key: &str,
    language: Language,
) -> ProjectId {
    let id = project_in(pool, actor, Template::Blank, key, language).await;
    track(pool, actor, id).await;
    id
}

/// A date-time field of the project, by its name.
async fn date_time_field(pool: &PgPool, actor: &Access, project: ProjectId, name: &str) {
    use prostor_service::project_fields::{self, AttachInput};
    project_fields::attach(
        pool,
        actor,
        project,
        AttachInput::New {
            name: name.to_owned(),
            kind: prostor_domain::fields::FieldKind::DateTime,
            multi: false,
            aliases: Vec::new(),
        },
    )
    .await
    .unwrap();
}

/// An enum field of the project holding its values, by their names; answers the set's id.
async fn enum_field(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    name: &str,
    values: &[&str],
) -> i64 {
    use prostor_service::project_fields::{self, AttachInput};
    let set = project_fields::attach(
        pool,
        actor,
        project,
        AttachInput::New {
            name: name.to_owned(),
            kind: prostor_domain::fields::FieldKind::Enum,
            multi: false,
            aliases: Vec::new(),
        },
    )
    .await
    .unwrap()
    .set
    .unwrap()
    .id;
    for value in values {
        add_value(pool, actor, set, value).await;
    }
    set
}

/// Writes a date-time field by its name from RFC 3339 text; `None` clears it.
async fn set_date_time(
    pool: &PgPool,
    actor: &Access,
    issue: &Issue,
    name: &str,
    text: Option<&str>,
) -> prostor_service::rules::Answer<issues::One> {
    let field = field_by_name(pool, actor, issue, name).await;
    issues::set_field(
        pool,
        actor,
        Origin::Web,
        issue.id,
        field,
        issues::FieldChange::Set(
            text.map(|text| prostor_domain::issues::values::Input::Text(text.to_owned())),
        ),
        false,
    )
    .await
    .unwrap_or_else(|error| panic!("set {name}: {error:?}"))
}

/// The moment a date-time field holds, by its name.
async fn date_time_value(
    pool: &PgPool,
    actor: &Access,
    issue: &Issue,
    name: &str,
) -> Option<OffsetDateTime> {
    match named_field_value(pool, actor, issue, name).await {
        Some(Value::DateTime(at)) => Some(at),
        Some(_) => panic!("{name} holds no date and time"),
        None => None,
    }
}

/// A whole moment `days` days back: for the domain's count, as the field stores it and as the
/// text a field holds.
fn days_back(days: i64) -> (jiff::Zoned, OffsetDateTime, String) {
    let seconds = (jiff::Timestamp::now().as_millisecond() - days * 86400000).div_euclid(1000);
    let at = OffsetDateTime::from_unix_timestamp(seconds).unwrap();
    let text = at
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let moment = jiff::Timestamp::from_second(seconds)
        .unwrap()
        .to_zoned(jiff::tz::TimeZone::UTC);
    (moment, at, text)
}

fn utc_now() -> jiff::Zoned {
    jiff::Timestamp::now().to_zoned(jiff::tz::TimeZone::UTC)
}

/// The working minutes the default schedule counts between two moments.
fn minutes_between(start: &jiff::Zoned, end: &jiff::Zoned) -> i64 {
    prostor_domain::time::working_minutes(
        &prostor_domain::time::WorkSchedule::default(),
        start,
        end,
    )
}

/// How many of the answer's messages carry the code.
fn times_said(answer: &prostor_service::rules::Answer<issues::One>, code: &str) -> usize {
    answer
        .messages
        .iter()
        .filter(|message| message.code == code)
        .count()
}

/// The entries of an issue as the service lists them, the deleted among them.
async fn listed(
    pool: &PgPool,
    actor: &Access,
    issue: IssueId,
) -> Vec<prostor_store::time::entries::Entry> {
    entries::list(pool, actor, issue, None, 100)
        .await
        .unwrap()
        .entries
}

/// A plain record of `minutes` on `date` by `author`.
fn record(date: time::Date, minutes: i32, author: prostor_domain::UserId) -> NewEntry {
    NewEntry {
        date,
        minutes,
        r#type: None,
        attributes: Vec::new(),
        author,
        description: None,
    }
}

/// A calendar day `offset` days from today, in the instance's zone — UTC in the tests.
fn day(offset: i64) -> time::Date {
    OffsetDateTime::now_utc()
        .date()
        .checked_add(time::Duration::days(offset))
        .unwrap()
}

/// Whether an unmet requirement of the set in the project matches.
async fn unmet(
    pool: &PgPool,
    actor: &Access,
    set: i64,
    project: ProjectId,
    wanted: impl Fn(&Unmet) -> bool,
) -> bool {
    aut::get(pool, actor, set)
        .await
        .unwrap()
        .needs
        .iter()
        .filter(|need| need.project == project)
        .flat_map(|need| &need.unmet)
        .any(wanted)
}

/// The first request a listener saw; when none comes, the set's rule log says why.
async fn first_request(
    pool: &PgPool,
    actor: &Access,
    set: i64,
    mut seen: tokio::sync::oneshot::Receiver<Vec<String>>,
) -> Vec<String> {
    for _ in 0..400 {
        match seen.try_recv() {
            Ok(lines) => return lines,
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => break,
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {}
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let lines = aut::log(pool, actor, set, None, 100)
        .await
        .unwrap_or_default();
    let jobs: Vec<(String, i32, Option<String>)> = sqlx::query_as(
        "select state, attempts, last_error
         from jobs where kind = 'automation.webhook' order by id",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    panic!(
        "no delivery came; the rule log: {:?}; the jobs: {jobs:?}",
        lines.iter().map(|line| &line.message).collect::<Vec<_>>()
    );
}

/// AUT-075, TIME-059: entering the in-progress state starts the timer — the field takes now
/// and the rule says so once; leaving it logs the working minutes since the stored moment as
/// one entry by the person who left, with no type and the catalog's description, and the
/// moment stays; leaving without a start logs nothing. No setup in a project of either
/// language.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_075_the_work_timer_starts_and_logs_time() {
    for language in ["en", "ru"] {
        let db = TestDb::new().await;
        let pool = db.pool();
        let actor = admin_in(pool, language).await;
        let words = timer_words(language);
        let project = tracked_project_in(pool, &actor, "WTIM", words.language).await;
        date_time_field(pool, &actor, project, words.timer_time).await;
        let set = attach_builtin(pool, &actor, project, "work-timer").await;
        assert!(
            !needs_setup(pool, &actor, set, project).await,
            "the set needs no setup in a {language} project"
        );

        // Entering: the field takes now — to the second, the field's precision — and the
        // rule says so once.
        let issue = new_issue(pool, &actor, project, "Timed work").await;
        let before = OffsetDateTime::now_utc().unix_timestamp();
        let answer = set_state_in(pool, &actor, &issue, words.in_progress)
            .await
            .unwrap();
        let after = OffsetDateTime::now_utc().unix_timestamp();
        assert_eq!(times_said(&answer, "started"), 1);
        let taken = date_time_value(pool, &actor, &issue, words.timer_time)
            .await
            .unwrap();
        assert!(
            (before..=after).contains(&taken.unix_timestamp()),
            "the field takes now: {taken}"
        );
        // Another change of an issue in progress leaves the moment alone.
        let (past, past_at, past_text) = days_back(2);
        set_date_time(pool, &actor, &issue, words.timer_time, Some(&past_text)).await;
        change_description(pool, &actor, &issue, "Still at it").await;
        assert_eq!(
            date_time_value(pool, &actor, &issue, words.timer_time).await,
            Some(past_at)
        );

        // Leaving: one entry for the working minutes since, by the person who left.
        let before = utc_now();
        let answer = set_state_in(pool, &actor, &issue, words.other)
            .await
            .unwrap();
        let after = utc_now();
        assert_eq!(times_said(&answer, "logged"), 1);
        let stored = listed(pool, &actor, issue.id).await;
        assert_eq!(stored.len(), 1, "{stored:?}");
        let entry = &stored[0];
        assert_eq!(entry.author_id, actor.user());
        assert_eq!(entry.type_id, None);
        assert_eq!(entry.description.as_deref(), Some(words.work_description));
        assert_eq!(entry.date, OffsetDateTime::now_utc().date());
        assert!(
            (minutes_between(&past, &before)..=minutes_between(&past, &after))
                .contains(&i64::from(entry.minutes)),
            "the working minutes since the moment: {}",
            entry.minutes
        );
        // The field is not cleared.
        assert_eq!(
            date_time_value(pool, &actor, &issue, words.timer_time).await,
            Some(past_at)
        );

        // Leaving without a start logs nothing.
        let bare = new_issue(pool, &actor, project, "No start").await;
        set_state_in(pool, &actor, &bare, words.in_progress)
            .await
            .unwrap();
        set_date_time(pool, &actor, &bare, words.timer_time, None).await;
        let answer = set_state_in(pool, &actor, &bare, words.other)
            .await
            .unwrap();
        assert_eq!(times_said(&answer, "logged"), 0);
        assert!(listed(pool, &actor, bare.id).await.is_empty());
    }
}

/// AUT-089, TIME-060: Start keeps the moment and says so once; Stop after a Start logs the
/// working minutes since it as one entry by the person who stopped, with no type and the
/// catalog's description; a Stop without a Start says so and logs nothing; `counting: all`
/// counts every minute, and `work_type` names the entry's type. In a project of either
/// language.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aut_089_the_stopwatch_counts_from_start_to_stop() {
    use prostor_service::time::tracking;
    for language in ["en", "ru"] {
        let db = TestDb::new().await;
        let pool = db.pool();
        let actor = admin_in(pool, language).await;
        let words = timer_words(language);
        let project = tracked_project_in(pool, &actor, "SWAT", words.language).await;
        enum_field(
            pool,
            &actor,
            project,
            words.timer,
            &[words.start, words.stop],
        )
        .await;
        date_time_field(pool, &actor, project, words.timer_time).await;
        let set = attach_builtin(pool, &actor, project, "stopwatch-timer").await;
        assert!(
            !needs_setup(pool, &actor, set, project).await,
            "the set needs no setup in a {language} project"
        );

        // Start keeps the moment and says so once.
        let issue = new_issue(pool, &actor, project, "First run").await;
        let start = value_by_name(pool, &actor, &issue, words.timer, words.start).await;
        let stop = value_by_name(pool, &actor, &issue, words.timer, words.stop).await;
        let answer = set_named_field_to(pool, &actor, &issue, words.timer, start).await;
        assert_eq!(times_said(&answer, "started"), 1);
        assert!(
            date_time_value(pool, &actor, &issue, words.timer_time)
                .await
                .is_some()
        );

        // Stop logs the working minutes since the stored moment, by the person who stopped.
        let (past, _, past_text) = days_back(3);
        set_date_time(pool, &actor, &issue, words.timer_time, Some(&past_text)).await;
        let before = utc_now();
        let answer = set_named_field_to(pool, &actor, &issue, words.timer, stop).await;
        let after = utc_now();
        assert_eq!(times_said(&answer, "logged"), 1);
        let stored = listed(pool, &actor, issue.id).await;
        assert_eq!(stored.len(), 1, "{stored:?}");
        let entry = &stored[0];
        assert_eq!(entry.author_id, actor.user());
        assert_eq!(entry.type_id, None);
        assert_eq!(
            entry.description.as_deref(),
            Some(words.stopwatch_description)
        );
        assert_eq!(entry.date, OffsetDateTime::now_utc().date());
        assert!(
            (minutes_between(&past, &before)..=minutes_between(&past, &after))
                .contains(&i64::from(entry.minutes)),
            "the working minutes since the moment: {}",
            entry.minutes
        );

        // Stop without a Start says so and logs nothing.
        let cold = new_issue(pool, &actor, project, "Never started").await;
        let answer = set_named_field_to(pool, &actor, &cold, words.timer, stop).await;
        assert_eq!(times_said(&answer, "not_started"), 1);
        // A Start whose moment is gone counts as no start.
        let lost = new_issue(pool, &actor, project, "Lost start").await;
        set_named_field_to(pool, &actor, &lost, words.timer, start).await;
        set_date_time(pool, &actor, &lost, words.timer_time, None).await;
        let answer = set_named_field_to(pool, &actor, &lost, words.timer, stop).await;
        assert_eq!(times_said(&answer, "not_started"), 1);
        assert!(listed(pool, &actor, cold.id).await.is_empty());
        assert!(listed(pool, &actor, lost.id).await.is_empty());

        // `counting: all` counts every minute, and `work_type` names the entry's type.
        let offered = tracking::get(pool, &actor, project).await.unwrap();
        let work_type = offered
            .lists
            .iter()
            .find(|list| {
                list.attribute.builtin.as_deref()
                    == Some(prostor_domain::time::attributes::WORK_TYPE)
            })
            .unwrap()
            .values[0]
            .clone();
        aut::put_settings(
            pool,
            actor.user(),
            &actor,
            set,
            Some(project),
            &[
                (
                    "counting".to_owned(),
                    aut::SettingInput::Plain(serde_json::json!("all")),
                ),
                (
                    "work-type".to_owned(),
                    aut::SettingInput::Plain(serde_json::json!(work_type.name)),
                ),
            ],
            None,
        )
        .await
        .unwrap();
        let round = new_issue(pool, &actor, project, "Round the clock").await;
        set_named_field_to(pool, &actor, &round, words.timer, start).await;
        set_date_time(pool, &actor, &round, words.timer_time, Some(&past_text)).await;
        let before = utc_now();
        let answer = set_named_field_to(pool, &actor, &round, words.timer, stop).await;
        let after = utc_now();
        assert_eq!(times_said(&answer, "logged"), 1);
        let stored = listed(pool, &actor, round.id).await;
        assert_eq!(stored.len(), 1, "{stored:?}");
        assert_eq!(stored[0].type_id, Some(work_type.id));
        let elapsed = |at: &jiff::Zoned| {
            (at.timestamp().as_millisecond() - past.timestamp().as_millisecond()).div_euclid(60000)
        };
        assert!(
            (elapsed(&before)..=elapsed(&after)).contains(&i64::from(stored[0].minutes)),
            "every minute of the elapsed time: {}",
            stored[0].minutes
        );
        assert!(stored[0].minutes > 3 * 24 * 50, "{}", stored[0].minutes);
    }
}

/// TIME-059: the work timer waits for tracking and for its start-moment field, and needs
/// nothing else. In a project of either language.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn time_059_the_work_timer_waits_for_tracking_and_the_moment_field() {
    for language in ["en", "ru"] {
        let db = TestDb::new().await;
        let pool = db.pool();
        let actor = admin_in(pool, language).await;
        let words = timer_words(language);
        let project = project_in(pool, &actor, Template::Blank, "WTNE", words.language).await;
        let set = attach_builtin(pool, &actor, project, "work-timer").await;
        assert!(needs_setup(pool, &actor, set, project).await);
        assert!(
            unmet(pool, &actor, set, project, |one| matches!(
                one,
                Unmet::TimeTracking
            ))
            .await
        );
        track(pool, &actor, project).await;
        assert!(
            unmet(pool, &actor, set, project, |one| matches!(
                one,
                Unmet::Field { alias, .. } if alias == "timer"
            ))
            .await
        );
        date_time_field(pool, &actor, project, words.timer_time).await;
        assert!(!needs_setup(pool, &actor, set, project).await);
    }
}

/// TIME-060: the stopwatch waits for tracking, for both values of its field and for the
/// start-moment field. In a project of either language.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn time_060_the_stopwatch_waits_for_its_values_and_the_moment_field() {
    for language in ["en", "ru"] {
        let db = TestDb::new().await;
        let pool = db.pool();
        let actor = admin_in(pool, language).await;
        let words = timer_words(language);
        let project = project_in(pool, &actor, Template::Blank, "SWNE", words.language).await;
        let set = attach_builtin(pool, &actor, project, "stopwatch-timer").await;
        assert!(needs_setup(pool, &actor, set, project).await);
        track(pool, &actor, project).await;
        let set_of_timer = enum_field(pool, &actor, project, words.timer, &[words.start]).await;
        assert!(
            unmet(pool, &actor, set, project, |one| matches!(
                one,
                Unmet::Value { alias, .. } if alias == "stop"
            ))
            .await
        );
        add_value(pool, &actor, set_of_timer, words.stop).await;
        assert!(
            unmet(pool, &actor, set, project, |one| matches!(
                one,
                Unmet::Field { alias, .. } if alias == "timer_time"
            ))
            .await
        );
        date_time_field(pool, &actor, project, words.timer_time).await;
        assert!(!needs_setup(pool, &actor, set, project).await);
    }
}

/// TIME-062: the policy lets today and the seventh day back pass, refuses the eighth and a
/// future date, refuses an edit to an old date and a deletion — each refusal rolls the change
/// back — and its settings let each through. The words follow the instance language.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn time_062_the_policy_blocks_old_future_and_deleted_entries() {
    for language in ["en", "ru"] {
        let db = TestDb::new().await;
        let pool = db.pool();
        let actor = admin_in(pool, language).await;
        let words = timer_words(language);
        let project = tracked_project_in(pool, &actor, "POLC", words.language).await;
        let set = attach_builtin(pool, &actor, project, "spent-time-policy").await;
        assert!(
            !needs_setup(pool, &actor, set, project).await,
            "the set needs no setup in a {language} project"
        );
        let issue = new_issue(pool, &actor, project, "Under the policy").await;
        let me = actor.user();
        let today = day(0);

        let logged = entries::add(
            pool,
            &actor,
            Origin::Web,
            issue.id,
            vec![record(today, 30, me), record(day(-7), 30, me)],
        )
        .await
        .unwrap();
        let id = logged.entries[0].id;
        let refused = entries::add(
            pool,
            &actor,
            Origin::Web,
            issue.id,
            vec![record(day(-8), 30, me)],
        )
        .await
        .unwrap_err();
        assert!(
            matches!(&refused, Error::Refused(message) if message.contains(words.too_old)),
            "a date too far back: {refused:?}"
        );
        let refused = entries::add(
            pool,
            &actor,
            Origin::Web,
            issue.id,
            vec![record(day(1), 30, me)],
        )
        .await
        .unwrap_err();
        assert!(
            matches!(refused, Error::Refused(_)),
            "a future date: {refused:?}"
        );
        // An edit to an old date is refused too, and the entry stands as it was.
        let refused = entries::update(
            pool,
            &actor,
            Origin::Web,
            id,
            EntryPatch {
                date: Some(day(-10)),
                version: logged.entries[0].version,
                ..EntryPatch::default()
            },
        )
        .await
        .unwrap_err();
        assert!(matches!(refused, Error::Refused(_)), "{refused:?}");
        assert_eq!(
            entries::get(pool, &actor, id).await.unwrap().entry.date,
            today
        );
        // A deletion is refused, and the entry stays.
        let refused = entries::delete(pool, &actor, Origin::Web, id)
            .await
            .unwrap_err();
        assert!(matches!(refused, Error::Refused(_)), "{refused:?}");
        assert!(
            !entries::get(pool, &actor, id)
                .await
                .unwrap()
                .entry
                .is_deleted()
        );
        assert_eq!(listed(pool, &actor, issue.id).await.len(), 2);

        // The settings let each through.
        aut::put_settings(
            pool,
            actor.user(),
            &actor,
            set,
            Some(project),
            &[
                (
                    "max-age-days".to_owned(),
                    aut::SettingInput::Plain(serde_json::json!(-1)),
                ),
                (
                    "allow-future".to_owned(),
                    aut::SettingInput::Plain(serde_json::json!(true)),
                ),
                (
                    "block-delete".to_owned(),
                    aut::SettingInput::Plain(serde_json::json!(false)),
                ),
            ],
            None,
        )
        .await
        .unwrap();
        entries::add(
            pool,
            &actor,
            Origin::Web,
            issue.id,
            vec![record(day(-30), 30, me)],
        )
        .await
        .unwrap();
        entries::add(
            pool,
            &actor,
            Origin::Web,
            issue.id,
            vec![record(day(5), 30, me)],
        )
        .await
        .unwrap();
        entries::delete(pool, &actor, Origin::Web, id)
            .await
            .unwrap();
        let stored = listed(pool, &actor, issue.id).await;
        assert_eq!(stored.iter().filter(|entry| !entry.is_deleted()).count(), 3);
    }
}

/// AUT-102: an attached outgoing-webhooks set posts the three time-entry events to their own
/// lists — an entry rides with its minutes, its author's login and its type's name — and no
/// other list hears of it.
#[tokio::test(flavor = "multi_thread")]
async fn aut_102_webhooks_carry_the_time_entry_events() {
    prostor_service::automation::http::set_shared(true);
    for language in ["en", "ru"] {
        let db = TestDb::new().await;
        let pool = db.pool();
        let actor = admin_in(pool, language).await;
        let words = timer_words(language);
        let project = tracked_project_in(pool, &actor, "THOOK", words.language).await;
        let set = attach_builtin(pool, &actor, project, "outgoing-webhooks").await;
        let (added_url, added) = echo_listener().await;
        let (updated_url, updated) = echo_listener().await;
        let (removed_url, removed) = echo_listener().await;
        let (comment_url, commented) = echo_listener().await;
        aut::put_settings(
            pool,
            actor.user(),
            &actor,
            set,
            Some(project),
            &[
                (
                    "urls-time-entry-added".to_owned(),
                    aut::SettingInput::Plain(serde_json::json!(added_url)),
                ),
                (
                    "urls-time-entry-updated".to_owned(),
                    aut::SettingInput::Plain(serde_json::json!(updated_url)),
                ),
                (
                    "urls-time-entry-removed".to_owned(),
                    aut::SettingInput::Plain(serde_json::json!(removed_url)),
                ),
                // A comment list beside them: an event's key is spelled as its setting.
                (
                    "urls-comment-added".to_owned(),
                    aut::SettingInput::Plain(serde_json::json!(comment_url)),
                ),
            ],
            None,
        )
        .await
        .unwrap();
        let issue = new_issue(pool, &actor, project, "Timed").await;
        prostor_service::comments::create(
            pool,
            &actor,
            Origin::Web,
            issue.id,
            prostor_service::comments::NewComment {
                text: "Look here".to_owned(),
                ..prostor_service::comments::NewComment::default()
            },
        )
        .await
        .unwrap();
        let today = day(0);
        let logged = entries::add(
            pool,
            &actor,
            Origin::Web,
            issue.id,
            vec![record(today, 30, actor.user())],
        )
        .await
        .unwrap();
        let id = logged.entries[0].id;
        entries::update(
            pool,
            &actor,
            Origin::Web,
            id,
            EntryPatch {
                minutes: Some(45),
                version: logged.entries[0].version,
                ..EntryPatch::default()
            },
        )
        .await
        .unwrap();
        entries::delete(pool, &actor, Origin::Web, id)
            .await
            .unwrap();

        let _runner = webhook_runner(pool);
        for (event, seen) in [
            ("comment.added", commented),
            ("time_entry.added", added),
            ("time_entry.updated", updated),
            ("time_entry.removed", removed),
        ] {
            let lines = first_request(pool, &actor, set, seen).await;
            let body = lines
                .iter()
                .find_map(|line| line.strip_prefix("body "))
                .unwrap_or_default();
            let payload: serde_json::Value = serde_json::from_str(body).unwrap();
            assert_eq!(payload["event"], event, "{payload}");
            assert_eq!(payload["issue"]["id"], serde_json::json!(issue.id));
            if event == "comment.added" {
                assert_eq!(payload["comments"][0]["text"], "Look here", "{payload}");
                continue;
            }
            let entry = &payload["time_entries"][0];
            assert_eq!(entry["id"], serde_json::json!(id));
            assert_eq!(
                entry["minutes"],
                if event == "time_entry.added" { 30 } else { 45 }
            );
            assert_eq!(entry["author"], "admin");
            assert_eq!(entry["type"], serde_json::Value::Null);
            assert_eq!(entry["date"], serde_json::json!(today));
        }
    }
}
