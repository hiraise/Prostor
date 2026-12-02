//! Action rules (§7.4, AUT-007–AUT-009, CMD-022, 2.3c-3): an `action` module declares an
//! instance-wide unique command word and runs once per selected entity as the invoking user,
//! inside the request's transaction — over issues through the command engine, over issue
//! comments and attachments through [`run`] (the menus of 2.3d-3 call it). A false guard
//! means the action does not apply: the word leaves completion, the menu item hides, and an
//! apply skips the issue instead of failing it. The one value an action asks for (AUT-009)
//! reaches the run as `ctx.input`; the entity it runs over is `ctx.target`.

use std::collections::BTreeMap;

use prostor_domain::ProjectId;
use prostor_domain::access::Access;
use prostor_domain::automation::requirements::Requirements;
use prostor_store::attachments as store_attachments;
use prostor_store::automation as store;
use prostor_store::comments as store_comments;
use prostor_store::issues::Issue;
use serde_json::Value as Json;
use serde_json::json;
use sqlx::PgConnection;
use sqlx::PgPool;

use crate::Error;
use crate::live::Batch;
use crate::rules::Message;

use super::Journal;
use super::engine::{self, Label, Rule};

/// One attached, enabled action module with what its declaration says: the word (unique across
/// the instance, checked on save), the menu title, the one value it may ask for and the
/// requirements it declares.
#[derive(Debug, Clone)]
pub struct Attached {
    pub(crate) rule: Rule,
    pub word: String,
    pub title: String,
    pub input: Option<prostor_script::Input>,
    pub requirements: Requirements,
}

/// The project's attached, enabled actions that compile, in set order. The word itself lives in
/// the module's declaration, so the sets compile here — through the cache of `compile_of`, one
/// compile per set version.
pub async fn of(conn: &mut PgConnection, project: ProjectId) -> Result<Vec<Attached>, Error> {
    let mut attached = Vec::new();
    for row in store::action_modules(&mut *conn, project).await? {
        let modules = store::modules(&mut *conn, row.set_id).await?;
        let outcome = super::compile_of(row.set_id, &modules);
        let Some(declaration) = outcome.declarations.get(&row.module_name) else {
            continue;
        };
        let Some(word) = declaration.command.clone() else {
            continue;
        };
        attached.push(Attached {
            rule: Rule {
                set: row.set_id,
                module: row.module_id,
                name: row.module_name.clone(),
                project: None,
                label: Label {
                    set: row.set_machine_name.clone(),
                    module: row.module_name.clone(),
                },
            },
            word,
            title: declaration.title.clone(),
            input: declaration.input.clone(),
            requirements: declaration.requirements.clone(),
        });
    }
    Ok(attached)
}

/// The entity an action runs over (AUT-008): an issue, an issue comment or an issue
/// attachment. Article targets wait for their entities (2.6).
#[derive(Debug, Clone, Copy)]
pub enum Target {
    Issue(prostor_domain::IssueId),
    Comment(prostor_domain::CommentId),
    Attachment(prostor_domain::AttachmentId),
}

impl Target {
    /// The issue every target hangs off — a plain read, no lock: the issue locks first, as
    /// every writer of it locks it, and the target's own row after ([`hold`]).
    async fn issue_of(&self, conn: &mut PgConnection) -> Result<prostor_domain::IssueId, Error> {
        match self {
            Target::Issue(issue) => Ok(*issue),
            Target::Comment(id) => Ok(store_comments::get(&mut *conn, *id)
                .await?
                .ok_or(Error::NotFound("no such comment"))?
                .issue_id),
            Target::Attachment(id) => Ok(store_attachments::get(&mut *conn, *id)
                .await?
                .ok_or(Error::NotFound("no such attachment"))?
                .issue_id),
        }
    }

