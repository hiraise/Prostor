//! The global catalog of attributes (TIME-017…TIME-021, TIME-025): create, rename, values with
//! their order, archive, the projects that offer an attribute, and deletion by the job
//! `time.purge`. The global attributes need `system.read` to view and `system.write` to change
//! (TIME-045).

use prostor_domain::access::Access;
use prostor_domain::access::permission::Permission;
use prostor_domain::fields;
use prostor_domain::settings::Language;
use prostor_domain::time::attributes::{
    self as rules, WORK_TYPE, WORK_TYPE_NAME, WORK_TYPE_VALUES,
};
use prostor_domain::validation::{Problem, Problems, Rejection};
use prostor_domain::{ProjectId, rank};
use prostor_store::projects::{self, Project};
use prostor_store::time::{self as store, Attribute, NewValue, Value, ValueChange};
use prostor_store::{PgConnection, PgPool, audit, instance, jobs::Enqueued, unique_violation};
use serde_json::json;

use super::jobs::{self, Purge};
use crate::seed::internal;
use crate::{Error, Result};

/// An attribute as the list of all shows it (TIME-019): with how much it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub attribute: Attribute,
    /// Global values, archived ones included.
    pub values: i64,
    /// Projects that offer it.
    pub projects: i64,
}

/// An attribute with its global values and the projects that offer it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub attribute: Attribute,
    pub values: Vec<Value>,
    pub projects: Vec<Project>,
}

/// A value to add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueInput {
    pub name: String,
    pub color: i16,
}

/// Changes of a value; absent fields stay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ValuePatch {
    pub name: Option<String>,
    pub color: Option<i16>,
}

/// Creates the built-in work type once, in the instance language (TIME-017), when the setup is
/// complete and it does not exist yet; `true` when it was created now. Every node calls this at
/// startup; the setup wizard creates it in its own transaction.
pub async fn ensure_system(pool: &PgPool, language: Language) -> Result<bool> {
    if !instance::setup_complete(pool).await? {
        return Ok(false);
    }
    let mut tx = pool.begin().await?;
    let created = system(&mut tx, language).await?;
    tx.commit().await?;
    Ok(created)
}

/// Creates the built-in work type inside the caller's transaction, unless it exists.
pub async fn system(conn: &mut PgConnection, language: Language) -> Result<bool> {
    let mut name = WORK_TYPE_NAME.get(language);
    // An attribute someone made with this name keeps it; ours gets the key's name.
    if store::name_taken(conn, name).await? {
        name = WORK_TYPE;
    }
    let Some(id) = store::insert(conn, name, Some(WORK_TYPE)).await? else {
        return Ok(false);
    };
    let ranks = rank::sequence(WORK_TYPE_VALUES.len());
    for (value, rank) in WORK_TYPE_VALUES.iter().zip(&ranks) {
        store::insert_value(
            conn,
            &NewValue {
                attribute: id,
                project: None,
                name: value.name.get(language),
                color: value.color,
                rank,
            },
        )
        .await?;
    }
    Ok(true)
}

/// Attributes by name, a page after the last one shown. Needs `system.read`.
pub async fn list(
    pool: &PgPool,
    viewer: &Access,
    after: Option<(String, i64)>,
    limit: i64,
) -> Result<Vec<Summary>> {
    viewer.require(Permission::SystemRead)?;
    let mut conn = pool.acquire().await?;
    let found = store::list(&mut *conn, after, limit).await?;
    let ids: Vec<i64> = found.iter().map(|attribute| attribute.id).collect();
    let values = store::value_counts(&mut *conn, &ids).await?;
    let projects = store::project_counts(&mut *conn, &ids).await?;
    let count = |counts: &[(i64, i64)], id: i64| {
        counts
            .iter()
            .find(|(of, _)| *of == id)
            .map_or(0, |(_, count)| *count)
    };
    Ok(found
        .into_iter()
        .map(|attribute| {
            let id = attribute.id;
            Summary {
                values: count(&values, id),
                projects: count(&projects, id),
                attribute,
            }
        })
        .collect())
}

/// One attribute with its values and projects. Needs `system.read`.
pub async fn get(pool: &PgPool, viewer: &Access, id: i64) -> Result<Row> {
    viewer.require(Permission::SystemRead)?;
    let mut conn = pool.acquire().await?;
    let attribute = stored(&mut conn, id).await?;
    row(&mut conn, attribute).await
}

