//! Tracking as a setting of a project (TIME-009…TIME-013, TIME-045; plan §7.3): the switch, the
//! two fields, what a spent field holds before it becomes computed, and the lists the project
//! offers a new entry. Anyone who sees the project reads; `project.update` changes.

use prostor_domain::access::Access;
use prostor_domain::access::permission::Permission;
use prostor_domain::fields::FieldKind;
use prostor_domain::issues::values as rules;
use prostor_domain::time::attributes::WORK_TYPE;
use prostor_domain::time::rights::Abilities;
use prostor_domain::validation::Problem;
use prostor_domain::{Actor, FieldId, ProjectId};
use prostor_store::fields;
use prostor_store::jobs::{self, Job, JobState};
use prostor_store::projects;
use prostor_store::time::{self as store, Attribute, Balance, SpentField, Tracking, Value};
use prostor_store::{PgConnection, PgPool, audit};
use serde_json::json;

use super::jobs::{self as work, Setup};
use crate::projects::{lock_visible, require, require_active, visible};
use crate::{Error, Result};

/// A list the project offers, with the values a new entry may carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List {
    pub attribute: Attribute,
    /// The global values the project did not switch off, in their order, then its own.
    pub values: Vec<Value>,
}

/// What the project tab and the log dialog load.
#[derive(Debug, Clone)]
pub struct View {
    pub tracking: Tracking,
    /// The job that converts the project, from the request until it has finished.
    pub setup_job: Option<Job>,
    /// The lists the project offers, in their order.
    pub lists: Vec<List>,
    /// The lists of the instance the project does not offer yet, by name.
    pub available: Vec<Attribute>,
    pub can: Abilities,
    /// The project's version, as the rules tab answers it.
    pub version: i64,
}

/// Changes of the settings. An absent field stays as it is; `Some(None)` clears a slot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Change {
    pub enabled: Option<bool>,
    pub estimation_field_id: Option<Option<FieldId>>,
    pub spent_field_id: Option<Option<FieldId>>,
}

/// The settings with the lists the project offers. Anyone who sees the project reads (TIME-045).
pub async fn get(pool: &PgPool, viewer: &Access, id: ProjectId) -> Result<View> {
    let mut conn = pool.acquire().await?;
    let project = visible(&mut conn, viewer, id).await?;
    let tracking = store::tracking(&mut *conn, id).await?;
    let setup_job = match tracking.setup_job_id {
        Some(job) => jobs::get(pool, job)
            .await?
            .filter(|job| job.state != JobState::Finished),
        None => None,
    };
    let lists = lists(&mut conn, id).await?;
    let offered: Vec<i64> = lists.iter().map(|list| list.attribute.id).collect();
    let available = store::list(&mut *conn, None, i64::MAX)
        .await?
        .into_iter()
        .filter(|attribute| !attribute.is_archived() && !offered.contains(&attribute.id))
        .collect();
    Ok(View {
        tracking,
        setup_job,
        lists,
        available,
        can: Abilities::of(viewer, id),
        version: project.version,
    })
}

/// Changes the settings (TIME-009…TIME-013): the switch, the estimation field and the spent
/// field; tracking works without an estimation field (TIME-013). Needs `project.update`, an
/// active project and its version, and a change moves the version. Turning the switch on
/// attaches the built-in work type with every global value (TIME-017). Turning the switch on, or
/// choosing another spent field, queues `time.setup`: the values the field holds become the
/// opening balance, then every sum is recomputed from the entries (TIME-011).
pub async fn set(
    pool: &PgPool,
    actor: &Access,
    id: ProjectId,
    change: Change,
    version: i64,
) -> Result<View> {
    let mut tx = pool.begin().await?;
    let project = lock_visible(&mut tx, actor, id).await?;
    require(actor, Permission::ProjectUpdate, id)?;
    require_active(&project)?;
    if project.version != version {
        return Err(Error::Conflict("the project was changed by someone else"));
    }
    let before = store::tracking(&mut *tx, id).await?;
    let mut after = before;
    if let Some(enabled) = change.enabled {
        after.enabled = enabled;
    }
    if let Some(field) = change.estimation_field_id {
        after.estimation_field_id = field;
    }
    if let Some(field) = change.spent_field_id {
        after.spent_field_id = field;
    }
    if after == before {
        drop(tx);
        return get(pool, actor, id).await;
    }
    // Both fields are duration fields of the project (TIME-012), and never the same one.
    for (path, field) in [
        ("estimation_field_id", after.estimation_field_id),
        ("spent_field_id", after.spent_field_id),
    ] {
        if let Some(field) = field
            && !is_duration_of(&mut tx, id, field).await?
        {
            return Err(Error::field(
                path,
                Problem::Invalid,
                "not a duration field of the project",
            ));
        }
    }
    if after.estimation_field_id.is_some() && after.estimation_field_id == after.spent_field_id {
        return Err(Error::field(
            "estimation_field_id",
            Problem::Invalid,
            "the estimation field is also the spent field",
        ));
    }
    // Logging needs a spent field; only the estimation is optional.
    if after.enabled && after.spent_field_id.is_none() {
        return Err(Error::field(
            "spent_field_id",
            Problem::Required,
            "choose the spent-time field first",
        ));
    }
    let switched_on = after.enabled && !before.enabled;
    let convert = after.enabled && (switched_on || after.spent_field_id != before.spent_field_id);
    let balance = match (convert, after.spent_field_id) {
        // Tracking on always has a spent field: checked above.
        (true, Some(field)) => store::spent_balance(&mut *tx, id, field).await?.issues > 0,
        _ => false,
    };
    if switched_on && let Some(work) = store::by_builtin(&mut *tx, WORK_TYPE).await? {
        store::attach(&mut tx, work.id, &[id]).await?;
        store::touch(&mut tx, &[work.id]).await?;
    }
    if convert {
        // A job that is still queued or running for the project stays the one that converts it.
        after.setup_job_id = Some(
            work::enqueue_setup(
                &mut tx,
                actor,
                Setup {
                    project: id,
                    balance,
                    initiator: actor.user(),
                },
            )
            .await?
            .id,
        );
    }
    store::save_tracking(&mut tx, id, &after).await?;
    projects::touch(&mut tx, &[id]).await?;
    audit::record(
        &mut tx,
        Actor::User(actor.user()),
        "project.time_tracking_changed",
        &target(id),
        json!({
            "enabled": after.enabled,
            "estimation_field": after.estimation_field_id,
            "spent_field": after.spent_field_id,
            "balance": balance,
            "job": after.setup_job_id,
        }),
    )
    .await?;
    tx.commit().await?;
    get(pool, actor, id).await
}

