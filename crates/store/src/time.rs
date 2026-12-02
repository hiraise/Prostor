//! Time tracking (step 2.4): the lists a time entry may carry — attributes, their values and the
//! projects that offer them — and what deleting one takes off the entries. The entries themselves
//! arrive with part 2.4a-4.

pub mod entries;

use prostor_domain::{FieldId, ProjectId};
use sqlx::{PgConnection, PgExecutor};
use time::OffsetDateTime;

/// One list an entry may carry (TIME-019).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    pub id: i64,
    pub name: String,
    /// `work_type` for the built-in one.
    pub builtin: Option<String>,
    pub archived_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub version: i32,
}

impl Attribute {
    pub fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }

    /// The built-in work type (TIME-017): never archived or deleted.
    pub fn is_builtin(&self) -> bool {
        self.builtin.is_some()
    }
}

/// A value of an attribute: global, or one project's own (TIME-020).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Value {
    pub id: i64,
    pub attribute_id: i64,
    /// `None` for a global value; the project for one of its own.
    pub project_id: Option<ProjectId>,
    pub name: String,
    /// A color of the value palette of FLD-044.
    pub color: i16,
    /// The manual order among the global values of the attribute.
    pub rank: String,
    pub archived_at: Option<OffsetDateTime>,
}

impl Value {
    pub fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }
}

/// Unique indexes; a violation names one of these.
pub const ATTRIBUTE_NAME_KEY: &str = "time_attributes_name_key";
pub const VALUE_NAME_KEY: &str = "time_attribute_values_name_key";

/// Rows one transaction of the purge handles.
pub const PURGE_BATCH: i64 = 500;

/// Attributes by name, a page after `(lower(name), id)`.
pub async fn list(
    db: impl PgExecutor<'_>,
    after: Option<(String, i64)>,
    limit: i64,
) -> Result<Vec<Attribute>, sqlx::Error> {
    let (after_name, after_id) = after.unwrap_or_default();
    sqlx::query_as!(
        Attribute,
        "select id, name, builtin, archived_at, created_at, version from time_attributes
         where (lower(name), id) > ($1, $2)
         order by lower(name), id limit $3",
        after_name,
        after_id,
        limit
    )
    .fetch_all(db)
    .await
}

pub async fn get(db: impl PgExecutor<'_>, id: i64) -> Result<Option<Attribute>, sqlx::Error> {
    sqlx::query_as!(
        Attribute,
        "select id, name, builtin, archived_at, created_at, version
         from time_attributes where id = $1",
        id
    )
    .fetch_optional(db)
    .await
}

/// These lists, by id.
pub async fn get_many(db: impl PgExecutor<'_>, ids: &[i64]) -> Result<Vec<Attribute>, sqlx::Error> {
    sqlx::query_as!(
        Attribute,
        "select id, name, builtin, archived_at, created_at, version
         from time_attributes where id = any($1) order by id",
        ids
    )
    .fetch_all(db)
    .await
}

/// The list with a built-in key.
pub async fn by_builtin(
    db: impl PgExecutor<'_>,
    key: &str,
) -> Result<Option<Attribute>, sqlx::Error> {
    sqlx::query_as!(
        Attribute,
        "select id, name, builtin, archived_at, created_at, version
         from time_attributes where builtin = $1",
        key
    )
    .fetch_optional(db)
    .await
}

pub async fn lock(conn: &mut PgConnection, id: i64) -> Result<Option<Attribute>, sqlx::Error> {
    sqlx::query_as!(
        Attribute,
        "select id, name, builtin, archived_at, created_at, version from time_attributes
         where id = $1 for update",
        id
    )
    .fetch_optional(conn)
    .await
}

/// Inserts an attribute; `None` when one with this built-in key exists.
pub async fn insert(
    conn: &mut PgConnection,
    name: &str,
    builtin: Option<&str>,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar!(
        "insert into time_attributes (name, builtin) values ($1, $2)
         on conflict (builtin) do nothing
         returning id",
        name,
        builtin
    )
    .fetch_optional(conn)
    .await
}

pub async fn rename(conn: &mut PgConnection, id: i64, name: &str) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "update time_attributes set name = $2, version = version + 1 where id = $1",
        id,
        name
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Archives an attribute, or takes it out of the archive; its state alone changes the version.
pub async fn archive(conn: &mut PgConnection, id: i64, archived: bool) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "update time_attributes
         set archived_at = case when $2 then now() else null end, version = version + 1
         where id = $1 and (archived_at is null) = $2",
        id,
        archived
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Archives a value, or takes it out of the archive; `true` when its state changed.
pub async fn archive_value(
    conn: &mut PgConnection,
    id: i64,
    archived: bool,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "update time_attribute_values
         set archived_at = case when $2 then now() else null end
         where id = $1 and (archived_at is null) = $2",
        id,
        archived
    )
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Whether an attribute has this name, ignoring case.
pub async fn name_taken(conn: &mut PgConnection, name: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        "select exists(select 1 from time_attributes where lower(name) = lower($1)) as \"taken!\"",
        name
    )
    .fetch_one(conn)
    .await
}