async fn stored(conn: &mut PgConnection, id: i64) -> Result<Attribute> {
    store::get(&mut *conn, id)
        .await?
        .ok_or(Error::NotFound("no such attribute"))
}

async fn row(conn: &mut PgConnection, attribute: Attribute) -> Result<Row> {
    let values = store::values_of(&mut *conn, attribute.id).await?;
    let ids = store::projects_of(&mut *conn, attribute.id).await?;
    let mut projects = projects::get_many(&mut *conn, &ids).await?;
    projects.sort_by_key(|project| project.name.to_lowercase());
    Ok(Row {
        attribute,
        values,
        projects,
    })
}

/// Locks an attribute and checks the actor may change it: `system.write`.
async fn lock(conn: &mut PgConnection, actor: &Access, id: i64) -> Result<Attribute> {
    actor.require(Permission::SystemWrite)?;
    store::lock(conn, id)
        .await?
        .ok_or(Error::NotFound("no such attribute"))
}

/// Locks a global value of the attribute.
async fn lock_value(conn: &mut PgConnection, attribute: i64, id: i64) -> Result<Value> {
    store::lock_value(conn, id)
        .await?
        .filter(|value| value.attribute_id == attribute && value.project_id.is_none())
        .ok_or(Error::NotFound("no such value"))
}

/// A global value of the attribute.
async fn value(conn: &mut PgConnection, attribute: i64, id: i64) -> Result<Value> {
    store::get_value(&mut *conn, id)
        .await?
        .filter(|value| value.attribute_id == attribute && value.project_id.is_none())
        .ok_or(Error::NotFound("no such value"))
}

/// Checks one value: its name and its color.
pub(super) fn check_value(
    problems: &mut Problems,
    name_path: &str,
    color_path: &str,
    input: ValueInput,
) -> ValueInput {
    let name = problems.check(name_path, fields::value_name(&input.name));
    let color = problems.check(color_path, fields::value_color(Some(input.color)));
    ValueInput {
        name: name.unwrap_or_default(),
        color: color.flatten().unwrap_or_default(),
    }
}

/// Checks the values of one request: names, colors, and no two alike (TIME-019).
pub(super) fn check_values(values: Vec<ValueInput>) -> Result<Vec<ValueInput>> {
    let mut problems = Problems::new();
    let checked: Vec<ValueInput> = values
        .into_iter()
        .enumerate()
        .map(|(index, value)| {
            check_value(
                &mut problems,
                &format!("values.{index}.name"),
                &format!("values.{index}.color"),
                value,
            )
        })
        .collect();
    if problems.is_empty() {
        let names: Vec<String> = checked.iter().map(|value| value.name.clone()).collect();
        for index in rules::repeated(&names) {
            problems.add(
                &format!("values.{index}.name"),
                Rejection::new(
                    Problem::Taken,
                    "two values of an attribute have the same name",
                ),
            );
        }
    }
    problems.finish().map_err(Error::Invalid)?;
    Ok(checked)
}

/// Creates an attribute with its first values (TIME-019). Needs `system.write`.
pub async fn create(
    pool: &PgPool,
    actor: &Access,
    name: &str,
    values: Vec<ValueInput>,
) -> Result<Row> {
    actor.require(Permission::SystemWrite)?;
    let name =
        rules::attribute_name(name).map_err(|rejection| Error::rejected("name", rejection))?;
    let values = check_values(values)?;
    let mut tx = pool.begin().await?;
    let id = insert_new(&mut tx, &name, &values).await?;
    audit::record(
        &mut tx,
        actor_of(actor),
        "time_attribute.created",
        &target(id),
        json!({ "name": name, "values": values.iter().map(|value| value.name.as_str()).collect::<Vec<_>>() }),
    )
    .await?;
    tx.commit().await?;
    get(pool, actor, id).await
}

/// Inserts a list with its first values, both checked by the caller, and answers its id. Who
/// may create a list — an administrator, or a project administrator from their project
/// (TIME-022) — is the caller's question as well.
pub(super) async fn insert_new(
    conn: &mut PgConnection,
    name: &str,
    values: &[ValueInput],
) -> Result<i64> {
    let id = store::insert(conn, name, None)
        .await
        .map_err(attribute_name_taken)?
        .ok_or_else(|| internal("the attribute was not inserted"))?;
    let ranks = rank::sequence(values.len());
    for (value, rank) in values.iter().zip(&ranks) {
        store::insert_value(
            conn,
            &NewValue {
                attribute: id,
                project: None,
                name: &value.name,
                color: value.color,
                rank,
            },
        )
        .await
        .map_err(value_name_taken)?;
    }
    Ok(id)
}