    /// Locks the target's own row for the rest of the transaction — it must not change or go
    /// between the look-up and the run — and answers the JSON the run's `ctx.target` holds.
    async fn hold(&self, conn: &mut PgConnection) -> Result<Json, Error> {
        match self {
            Target::Issue(issue) => Ok(json!({ "type": "issue", "id": issue })),
            Target::Comment(id) => {
                let comment = store_comments::lock(conn, *id)
                    .await?
                    .ok_or(Error::NotFound("no such comment"))?;
                Ok(json!({
                    "type": "comment",
                    "id": comment.id,
                    "issue": comment.issue_id,
                    "deleted": comment.is_deleted(),
                }))
            }
            Target::Attachment(id) => {
                let file = store_attachments::lock(conn, *id)
                    .await?
                    .ok_or(Error::NotFound("no such attachment"))?;
                Ok(json!({
                    "type": "attachment",
                    "id": file.id,
                    "issue": file.issue_id,
                    "name": file.name,
                    "deleted": file.is_deleted(),
                }))
            }
        }
    }
}

/// Whether `value` fits an input of `kind` (AUT-009) — the shape only. Scalars answer to their
/// JSON type (a string of digits is a number: form fields send text); the entity kinds are the
/// name or id the rule resolves itself through the script API (`ctx.users.find`,
/// `ctx.issues.find`…), which knows the project's vocabulary and the invoking user's rights.
pub(crate) fn check_input(kind: &str, value: &Json) -> std::result::Result<(), String> {
    let text = |value: &Json, not_blank: bool| match value {
        Json::String(text) => !not_blank || !text.trim().is_empty(),
        _ => false,
    };
    let fits = match kind {
        "string" | "build" => text(value, true),
        "integer" => match value {
            Json::Number(number) => {
                number.is_i64()
                    || number.is_u64()
                    || number.as_f64().is_some_and(|float| float.fract() == 0.0)
            }
            Json::String(digits) => digits.trim().parse::<i64>().is_ok(),
            _ => false,
        },
        "float" => match value {
            Json::Number(_) => true,
            Json::String(digits) => digits.trim().parse::<f64>().is_ok(),
            _ => false,
        },
        "date" | "date-time" | "period" => text(value, true),
        // issue, project, user, group, tag, enum-value, field-value, version, state.
        _ => text(value, true) || matches!(value, Json::Number(_)),
    };
    if fits {
        Ok(())
    } else {
        Err(format!(
            "the value does not fit an input of the kind `{kind}`"
        ))
    }
}

/// What the guards of the project's actions answered for one issue (AUT-007): `module id →
/// allowed`. A rule whose requirements the project does not meet counts as refusing, and a
/// guard that fails to run does too — its problem lands in the rule log, where its author
/// sees it.
pub async fn guards(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    issue: prostor_domain::IssueId,
) -> Result<BTreeMap<i64, bool>, Error> {
    let mut conn = pool.acquire().await?;
    let actions = of(&mut conn, project).await?;
    let mut out = BTreeMap::new();
    for attached in &actions {
        let resolution = super::needs::one(&mut conn, &attached.requirements, project).await?;
        if !resolution.unmet.is_empty() {
            out.insert(attached.rule.module, false);
            continue;
        }
        let modules = store::modules(&mut *conn, attached.rule.set).await?;
        let outcome = super::compile_of(attached.rule.set, &modules);
        let Some(compiled) = outcome.compiled.as_ref() else {
            out.insert(attached.rule.module, false);
            continue;
        };
        let snapshot = engine::Snapshot::build(
            &mut conn,
            attached.rule.set,
            issue,
            &Journal::new(),
            &resolution,
            actor,
        )
        .await?;
        let verdict = engine::guard_of(pool, compiled, &attached.rule.name, snapshot).await?;
        if let Some(problem) = verdict.problems.first() {
            store::append_log(
                &mut conn,
                attached.rule.set,
                attached.rule.module,
                Some(project),
                "error",
                &format!(
                    "the guard failed at line {:?}: {}",
                    problem.line, problem.message
                ),
            )
            .await?;
        }
        out.insert(attached.rule.module, verdict.allowed);
    }
    Ok(out)
}

/// One action as the entity menus list it (AUT-007, AUT-008).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub word: String,
    pub title: String,
    pub input: Option<prostor_script::Input>,
}