/// A change of an attribute's values counts as a change of the attribute.
pub async fn touch(conn: &mut PgConnection, ids: &[i64]) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "update time_attributes set version = version + 1 where id = any($1)",
        ids
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// How many global values each of these attributes has.
pub async fn value_counts(
    db: impl PgExecutor<'_>,
    ids: &[i64],
) -> Result<Vec<(i64, i64)>, sqlx::Error> {
    sqlx::query!(
        "select attribute_id, count(*) as \"count!\" from time_attribute_values
         where attribute_id = any($1) and project_id is null
         group by attribute_id",
        ids
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| Ok((row.attribute_id, row.count)))
    .collect()
}

/// How many projects offer each of these attributes.
pub async fn project_counts(
    db: impl PgExecutor<'_>,
    ids: &[i64],
) -> Result<Vec<(i64, i64)>, sqlx::Error> {
    sqlx::query!(
        "select attribute_id, count(*) as \"count!\" from project_time_attributes
         where attribute_id = any($1)
         group by attribute_id",
        ids
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| Ok((row.attribute_id, row.count)))
    .collect()
}

/// The global values of an attribute, in their order.
pub async fn values_of(db: impl PgExecutor<'_>, attribute: i64) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_as!(
        Value,
        "select id, attribute_id, project_id, name, color, rank, archived_at
         from time_attribute_values
         where attribute_id = $1 and project_id is null
         order by rank",
        attribute
    )
    .fetch_all(db)
    .await
}

/// The values among `ids` — live or archived, global or a project's own: what an entry still
/// carries after its value was switched off or archived.
pub async fn values_by_ids(
    db: impl PgExecutor<'_>,
    ids: &[i64],
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_as::<_, Value>(
        "select id, attribute_id, project_id, name, color, rank, archived_at
         from time_attribute_values where id = any($1)",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

pub async fn get_value(db: impl PgExecutor<'_>, id: i64) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_as!(
        Value,
        "select id, attribute_id, project_id, name, color, rank, archived_at
         from time_attribute_values where id = $1",
        id
    )
    .fetch_optional(db)
    .await
}

pub async fn lock_value(conn: &mut PgConnection, id: i64) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_as!(
        Value,
        "select id, attribute_id, project_id, name, color, rank, archived_at
         from time_attribute_values where id = $1 for update",
        id
    )
    .fetch_optional(conn)
    .await
}

/// A value to add.
#[derive(Debug, Clone, Copy)]
pub struct NewValue<'a> {
    pub attribute: i64,
    /// `None` for a global value.
    pub project: Option<ProjectId>,
    pub name: &'a str,
    pub color: i16,
    /// The manual order among the global values of the attribute.
    pub rank: &'a str,
}

/// Inserts a value; a taken name violates [`VALUE_NAME_KEY`].
pub async fn insert_value(
    conn: &mut PgConnection,
    value: &NewValue<'_>,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        "insert into time_attribute_values (attribute_id, project_id, name, color, rank)
         values ($1, $2, $3, $4, $5) returning id",
        value.attribute,
        value.project,
        value.name,
        value.color,
        value.rank
    )
    .fetch_one(conn)
    .await
}

/// Changes of a value; `None` stays.
#[derive(Debug, Clone, Copy, Default)]
pub struct ValueChange<'a> {
    pub name: Option<&'a str>,
    pub color: Option<i16>,
    pub rank: Option<&'a str>,
    pub archived: Option<bool>,
}