/// Renames an attribute; the change was asked for on `version`. Needs `system.write`.
pub async fn rename(
    pool: &PgPool,
    actor: &Access,
    id: i64,
    name: &str,
    version: i64,
) -> Result<Row> {
    let name =
        rules::attribute_name(name).map_err(|rejection| Error::rejected("name", rejection))?;
    let mut tx = pool.begin().await?;
    let attribute = lock(&mut tx, actor, id).await?;
    check_version(&attribute, version)?;
    store::rename(&mut tx, id, &name)
        .await
        .map_err(attribute_name_taken)?;
    audit::record(
        &mut tx,
        actor_of(actor),
        "time_attribute.renamed",
        &target(id),
        json!({ "old": attribute.name, "new": name }),
    )
    .await?;
    tx.commit().await?;
    get(pool, actor, id).await
}

/// Puts an attribute into the archive, or takes it out (TIME-020): an archived one is offered
/// nowhere, and the entries keep their values. The built-in work type is never archived. Needs
/// `system.write`.
pub async fn archive(pool: &PgPool, actor: &Access, id: i64, archived: bool) -> Result<Row> {
    let mut tx = pool.begin().await?;
    let attribute = lock(&mut tx, actor, id).await?;
    if attribute.is_builtin() && archived {
        return Err(Error::Conflict("the built-in work type cannot be archived"));
    }
    store::archive(&mut tx, id, archived).await?;
    audit::record(
        &mut tx,
        actor_of(actor),
        if archived {
            "time_attribute.archived"
        } else {
            "time_attribute.restored"
        },
        &target(id),
        json!({ "name": attribute.name }),
    )
    .await?;
    tx.commit().await?;
    get(pool, actor, id).await
}

/// What deleting the attribute takes off the entries (TIME-021). Needs `system.read`.
pub async fn impact(pool: &PgPool, viewer: &Access, id: i64) -> Result<store::Usage> {
    viewer.require(Permission::SystemRead)?;
    let mut conn = pool.acquire().await?;
    stored(&mut conn, id).await?;
    Ok(store::attribute_usage(&mut *conn, id).await?)
}

/// Deletes an attribute everywhere (TIME-021): the job `time.purge` takes its values off the
/// entries in batches and then removes it. The built-in work type is never deleted. Needs
/// `system.write`.
pub async fn delete(pool: &PgPool, actor: &Access, id: i64) -> Result<Enqueued, Error> {
    actor.require(Permission::SystemWrite)?;
    let mut tx = pool.begin().await?;
    let attribute = lock(&mut tx, actor, id).await?;
    if attribute.is_builtin() {
        return Err(Error::Conflict("the built-in work type cannot be deleted"));
    }
    let usage = store::attribute_usage(&mut *tx, id).await?;
    let job = jobs::enqueue_purge(
        &mut tx,
        actor,
        Purge {
            attribute: id,
            value: None,
        },
    )
    .await?;
    audit::record(
        &mut tx,
        actor_of(actor),
        "time_attribute.deleted",
        &target(id),
        json!({ "name": attribute.name, "entries": usage.entries, "job": job.id }),
    )
    .await?;
    tx.commit().await?;
    Ok(job)
}

/// The rank of a new global value: right after `after`, or at the end.
async fn rank_for(conn: &mut PgConnection, attribute: i64, after: Option<i64>) -> Result<String> {
    match after {
        Some(after) => {
            let previous = value(conn, attribute, after).await?;
            let next = store::rank_after(&mut *conn, attribute, &previous.rank).await?;
            rank::between(Some(&previous.rank), next.as_deref()).map_err(internal)
        }
        None => {
            let (_, last) = store::rank_bounds(&mut *conn, attribute).await?;
            rank::between(last.as_deref(), None).map_err(internal)
        }
    }
}