/// The actions the caller may run over an issue and over its comments and attachments
/// (AUT-007, AUT-008): what the issue's project attaches, less the ones whose guard answered
/// false for the issue. An action is the caller's own act and takes their right to change the
/// issue (see [`run_within`]), so the answer is empty where they lack it — the menus then have
/// nothing to show.
pub async fn listed(
    pool: &PgPool,
    actor: &Access,
    issue: prostor_domain::IssueId,
) -> Result<Vec<Item>, Error> {
    let mut conn = pool.acquire().await?;
    let found = prostor_store::issues::get(&mut *conn, issue).await?;
    let (issue, _) = crate::issues::checked(&mut conn, actor, found).await?;
    if prostor_domain::issues::rights::may_update(actor, &crate::issues::facts(&issue)).is_err() {
        return Ok(Vec::new());
    }
    let project = issue.project_id;
    let allowed = guards(pool, actor, project, issue.id).await?;
    Ok(of(&mut conn, project)
        .await?
        .into_iter()
        .filter(|attached| allowed.get(&attached.rule.module).copied().unwrap_or(false))
        .map(|attached| Item {
            word: attached.word,
            title: attached.title,
            input: attached.input,
        })
        .collect())
}

/// [`run`] over an entity of `issue` — the entity menus' call (2.3d-3): the issue itself, or
/// one of its comments or attachments. An entity of another issue is not found.
pub async fn run_within_issue(
    pool: &PgPool,
    actor: &Access,
    issue: prostor_domain::IssueId,
    target: Target,
    word: &str,
    input: Option<Json>,
) -> Result<Answer, Error> {
    let mut conn = pool.acquire().await?;
    if target.issue_of(&mut conn).await? != issue {
        return Err(Error::NotFound(
            "no such comment or attachment in the issue",
        ));
    }
    drop(conn);
    run(pool, actor, target, word, input).await
}

/// What one action run answered: whether it ran, and what the rules said. A guard that answers
/// false is not an error — the action does not apply to this entity.
#[derive(Debug, Default)]
pub struct Answer {
    pub applied: bool,
    pub messages: Vec<Message>,
}

/// Runs an action by its word over one entity as the invoking user, inside one transaction
/// (§7.4): the run's writes apply as trusted writes, then the on-change rules of the project
/// see them, and a blocking check or a failure rolls the whole request back.
pub async fn run(
    pool: &PgPool,
    actor: &Access,
    target: Target,
    word: &str,
    input: Option<Json>,
) -> Result<Answer, Error> {
    let mut tx = pool.begin().await?;
    let mut batch = Batch::new();
    let mut journal = Journal::new();
    let mut answer = Answer::default();
    // The issue locks as any change would — the run writes through the engine's trusted path
    // — and the target's own row after it.
    let issue = target.issue_of(&mut tx).await?;
    let (locked, _) = crate::issues::lock_for_change(&mut tx, actor, issue).await?;
    let target_json = target.hold(&mut tx).await?;
    let project = locked.project_id;
    let attached = of(&mut tx, project)
        .await?
        .into_iter()
        .find(|found| found.word == word.trim())
        .ok_or_else(|| Error::Refused(format!("no action '{word}'").into()))?;
    answer.applied = run_within(
        pool,
        &mut tx,
        &mut batch,
        &mut journal,
        actor,
        &locked,
        &attached,
        input,
        false,
        &mut answer.messages,
        Some(target_json),
    )
    .await?;
    if answer.applied {
        crate::automation::run(
            pool,
            &mut tx,
            &mut batch,
            &mut journal,
            actor,
            &mut answer.messages,
        )
        .await?;
    }
    if !batch.is_empty() {
        batch.publish(&mut tx).await?;
    }
    tx.commit().await?;
    Ok(answer)
}