pub async fn update_value(
    conn: &mut PgConnection,
    id: i64,
    change: &ValueChange<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "update time_attribute_values
         set name = coalesce($2, name),
             color = coalesce($3, color),
             rank = coalesce($4, rank),
             archived_at = case when $5::boolean is null then archived_at
                                when $5 then now() else null end
         where id = $1",
        id,
        change.name,
        change.color,
        change.rank,
        change.archived,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// The first and the last rank among the global values of an attribute; `None` when empty.
pub async fn rank_bounds(
    db: impl PgExecutor<'_>,
    attribute: i64,
) -> Result<(Option<String>, Option<String>), sqlx::Error> {
    sqlx::query!(
        "select min(rank) as \"first\", max(rank) as \"last\" from time_attribute_values
         where attribute_id = $1 and project_id is null",
        attribute
    )
    .fetch_one(db)
    .await
    .map(|row| (row.first, row.last))
}

/// The rank of the global value that follows `rank` in its attribute; `None` when it is the last.
pub async fn rank_after(
    db: impl PgExecutor<'_>,
    attribute: i64,
    rank: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar!(
        "select rank from time_attribute_values
         where attribute_id = $1 and project_id is null and rank > $2
         order by rank limit 1",
        attribute,
        rank
    )
    .fetch_optional(db)
    .await
}

/// The projects that offer an attribute.
pub async fn projects_of(
    db: impl PgExecutor<'_>,
    attribute: i64,
) -> Result<Vec<ProjectId>, sqlx::Error> {
    sqlx::query_scalar!(
        "select project_id from project_time_attributes where attribute_id = $1 order by project_id",
        attribute
    )
    .fetch_all(db)
    .await
}

/// Offers an attribute to projects, each with every global value it has, in one statement.
pub async fn attach(
    conn: &mut PgConnection,
    attribute: i64,
    projects: &[ProjectId],
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "insert into project_time_attributes (project_id, attribute_id, rank)
         select project, $1, '' from unnest($2::bigint[]) as project
         on conflict do nothing",
        attribute,
        projects
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "insert into project_time_values (project_id, value_id)
         select project, v.id from unnest($2::bigint[]) as project
         cross join time_attribute_values v
         where v.attribute_id = $1 and v.project_id is null
         on conflict do nothing",
        attribute,
        projects
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Stops offering an attribute to projects; the values stay on the entries (TIME-024).
pub async fn detach(
    conn: &mut PgConnection,
    attribute: i64,
    projects: &[ProjectId],
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "delete from project_time_values
         where project_id = any($2)
           and value_id in (select id from time_attribute_values where attribute_id = $1)",
        attribute,
        projects
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "delete from project_time_attributes where attribute_id = $1 and project_id = any($2)",
        attribute,
        projects
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Stops offering an attribute to every project.
pub async fn detach_everywhere(conn: &mut PgConnection, attribute: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "delete from project_time_values
         where value_id in (select id from time_attribute_values where attribute_id = $1)",
        attribute
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "delete from project_time_attributes where attribute_id = $1",
        attribute
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Offers a new global value to every project that has its attribute (TIME-020).
pub async fn offer(conn: &mut PgConnection, attribute: i64, value: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "insert into project_time_values (project_id, value_id)
         select project_id, $2 from project_time_attributes where attribute_id = $1
         on conflict do nothing",
        attribute,
        value
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// The projects of a project list whose tracking is switched on.
pub async fn tracking_on(
    db: impl PgExecutor<'_>,
    projects: &[ProjectId],
) -> Result<Vec<ProjectId>, sqlx::Error> {
    sqlx::query_scalar!(
        "select project_id from project_time_tracking
         where project_id = any($1) and enabled
         order by project_id",
        projects
    )
    .fetch_all(db)
    .await
}

/// What deleting an attribute or one of its values takes off the entries (TIME-021, TIME-025).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// Entries that lose a value, or their type.
    pub entries: i64,
    /// The projects these entries are in.
    pub projects: i64,
}

/// Entries that lose a value of the attribute, and the projects they are in.
pub async fn attribute_usage(
    db: impl PgExecutor<'_>,
    attribute: i64,
) -> Result<Usage, sqlx::Error> {
    let row = sqlx::query!(
        "select count(*) as \"entries!\", count(distinct e.project_id) as \"projects!\"
         from time_entries e
         where e.id in (select entry_id from time_entry_values where attribute_id = $1)",
        attribute
    )
    .fetch_one(db)
    .await?;
    Ok(Usage {
        entries: row.entries,
        projects: row.projects,
    })
}

/// Entries that lose the value or are typed with it, and the projects they are in.
pub async fn value_usage(db: impl PgExecutor<'_>, value: i64) -> Result<Usage, sqlx::Error> {
    let row = sqlx::query!(
        "select count(*) as \"entries!\", count(distinct e.project_id) as \"projects!\"
         from time_entries e
         where e.id in (select entry_id from time_entry_values where value_id = $1)
            or e.type_id = $1",
        value
    )
    .fetch_one(db)
    .await?;
    Ok(Usage {
        entries: row.entries,
        projects: row.projects,
    })
}

/// How many values of the attribute the purge still has to take off entries.
pub async fn attribute_remaining(
    db: impl PgExecutor<'_>,
    attribute: i64,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        "select count(*) as \"remaining!\" from time_entry_values where attribute_id = $1",
        attribute
    )
    .fetch_one(db)
    .await
}

/// How many rows the purge of a value still has to touch: the values on entries and the entries
/// typed with it.
pub async fn value_remaining(db: impl PgExecutor<'_>, value: i64) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        "select (select count(*) from time_entry_values where value_id = $1)
             + (select count(*) from time_entries where type_id = $1) as \"remaining!\"",
        value
    )
    .fetch_one(db)
    .await
}

/// Takes the values of an attribute off a batch of entries; repeat until it answers 0.
pub async fn purge_attribute_rows(
    conn: &mut PgConnection,
    attribute: i64,
    batch: i64,
) -> Result<u64, sqlx::Error> {
    let done = sqlx::query!(
        "delete from time_entry_values where (entry_id, attribute_id) in (
           select entry_id, attribute_id from time_entry_values
           where attribute_id = $1 limit $2)",
        attribute,
        batch
    )
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected())
}