/// Adds a global value right after another one, or at the end (TIME-020). Every project that
/// has the attribute offers it from now on, in the same transaction. Needs `system.write`.
pub async fn add_value(
    pool: &PgPool,
    actor: &Access,
    id: i64,
    input: ValueInput,
    after: Option<i64>,
) -> Result<Row> {
    let mut problems = Problems::new();
    let input = check_value(&mut problems, "name", "color", input);
    problems.finish().map_err(Error::Invalid)?;
    let mut tx = pool.begin().await?;
    lock(&mut tx, actor, id).await?;
    let rank = rank_for(&mut tx, id, after).await?;
    let value = store::insert_value(
        &mut tx,
        &NewValue {
            attribute: id,
            project: None,
            name: &input.name,
            color: input.color,
            rank: &rank,
        },
    )
    .await
    .map_err(value_name_taken)?;
    store::offer(&mut tx, id, value).await?;
    store::touch(&mut tx, &[id]).await?;
    audit::record(
        &mut tx,
        actor_of(actor),
        "time_attribute.value_added",
        &target(id),
        json!({ "value": value, "name": input.name, "color": input.color }),
    )
    .await?;
    tx.commit().await?;
    get(pool, actor, id).await
}

/// Checks that a change of the attribute's values was asked for on its current `version`.
fn check_version(attribute: &Attribute, version: i64) -> Result<()> {
    if i64::from(attribute.version) == version {
        Ok(())
    } else {
        Err(Error::Conflict("the attribute was changed by someone else"))
    }
}

/// Changes the name or the color of a global value (TIME-020); the change was asked for on the
/// attribute's `version`. Needs `system.write`.
pub async fn update_value(
    pool: &PgPool,
    actor: &Access,
    id: i64,
    value_id: i64,
    patch: ValuePatch,
    version: i64,
) -> Result<Row> {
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
    let attribute = lock(&mut tx, actor, id).await?;
    check_version(&attribute, version)?;
    let value = lock_value(&mut tx, id, value_id).await?;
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
    .map_err(value_name_taken)?;
    store::touch(&mut tx, &[id]).await?;
    audit::record(
        &mut tx,
        actor_of(actor),
        "time_attribute.value_changed",
        &target(id),
        json!({
            "value": value_id,
            "name": name.as_ref().map(|new| json!({ "old": value.name, "new": new })),
            "color": color.flatten(),
        }),
    )
    .await?;
    tx.commit().await?;
    get(pool, actor, id).await
}

/// Moves a global value right after another one, or first (TIME-020). Needs `system.write`.
pub async fn move_value(
    pool: &PgPool,
    actor: &Access,
    id: i64,
    value_id: i64,
    after: Option<i64>,
) -> Result<Row> {
    let mut tx = pool.begin().await?;
    lock(&mut tx, actor, id).await?;
    lock_value(&mut tx, id, value_id).await?;
    if after == Some(value_id) {
        return Err(Error::field(
            "after",
            Problem::Invalid,
            "a value cannot follow itself",
        ));
    }
    let rank = match after {
        Some(_) => rank_for(&mut tx, id, after).await?,
        None => {
            let (first, _) = store::rank_bounds(&mut *tx, id).await?;
            rank::between(None, first.as_deref()).map_err(internal)?
        }
    };
    store::update_value(
        &mut tx,
        value_id,
        &ValueChange {
            rank: Some(&rank),
            ..ValueChange::default()
        },
    )
    .await?;
    store::touch(&mut tx, &[id]).await?;
    audit::record(
        &mut tx,
        actor_of(actor),
        "time_attribute.value_moved",
        &target(id),
        json!({ "value": value_id, "after": after }),
    )
    .await?;
    tx.commit().await?;
    get(pool, actor, id).await
}

/// Puts a global value into the archive, or takes it out (TIME-020): an archived one is offered
/// nowhere, and the entries keep it. Needs `system.write`.
pub async fn archive_value(
    pool: &PgPool,
    actor: &Access,
    id: i64,
    value_id: i64,
    archived: bool,
) -> Result<Row> {
    let mut tx = pool.begin().await?;
    lock(&mut tx, actor, id).await?;
    let value = lock_value(&mut tx, id, value_id).await?;
    if !store::archive_value(&mut tx, value_id, archived).await? {
        // Already there: nothing changed, and the version says so.
        return get(pool, actor, id).await;
    }
    store::touch(&mut tx, &[id]).await?;
    audit::record(
        &mut tx,
        actor_of(actor),
        if archived {
            "time_attribute.value_archived"
        } else {
            "time_attribute.value_restored"
        },
        &target(id),
        json!({ "value": value_id, "name": value.name }),
    )
    .await?;
    tx.commit().await?;
    get(pool, actor, id).await
}