/// What a spent field holds in the project before it becomes computed (TIME-011): the issues
/// with a value, and their minutes together. Anyone who sees the project reads.
pub async fn impact(
    pool: &PgPool,
    viewer: &Access,
    id: ProjectId,
    spent_field: FieldId,
) -> Result<Balance> {
    let mut conn = pool.acquire().await?;
    visible(&mut conn, viewer, id).await?;
    if !is_duration_of(&mut conn, id, spent_field).await? {
        return Err(Error::field(
            "spent_field",
            Problem::Invalid,
            "not a duration field of the project",
        ));
    }
    Ok(store::spent_balance(&mut *conn, id, spent_field).await?)
}

/// Whether a hand may not write the field on an issue of the project (plan §7.1, "Computed means
/// not editable by hand"): the built-in spent time by its own rule, which stays, and the spent
/// field of a project with the switch on. One read by primary key.
pub async fn is_computed(
    conn: &mut PgConnection,
    project: ProjectId,
    field: FieldId,
    builtin: Option<&str>,
) -> Result<bool> {
    if !rules::editable(builtin) {
        return Ok(true);
    }
    Ok(store::is_spent(&mut *conn, project, field).await?)
}

/// The spent fields of these projects that no hand writes, whatever their built-in key: one
/// read for a page of issues.
pub async fn computed_of(
    conn: &mut PgConnection,
    projects: &[ProjectId],
) -> Result<Vec<SpentField>> {
    Ok(store::spent_fields(&mut *conn, projects).await?)
}

/// A field left these projects: a slot that named it is emptied — tracking goes on without a
/// ring, or logging pauses until another field is chosen (plan §7.1). The entries never depend
/// on the field. The callers touch the projects.
pub async fn field_gone(
    conn: &mut PgConnection,
    actor: &Access,
    projects: &[ProjectId],
    field: FieldId,
) -> Result<()> {
    for project in store::field_gone(conn, projects, field).await? {
        audit::record(
            conn,
            Actor::User(actor.user()),
            "project.time_tracking_field_gone",
            &target(project),
            json!({ "field": field }),
        )
        .await?;
    }
    Ok(())
}

/// The lists the project offers with the live values a new entry may carry: two reads.
async fn lists(conn: &mut PgConnection, project: ProjectId) -> Result<Vec<List>> {
    let ids = store::attributes_of(&mut *conn, project).await?;
    let attributes = store::get_many(&mut *conn, &ids).await?;
    let values = store::offered_values(&mut *conn, project).await?;
    let mut out = Vec::new();
    // An archived list is offered nowhere; the entries keep its values.
    for id in ids {
        let Some(attribute) = attributes
            .iter()
            .find(|attribute| attribute.id == id && !attribute.is_archived())
        else {
            continue;
        };
        let from = values.partition_point(|value| value.attribute_id < id);
        let to = values.partition_point(|value| value.attribute_id <= id);
        out.push(List {
            attribute: attribute.clone(),
            values: values[from..to].to_vec(),
        });
    }
    Ok(out)
}

/// Whether the field is a duration field of the project (TIME-012).
async fn is_duration_of(
    conn: &mut PgConnection,
    project: ProjectId,
    field: FieldId,
) -> Result<bool> {
    let attached = fields::of_project(&mut *conn, project).await?;
    if !attached.iter().any(|a| a.field_id == field) {
        return Ok(false);
    }
    Ok(fields::get(&mut *conn, field)
        .await?
        .is_some_and(|f| f.kind == FieldKind::Duration.key()))
}

fn target(id: ProjectId) -> String {
    format!("project:{id}")
}