/// The core of a run over a locked issue, on the caller's transaction (the command engine's
/// per-issue transaction, or [`run`]'s own): the invoking user's right to change the issue,
/// then what the project still attaches — the plan resolved over the target projects, the
/// issue's own project decides — the requirements, the module with its input, its target and
/// the command's silence, and what the rule wrote.
/// Answers false when the action does not apply here: not attached, inactive, or its guard
/// answered false.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_within(
    pool: &PgPool,
    conn: &mut PgConnection,
    batch: &mut Batch,
    journal: &mut Journal,
    actor: &Access,
    issue: &Issue,
    attached: &Attached,
    input: Option<Json>,
    silent: bool,
    messages: &mut Vec<Message>,
    target: Option<Json>,
) -> Result<bool, Error> {
    let project = issue.project_id;
    // The invoking user's own right to change this issue: an action is their act, not the
    // project's reaction to a change the rules were trusted with — and what the rule writes
    // goes the trusted way, where no writer asks again.
    prostor_domain::issues::rights::may_update(actor, &crate::issues::facts(issue))?;
    // The one value the action asks for (AUT-009): present, and of the shape it declared.
    if let Some(asked) = &attached.input {
        match input.as_ref() {
            None => {
                return Err(Error::Refused(
                    format!("the action '{}' asks for a value", attached.word).into(),
                ));
            }
            Some(value) => {
                check_input(&asked.kind, value).map_err(|message| Error::Refused(message.into()))?
            }
        }
    }
    let still = store::action_modules(&mut *conn, project)
        .await?
        .iter()
        .any(|found| found.module_id == attached.rule.module);
    if !still {
        return Ok(false);
    }
    let modules = store::modules(&mut *conn, attached.rule.set).await?;
    let outcome = super::compile_of(attached.rule.set, &modules);
    let Some(compiled) = outcome.compiled.as_ref() else {
        return Ok(false);
    };
    let resolution = super::needs::one(conn, &attached.requirements, project).await?;
    if !resolution.unmet.is_empty() {
        return Ok(false);
    }
    let mut mailed = std::collections::BTreeSet::new();
    let snapshot = engine::Snapshot::build(
        conn,
        attached.rule.set,
        issue.id,
        journal,
        &resolution,
        actor,
    )
    .await?;
    let skipped = engine::fire_action(
        pool,
        conn,
        batch,
        journal,
        actor,
        messages,
        &attached.rule,
        compiled,
        snapshot,
        input,
        target.unwrap_or_else(|| json!({ "type": "issue", "id": issue.id })),
        silent,
        &mut mailed,
    )
    .await?;
    Ok(!skipped)
}

#[cfg(test)]
mod tests {
    use super::check_input;
    use serde_json::json;

    /// Every kind of [`prostor_script::INPUT_TYPES`] with a fitting value and one that is not.
    #[test]
    fn every_input_kind_takes_its_shape_and_refuses_another() {
        let cases: [(&str, serde_json::Value, serde_json::Value); 16] = [
            ("string", json!("urgent"), json!(42)),
            ("integer", json!(3), json!("three")),
            ("integer", json!("7"), json!(2.5)),
            ("float", json!(1.5), json!("fast")),
            ("float", json!("2"), json!(true)),
            ("date", json!("2026-11-23"), json!(20261123)),
            ("date-time", json!("2026-11-23T10:00:00Z"), json!(["2026"])),
            ("period", json!("2w4d"), json!("")),
            ("issue", json!("PRJ-12"), json!({ "id": 12 })),
            ("project", json!(7), json!("")),
            ("user", json!("jane"), json!(null)),
            ("group", json!("mobile"), json!(false)),
            ("tag", json!("urgent"), json!(null)),
            ("build", json!("11240"), json!(11240.5)),
            ("enum-value", json!("Fixed"), json!(["Fixed"])),
            ("version", json!("2026.3"), json!("")),
        ];
        for (kind, fits, refuses) in cases {
            assert!(check_input(kind, &fits).is_ok(), "{kind} takes {fits}");
            assert!(
                check_input(kind, &refuses).is_err(),
                "{kind} refuses {refuses}"
            );
        }
        // A kind nothing declared still reads as an entity: a name or an id.
        assert!(check_input("field-value", &json!("Done")).is_ok());
        assert!(check_input("state", &json!(4)).is_ok());
    }
}
