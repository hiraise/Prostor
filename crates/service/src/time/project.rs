//! The lists a project offers (TIME-018, TIME-022…TIME-024; plan §7.3): attach and remove a
//! list, switch its global values on and off, add and change the project's own values, delete
//! one of them, and create a list from the project. Anyone who sees the project reads;
//! `project.update` changes (TIME-045).

use prostor_domain::Actor;
use prostor_domain::ProjectId;
use prostor_domain::access::Access;
use prostor_domain::access::permission::Permission;
use prostor_domain::fields;
use prostor_domain::time::attributes::{self as rules, WORK_TYPE};
use prostor_domain::validation::Problems;
use prostor_store::time::{self as store, Attribute, NewValue, Value, ValueChange};
use prostor_store::{PgConnection, PgPool, audit, jobs::Enqueued};
use serde_json::json;

use super::attributes::{self, ValueInput, ValuePatch};
use super::jobs::{self, Purge};
use super::tracking::{self, View};
use crate::projects::{lock_visible, require, require_active, visible};
use crate::{Error, Result};

/// Locks the project for a change of its lists: visible, `project.update`, active.
async fn lock_project(conn: &mut PgConnection, actor: &Access, id: ProjectId) -> Result<()> {
    let project = lock_visible(conn, actor, id).await?;
    require(actor, Permission::ProjectUpdate, id)?;
    require_active(&project)?;
    Ok(())
}

/// A list the project offers, locked.
async fn lock_offered(
    conn: &mut PgConnection,
    project: ProjectId,
    attribute: i64,
) -> Result<Attribute> {
    if !store::attributes_of(&mut *conn, project)
        .await?
        .contains(&attribute)
    {
        return Err(Error::NotFound("the project does not offer this list"));
    }
    store::lock(conn, attribute)
        .await?
        .ok_or(Error::NotFound("no such attribute"))
}

/// A global value of a list.
async fn global_value(conn: &mut PgConnection, attribute: i64, id: i64) -> Result<Value> {
    store::get_value(&mut *conn, id)
        .await?
        .filter(|value| value.attribute_id == attribute && value.project_id.is_none())
        .ok_or(Error::NotFound("no such value"))
}

/// Offers lists to the project and stops offering others (TIME-023, TIME-024). A list that
/// comes is offered with every global value; one that goes takes its values off no entry, and
/// it comes back with everything. The built-in work type stays while tracking is on (TIME-017).
/// Needs `project.update`.
pub async fn set_attributes(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    add: Vec<i64>,
    remove: Vec<i64>,
) -> Result<View> {
    let (mut add, mut remove) = (add, remove);
    for ids in [&mut add, &mut remove] {
        ids.sort_unstable();
        ids.dedup();
    }
    let mut tx = pool.begin().await?;
    lock_project(&mut tx, actor, project).await?;
    let current = store::attributes_of(&mut *tx, project).await?;
    let added: Vec<i64> = add
        .iter()
        .copied()
        .filter(|id| !current.contains(id))
        .collect();
    let removed: Vec<i64> = remove
        .iter()
        .copied()
        .filter(|id| current.contains(id))
        .collect();
    for id in &added {
        // An archived list is offered nowhere.
        let attribute = store::lock(&mut tx, *id)
            .await?
            .ok_or(Error::NotFound("no such attribute"))?;
        if attribute.is_archived() {
            return Err(Error::Conflict("an archived list is offered to no project"));
        }
    }
    if store::tracking(&mut *tx, project).await?.enabled
        && let Some(work) = store::by_builtin(&mut *tx, WORK_TYPE).await?
        && removed.contains(&work.id)
    {
        return Err(Error::Conflict(
            "the built-in work type cannot be removed from a project with tracking on",
        ));
    }
    for id in &added {
        store::attach(&mut tx, *id, &[project]).await?;
    }
    for id in &removed {
        store::detach(&mut tx, *id, &[project]).await?;
    }
    let mut touched = added.clone();
    touched.extend(removed.iter().copied());
    if !touched.is_empty() {
        store::touch(&mut tx, &touched).await?;
    }
    audit::record(
        &mut tx,
        Actor::User(actor.user()),
        "project.time_attributes_changed",
        &target(project),
        json!({ "added": added, "removed": removed }),
    )
    .await?;
    tx.commit().await?;
    tracking::get(pool, actor, project).await
}

/// Switches global values of a list the project offers on and off (TIME-018): a value that is
/// off leaves the pickers and stays on the entries. The project's own values are always offered.
/// Needs `project.update`.
pub async fn set_values(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    attribute: i64,
    on: Vec<i64>,
    off: Vec<i64>,
) -> Result<View> {
    let mut tx = pool.begin().await?;
    lock_project(&mut tx, actor, project).await?;
    lock_offered(&mut tx, project, attribute).await?;
    for value in on.iter().chain(&off) {
        global_value(&mut tx, attribute, *value).await?;
    }
    store::offer_values(&mut tx, project, attribute, &on, &off).await?;
    store::touch(&mut tx, &[attribute]).await?;
    audit::record(
        &mut tx,
        Actor::User(actor.user()),
        "project.time_values_changed",
        &target(project),
        json!({ "attribute": attribute, "on": on, "off": off }),
    )
    .await?;
    tx.commit().await?;
    tracking::get(pool, actor, project).await
}