/// What deleting the value takes off the entries (TIME-025). Needs `system.read`.
pub async fn value_impact(
    pool: &PgPool,
    viewer: &Access,
    id: i64,
    value_id: i64,
) -> Result<store::Usage> {
    viewer.require(Permission::SystemRead)?;
    let mut conn = pool.acquire().await?;
    value(&mut conn, id, value_id).await?;
    Ok(store::value_usage(&mut *conn, value_id).await?)
}

/// Deletes a global value everywhere (TIME-025): the job `time.purge` takes it off the entries
/// in batches and then removes it. Needs `system.write`.
pub async fn delete_value(
    pool: &PgPool,
    actor: &Access,
    id: i64,
    value_id: i64,
) -> Result<Enqueued, Error> {
    actor.require(Permission::SystemWrite)?;
    let mut tx = pool.begin().await?;
    lock(&mut tx, actor, id).await?;
    let value = value(&mut tx, id, value_id).await?;
    let usage = store::value_usage(&mut *tx, value_id).await?;
    let job = jobs::enqueue_purge(
        &mut tx,
        actor,
        Purge {
            attribute: id,
            value: Some(value_id),
        },
    )
    .await?;
    audit::record(
        &mut tx,
        actor_of(actor),
        "time_attribute.value_deleted",
        &target(id),
        json!({ "value": value_id, "name": value.name, "entries": usage.entries, "job": job.id }),
    )
    .await?;
    tx.commit().await?;
    Ok(job)
}

/// The projects that offer an attribute. Needs `system.read`.
pub async fn projects(pool: &PgPool, viewer: &Access, id: i64) -> Result<Vec<Project>> {
    viewer.require(Permission::SystemRead)?;
    let mut conn = pool.acquire().await?;
    stored(&mut conn, id).await?;
    let ids = store::projects_of(&mut *conn, id).await?;
    let mut found = projects::get_many(&mut *conn, &ids).await?;
    found.sort_by_key(|project| project.name.to_lowercase());
    Ok(found)
}

/// Offers an attribute to these projects and to no others (TIME-019, TIME-024): a project that
/// gets it is offered every global value; one that loses it keeps the values on its entries. The
/// built-in work type stays in every project with tracking on. Needs `system.write`.
pub async fn set_projects(
    pool: &PgPool,
    actor: &Access,
    id: i64,
    ids: Vec<ProjectId>,
) -> Result<Row> {
    actor.require(Permission::SystemWrite)?;
    let mut ids = ids;
    ids.sort_unstable();
    ids.dedup();
    let mut tx = pool.begin().await?;
    let attribute = lock(&mut tx, actor, id).await?;
    let found = projects::lock_many(&mut tx, &ids).await?;
    if found.len() != ids.len() || found.iter().any(Project::is_deleting) {
        return Err(Error::NotFound("no such project"));
    }
    let current = store::projects_of(&mut *tx, id).await?;
    let added: Vec<ProjectId> = ids
        .iter()
        .copied()
        .filter(|id| !current.contains(id))
        .collect();
    let removed: Vec<ProjectId> = current
        .iter()
        .copied()
        .filter(|id| !ids.contains(id))
        .collect();
    if attribute.is_builtin() && !store::tracking_on(&mut *tx, &removed).await?.is_empty() {
        return Err(Error::Conflict(
            "the built-in work type cannot be removed from a project with tracking on",
        ));
    }
    store::detach(&mut tx, id, &removed).await?;
    store::attach(&mut tx, id, &added).await?;
    store::touch(&mut tx, &[id]).await?;
    audit::record(
        &mut tx,
        actor_of(actor),
        "time_attribute.projects_changed",
        &target(id),
        json!({ "added": added, "removed": removed }),
    )
    .await?;
    tx.commit().await?;
    get(pool, actor, id).await
}

fn attribute_name_taken(error: sqlx::Error) -> Error {
    if unique_violation(&error) == Some(store::ATTRIBUTE_NAME_KEY) {
        Error::field("name", Problem::Taken, "another attribute has this name")
    } else {
        error.into()
    }
}

pub(super) fn value_name_taken(error: sqlx::Error) -> Error {
    if unique_violation(&error) == Some(store::VALUE_NAME_KEY) {
        Error::field(
            "name",
            Problem::Taken,
            "the attribute has a value with this name",
        )
    } else {
        error.into()
    }
}

fn target(id: i64) -> String {
    format!("time_attribute:{id}")
}

fn actor_of(access: &Access) -> prostor_domain::Actor {
    prostor_domain::Actor::User(access.user())
}