/// Takes a value off a batch of entries; repeat until it answers 0.
pub async fn purge_value_rows(
    conn: &mut PgConnection,
    value: i64,
    batch: i64,
) -> Result<u64, sqlx::Error> {
    let done = sqlx::query!(
        "delete from time_entry_values where (entry_id, attribute_id) in (
           select entry_id, attribute_id from time_entry_values
           where value_id = $1 limit $2)",
        value,
        batch
    )
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected())
}

/// Takes the type off a batch of entries typed with the value; repeat until it answers 0.
pub async fn untype(conn: &mut PgConnection, value: i64, batch: i64) -> Result<u64, sqlx::Error> {
    let done = sqlx::query!(
        "update time_entries set type_id = null, version = version + 1
         where id in (select id from time_entries where type_id = $1 limit $2)",
        value,
        batch
    )
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected())
}

/// Removes a value; the rows that still point to it go by cascade.
pub async fn delete_value(conn: &mut PgConnection, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query!("delete from time_attribute_values where id = $1", id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Removes an attribute with its project rows and its values.
pub async fn delete_attribute(conn: &mut PgConnection, id: i64) -> Result<(), sqlx::Error> {
    detach_everywhere(conn, id).await?;
    sqlx::query!("delete from time_attributes where id = $1", id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The attributes a project offers, in their order.
pub async fn attributes_of(
    db: impl PgExecutor<'_>,
    project: ProjectId,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar!(
        "select attribute_id from project_time_attributes where project_id = $1
         order by rank, attribute_id",
        project
    )
    .fetch_all(db)
    .await
}

/// The global values of an attribute a project offers; its own values need no row (TIME-018).
pub async fn offered(
    db: impl PgExecutor<'_>,
    project: ProjectId,
    attribute: i64,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar!(
        "select value_id from project_time_values
         where project_id = $1
           and value_id in (select id from time_attribute_values where attribute_id = $2)
         order by value_id",
        project,
        attribute
    )
    .fetch_all(db)
    .await
}

/// The live values a new entry of the project may carry, over every list it offers: the global
/// values it did not switch off, then the project's own, each list in its order.
pub async fn offered_values(
    db: impl PgExecutor<'_>,
    project: ProjectId,
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_as!(
        Value,
        "select v.id, v.attribute_id, v.project_id, v.name, v.color, v.rank, v.archived_at
         from time_attribute_values v
         where v.archived_at is null and (
               v.project_id = $1
               or (v.project_id is null and exists (
                   select 1 from project_time_values p
                   where p.project_id = $1 and p.value_id = v.id)))
         order by v.attribute_id, (v.project_id is not null), v.rank, v.id",
        project
    )
    .fetch_all(db)
    .await
}

/// A project's own values of an attribute, in the order they were added.
pub async fn own_values(
    db: impl PgExecutor<'_>,
    project: ProjectId,
    attribute: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_as!(
        Value,
        "select id, attribute_id, project_id, name, color, rank, archived_at
         from time_attribute_values
         where attribute_id = $1 and project_id = $2
         order by id",
        attribute,
        project
    )
    .fetch_all(db)
    .await
}

/// Switches global values of an attribute on and off for a project. Values that are not global
/// values of the attribute, or that the project does not offer, change nothing.
pub async fn offer_values(
    conn: &mut PgConnection,
    project: ProjectId,
    attribute: i64,
    on: &[i64],
    off: &[i64],
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "delete from project_time_values where project_id = $1 and value_id = any($2)",
        project,
        off
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "insert into project_time_values (project_id, value_id)
         select $1, v.id from unnest($3::bigint[]) as v(id)
         join time_attribute_values a on a.id = v.id
         where a.attribute_id = $2 and a.project_id is null
         on conflict do nothing",
        project,
        attribute,
        on
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// The tracking settings of a project (TIME-009…TIME-013). A project without a row never
/// configured tracking: the switch is off and both slots are empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tracking {
    pub enabled: bool,
    pub estimation_field_id: Option<FieldId>,
    pub spent_field_id: Option<FieldId>,
    /// The `time.setup` that converts or recomputes the project, if any.
    pub setup_job_id: Option<i64>,
}

impl Tracking {
    /// What a project that never configured tracking has.
    pub const OFF: Tracking = Tracking {
        enabled: false,
        estimation_field_id: None,
        spent_field_id: None,
        setup_job_id: None,
    };
}

pub async fn tracking(
    db: impl PgExecutor<'_>,
    project: ProjectId,
) -> Result<Tracking, sqlx::Error> {
    sqlx::query_as!(
        Tracking,
        "select enabled, estimation_field_id, spent_field_id, setup_job_id
         from project_time_tracking where project_id = $1",
        project
    )
    .fetch_optional(db)
    .await
    .map(|row| row.unwrap_or(Tracking::OFF))
}

/// Writes the settings; a project without a row gets one.
pub async fn save_tracking(
    conn: &mut PgConnection,
    project: ProjectId,
    tracking: &Tracking,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "insert into project_time_tracking
             (project_id, enabled, estimation_field_id, spent_field_id, setup_job_id)
         values ($1, $2, $3, $4, $5)
         on conflict (project_id) do update set
             enabled = excluded.enabled,
             estimation_field_id = excluded.estimation_field_id,
             spent_field_id = excluded.spent_field_id,
             setup_job_id = excluded.setup_job_id",
        project,
        tracking.enabled,
        tracking.estimation_field_id,
        tracking.spent_field_id,
        tracking.setup_job_id,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Notes which job converts the project, or that none does.
pub async fn set_setup_job(
    conn: &mut PgConnection,
    project: ProjectId,
    job: Option<i64>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "update project_time_tracking set setup_job_id = $2 where project_id = $1",
        project,
        job
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Clears the slots of these projects that name a field that left them: the entries never
/// depend on the field. Answers the projects whose slot did name it.
pub async fn field_gone(
    conn: &mut PgConnection,
    projects: &[ProjectId],
    field: FieldId,
) -> Result<Vec<ProjectId>, sqlx::Error> {
    sqlx::query_scalar!(
        "update project_time_tracking
         set estimation_field_id = case when estimation_field_id = $2 then null
                                        else estimation_field_id end,
             spent_field_id = case when spent_field_id = $2 then null
                                  else spent_field_id end
         where project_id = any($1) and $2 in (estimation_field_id, spent_field_id)
         returning project_id",
        projects,
        field
    )
    .fetch_all(&mut *conn)
    .await
}

/// Whether the field is the spent field of a project with the switch on: computed from the
/// entries, so no hand writes it.
pub async fn is_spent(
    db: impl PgExecutor<'_>,
    project: ProjectId,
    field: FieldId,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        "select exists(select 1 from project_time_tracking
                       where project_id = $1 and enabled and spent_field_id = $2) as \"spent!\"",
        project,
        field
    )
    .fetch_one(db)
    .await
}

/// A spent field of a project with the switch on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpentField {
    pub project: ProjectId,
    pub field: FieldId,
}

/// The spent fields of these projects with the switch on: one read for a page of issues.
pub async fn spent_fields(
    db: impl PgExecutor<'_>,
    projects: &[ProjectId],
) -> Result<Vec<SpentField>, sqlx::Error> {
    sqlx::query_as!(
        SpentField,
        "select project_id as \"project\", spent_field_id as \"field!\"
         from project_time_tracking
         where project_id = any($1) and enabled and spent_field_id is not null",
        projects
    )
    .fetch_all(db)
    .await
}

/// What a spent field holds in a project before it becomes computed (TIME-011).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Balance {
    /// Issues that hold a value.
    pub issues: i64,
    /// Their minutes together.
    pub minutes: i64,
}

/// The issues of a project that hold a value in the field, and their minutes together.
pub async fn spent_balance(
    db: impl PgExecutor<'_>,
    project: ProjectId,
    field: FieldId,
) -> Result<Balance, sqlx::Error> {
    sqlx::query_as!(
        Balance,
        "select count(*) as \"issues!\", coalesce(sum(v.value), 0)::bigint as \"minutes!\"
         from issue_int_values v
         join issues i on i.id = v.issue_id
         where v.field_id = $2 and i.project_id = $1",
        project,
        field
    )
    .fetch_one(db)
    .await
}