/// Adds a value of the project's own to a list it offers (TIME-018). Its name is unique among
/// the project's own values of the list. Needs `project.update`.
pub async fn add_value(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    attribute: i64,
    value: ValueInput,
) -> Result<View> {
    let value = checked(value)?;
    let mut tx = pool.begin().await?;
    lock_project(&mut tx, actor, project).await?;
    lock_offered(&mut tx, project, attribute).await?;
    store::insert_value(
        &mut tx,
        &NewValue {
            attribute,
            project: Some(project),
            name: &value.name,
            color: value.color,
            rank: "",
        },
    )
    .await
    .map_err(attributes::value_name_taken)?;
    store::touch(&mut tx, &[attribute]).await?;
    audit::record(
        &mut tx,
        Actor::User(actor.user()),
        "project.time_value_added",
        &target(project),
        json!({ "attribute": attribute, "name": value.name, "color": value.color }),
    )
    .await?;
    tx.commit().await?;
    tracking::get(pool, actor, project).await
}

/// A value of the project's own, by its id; its list follows from it.
async fn own_value(conn: &mut PgConnection, project: ProjectId, id: i64) -> Result<Value> {
    store::get_value(&mut *conn, id)
        .await?
        .filter(|value| value.project_id == Some(project))
        .ok_or(Error::NotFound("no such value"))
}

/// The same, locked for a change.
async fn lock_own_value(conn: &mut PgConnection, project: ProjectId, id: i64) -> Result<Value> {
    store::lock_value(conn, id)
        .await?
        .filter(|value| value.project_id == Some(project))
        .ok_or(Error::NotFound("no such value"))
}

/// Changes a value of the project's own — its name or its color. The names and the colors of
/// global values stay global (TIME-020). Needs `project.update`.
pub async fn update_value(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    value_id: i64,
    patch: ValuePatch,
) -> Result<View> {
    let mut problems = Problems::new();
    let name = patch
        .name
        .as_deref()
        .and_then(|raw| problems.check("name", fields::value_name(raw)));
    let color = patch
        .color
        .and_then(|color| problems.check("color", fields::value_color(Some(color))));
    problems.finish().map_err(Error::Invalid)?;
    let mut tx = pool.begin().await?;
    lock_project(&mut tx, actor, project).await?;
    let value = lock_own_value(&mut tx, project, value_id).await?;
    store::update_value(
        &mut tx,
        value_id,
        &ValueChange {
            name: name.as_deref(),
            color: color.flatten(),
            rank: None,
            archived: None,
        },
    )
    .await
    .map_err(attributes::value_name_taken)?;
    store::touch(&mut tx, &[value.attribute_id]).await?;
    audit::record(
        &mut tx,
        Actor::User(actor.user()),
        "project.time_value_changed",
        &target(project),
        json!({
            "attribute": value.attribute_id,
            "value": value_id,
            "name": name.as_ref().map(|new| json!({ "old": value.name, "new": new })),
            "color": color.flatten(),
        }),
    )
    .await?;
    tx.commit().await?;
    tracking::get(pool, actor, project).await
}

/// What deleting a value of the project's own takes off the entries (TIME-025). Anyone who
/// sees the project reads.
pub async fn value_impact(
    pool: &PgPool,
    viewer: &Access,
    project: ProjectId,
    value_id: i64,
) -> Result<store::Usage> {
    let mut conn = pool.acquire().await?;
    visible(&mut conn, viewer, project).await?;
    own_value(&mut conn, project, value_id).await?;
    Ok(store::value_usage(&mut *conn, value_id).await?)
}

/// Deletes a value of the project's own (TIME-025): the job `time.purge` takes it off the
/// entries in batches and then removes it. Needs `project.update`.
pub async fn delete_value(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    value_id: i64,
) -> Result<Enqueued, Error> {
    let mut tx = pool.begin().await?;
    lock_project(&mut tx, actor, project).await?;
    let value = lock_own_value(&mut tx, project, value_id).await?;
    let usage = store::value_usage(&mut *tx, value_id).await?;
    let job = jobs::enqueue_purge(
        &mut tx,
        actor,
        Purge {
            attribute: value.attribute_id,
            value: Some(value_id),
        },
    )
    .await?;
    audit::record(
        &mut tx,
        Actor::User(actor.user()),
        "project.time_value_deleted",
        &target(project),
        json!({ "attribute": value.attribute_id, "value": value_id, "name": value.name, "entries": usage.entries, "job": job.id }),
    )
    .await?;
    tx.commit().await?;
    Ok(job)
}

/// Creates a list from the project (TIME-022): it is global from birth, under a name unique in
/// the instance, and the project offers it at once. A project administrator does this with
/// `project.update` alone.
pub async fn create(
    pool: &PgPool,
    actor: &Access,
    project: ProjectId,
    name: &str,
    values: Vec<ValueInput>,
) -> Result<View> {
    let name =
        rules::attribute_name(name).map_err(|rejection| Error::rejected("name", rejection))?;
    let values = attributes::check_values(values)?;
    let mut tx = pool.begin().await?;
    lock_project(&mut tx, actor, project).await?;
    let id = attributes::insert_new(&mut tx, &name, &values).await?;
    store::attach(&mut tx, id, &[project]).await?;
    audit::record(
        &mut tx,
        Actor::User(actor.user()),
        "time_attribute.created",
        &format!("time_attribute:{id}"),
        json!({
            "name": name,
            "values": values.iter().map(|value| value.name.as_str()).collect::<Vec<_>>(),
            "project": project,
        }),
    )
    .await?;
    tx.commit().await?;
    tracking::get(pool, actor, project).await
}

/// Checks one value: its name and its color.
fn checked(value: ValueInput) -> Result<ValueInput> {
    let mut problems = Problems::new();
    let checked = attributes::check_value(&mut problems, "name", "color", value);
    problems.finish().map_err(Error::Invalid)?;
    Ok(checked)
}

fn target(id: ProjectId) -> String {
    format!("project:{id}")
}
