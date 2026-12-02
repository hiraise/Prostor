//! Time entries (TIME-014, TIME-027…TIME-033, TIME-037) and the sums they make (TIME-039). An
//! entry is the truth: the spent field of its issue only mirrors the sum of its live entries,
//! written by [`resync`] and by nothing else. Deleting is soft — a deleted entry leaves the
//! sums and stays as a placeholder.

use std::time::Duration;

use prostor_domain::search::Filter;
use prostor_domain::time::entries::TimeEntryKind;
use prostor_domain::{IssueId, ProjectId, UserId};
use serde_json::Value as Json;
use sqlx::{PgConnection, PgExecutor, Postgres, QueryBuilder};
use time::{Date, OffsetDateTime};

use crate::content::Rendered;
use crate::links::Linked;
use crate::search::compile;
use crate::visibility::{Visibility, push_projects};

use super::Value;

/// Issues one batch of the conversion of a project walks (TIME-011).
pub const SETUP_BATCH: i64 = 500;

/// A log-time draft nobody touched for this long goes with the sweep of empty issue drafts.
pub const DRAFT_IDLE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// One time entry.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Entry {
    pub id: i64,
    /// The project its issue was in when the entry was logged, or moved to since.
    pub project_id: ProjectId,
    pub issue_id: IssueId,
    /// Whose time it is.
    pub author_id: UserId,
    /// Who logged it.
    pub creator_id: UserId,
    pub date: Date,
    pub minutes: i32,
    /// A value of the work type.
    pub type_id: Option<i64>,
    /// `work` or `balance` ([`TimeEntryKind::parse`]).
    pub kind: String,
    pub description: Option<String>,
    pub html: String,
    pub mentioned_users: Vec<UserId>,
    pub issue_tokens: Vec<String>,
    pub render_version: i16,
    /// The history origins: `web`, `api`, `system`, `rule`.
    pub origin: String,
    pub created_at: OffsetDateTime,
    /// `None` until the first edit or the deletion.
    pub updated_at: Option<OffsetDateTime>,
    pub deleted_at: Option<OffsetDateTime>,
    pub deleted_by: Option<UserId>,
    pub version: i64,
}

impl Entry {
    pub fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }

    pub fn is_balance(&self) -> bool {
        self.kind == TimeEntryKind::Balance.key()
    }

    /// The entry as [`Rendered`] kept it, to write it again without a new rendering.
    pub fn rendered(&self) -> Rendered {
        Rendered {
            html: self.html.clone(),
            users: self.mentioned_users.clone(),
            issue_tokens: self.issue_tokens.clone(),
            files: Vec::new(),
            version: self.render_version,
        }
    }
}

/// An entry to create. Values are already validated.
#[derive(Debug, Clone)]
pub struct NewEntry<'a> {
    pub project: ProjectId,
    pub issue: IssueId,
    pub author: UserId,
    pub creator: UserId,
    pub date: Date,
    pub minutes: i32,
    pub r#type: Option<i64>,
    pub kind: TimeEntryKind,
    /// Markdown; `None` without a description.
    pub description: Option<&'a str>,
    pub rendered: &'a Rendered,
    /// A key of [`prostor_domain::issues::history::Origin`].
    pub origin: &'a str,
}

/// What an edit writes: the entry whole, after the change. Its version grows.
#[derive(Debug, Clone)]
pub struct EntryChange<'a> {
    pub project: ProjectId,
    pub issue: IssueId,
    pub author: UserId,
    pub date: Date,
    pub minutes: i32,
    pub r#type: Option<i64>,
    pub description: Option<&'a str>,
    pub rendered: &'a Rendered,
}

/// A value an entry carries, with the names answers show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryValue {
    pub entry_id: i64,
    pub attribute_id: i64,
    pub attribute_name: String,
    /// `work_type` for the built-in list.
    pub attribute_builtin: Option<String>,
    pub value_id: i64,
    pub value_name: String,
    pub color: i16,
    pub archived_at: Option<OffsetDateTime>,
}

pub async fn get_entry(db: impl PgExecutor<'_>, id: i64) -> Result<Option<Entry>, sqlx::Error> {
    sqlx::query_as!(
        Entry,
        r#"select id, project_id, issue_id, author_id, creator_id, date, minutes, type_id, kind,
                  description, html, mentioned_users, issue_tokens, render_version,
                  origin, created_at, updated_at, deleted_at, deleted_by,
                  version::bigint as "version!"
           from time_entries where id = $1"#,
        id
    )
    .fetch_optional(db)
    .await
}

/// The entries in the order of their ids; a missing one is left out.
pub async fn get_entries(db: impl PgExecutor<'_>, ids: &[i64]) -> Result<Vec<Entry>, sqlx::Error> {
    sqlx::query_as!(
        Entry,
        r#"select id, project_id, issue_id, author_id, creator_id, date, minutes, type_id, kind,
                  description, html, mentioned_users, issue_tokens, render_version,
                  origin, created_at, updated_at, deleted_at, deleted_by,
                  version::bigint as "version!"
           from time_entries where id = any($1) order by id"#,
        ids
    )
    .fetch_all(db)
    .await
}

/// The entries among `ids` that lie on `issue` and the viewer reads: every one with
/// `time.read` there (`read_all`), else only the viewer's own (`rights::may_read`); deleted
/// ones too — the stream keeps them as placeholders. A light query, for the stream's filter.
pub async fn readable_on(
    db: impl PgExecutor<'_>,
    issue: IssueId,
    ids: &[i64],
    read_all: bool,
    me: UserId,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar!(
        "select id from time_entries
         where id = any($1) and issue_id = $2 and ($3 or author_id = $4)
         order by id",
        ids,
        issue,
        read_all,
        me
    )
    .fetch_all(db)
    .await
}

/// Locks go issue first, then the entry: the caller locks the issue.
pub async fn lock_entry(conn: &mut PgConnection, id: i64) -> Result<Option<Entry>, sqlx::Error> {
    sqlx::query_as!(
        Entry,
        r#"select id, project_id, issue_id, author_id, creator_id, date, minutes, type_id, kind,
                  description, html, mentioned_users, issue_tokens, render_version,
                  origin, created_at, updated_at, deleted_at, deleted_by,
                  version::bigint as "version!"
           from time_entries where id = $1 for update"#,
        id
    )
    .fetch_optional(conn)
    .await
}

/// The issue an entry belongs to.
pub async fn issue_of_entry(
    db: impl PgExecutor<'_>,
    id: i64,
) -> Result<Option<IssueId>, sqlx::Error> {
    sqlx::query_scalar!("select issue_id from time_entries where id = $1", id)
        .fetch_optional(db)
        .await
}

/// A page of an issue's entries, newest first by `(created_at, id)`, deleted ones included.
/// `author` leaves only the entries of one person: what someone without `time.read` reads.
pub async fn entries_of_issue(
    db: impl PgExecutor<'_>,
    issue: IssueId,
    before: Option<(OffsetDateTime, i64)>,
    author: Option<UserId>,
    limit: i64,
) -> Result<Vec<Entry>, sqlx::Error> {
    sqlx::query_as!(
        Entry,
        r#"select id, project_id, issue_id, author_id, creator_id, date, minutes, type_id, kind,
                  description, html, mentioned_users, issue_tokens, render_version,
                  origin, created_at, updated_at, deleted_at, deleted_by,
                  version::bigint as "version!"
           from time_entries
           where issue_id = $1
             and ($2::timestamptz is null or (created_at, id) < ($2, $3))
             and ($4::bigint is null or author_id = $4)
           order by created_at desc, id desc
           limit $5"#,
        issue,
        before.map(|key| key.0),
        before.map(|key| key.1),
        author,
        limit
    )
    .fetch_all(db)
    .await
}

/// What the listing across issues selects (TIME-038), on top of an issue filter.
pub struct Across<'a> {
    pub project: Option<ProjectId>,
    pub from: Option<Date>,
    pub to: Option<Date>,
    pub authors: &'a [UserId],
    /// The entries without a type are named too.
    pub no_type: bool,
    /// The values of the types of work named.
    pub types: &'a [i64],
    /// `(attribute, value)` pairs: each list named, with any of its values named.
    pub attributes: &'a [(i64, i64)],
}

/// A page of the live entries on the issues the filter matches, newest first by `(date, id)`
/// (TIME-038). The issue's visibility is the viewer's, and each entry is one they read:
/// `time.read` in its project, or their own with `time.create`.
pub async fn across(
    conn: &mut PgConnection,
    filter: &Filter,
    vis: &Visibility,
    across: &Across<'_>,
    before: Option<(Date, i64)>,
    limit: i64,
) -> Result<Vec<Entry>, sqlx::Error> {
    let mut qb = QueryBuilder::<Postgres>::new(
        "select e.id, e.project_id, e.issue_id, e.author_id, e.creator_id, e.date, e.minutes,
         e.type_id, e.kind, e.description, e.html, e.mentioned_users, e.issue_tokens,
         e.render_version, e.origin, e.created_at, e.updated_at, e.deleted_at, e.deleted_by,
         e.version::bigint as version
         from time_entries e join issues i on i.id = e.issue_id
         where ",
    );
    compile::push_base(&mut qb, vis);
    qb.push(" and ");
    compile::push_filter(&mut qb, filter, vis);
    qb.push(" and e.deleted_at is null and (");
    push_projects(&mut qb, "e.project_id", &vis.time_read);
    qb.push(" or (");
    push_projects(&mut qb, "e.project_id", &vis.time_create);
    qb.push(" and e.author_id = ");
    qb.push_bind(vis.me);
    qb.push("))");
    if let Some(project) = across.project {
        qb.push(" and e.project_id = ");
        qb.push_bind(project);
    }
    if let Some(from) = across.from {
        qb.push(" and e.date >= ");
        qb.push_bind(from);
    }
    if let Some(to) = across.to {
        qb.push(" and e.date <= ");
        qb.push_bind(to);
    }
    if !across.authors.is_empty() {
        qb.push(" and e.author_id = any(");
        qb.push_bind(across.authors.to_vec());
        qb.push(")");
    }
    match (across.no_type, across.types.is_empty()) {
        (true, true) => {
            qb.push(" and e.type_id is null");
        }
        (true, false) => {
            qb.push(" and (e.type_id is null or e.type_id = any(");
            qb.push_bind(across.types.to_vec());
            qb.push("))");
        }
        (false, true) => {}
        (false, false) => {
            qb.push(" and e.type_id = any(");
            qb.push_bind(across.types.to_vec());
            qb.push(")");
        }
    }
    // Each list named, with any of the values named for it.
    let mut lists: Vec<(i64, Vec<i64>)> = Vec::new();
    for &(attribute, value) in across.attributes {
        match lists.iter_mut().find(|(named, _)| *named == attribute) {
            Some((_, values)) => {
                if !values.contains(&value) {
                    values.push(value);
                }
            }
            None => lists.push((attribute, vec![value])),
        }
    }
    for (attribute, values) in lists {
        qb.push(
            " and exists (select 1 from time_entry_values v where v.entry_id = e.id
             and v.attribute_id = ",
        );
        qb.push_bind(attribute);
        qb.push(" and v.value_id = any(");
        qb.push_bind(values);
        qb.push("))");
    }
    if let Some((date, id)) = before {
        qb.push(" and (e.date, e.id) < (");
        qb.push_bind(date);
        qb.push(", ");
        qb.push_bind(id);
        qb.push(")");
    }
    qb.push(" order by e.date desc, e.id desc limit ");
    qb.push_bind(limit);
    qb.build_query_as::<Entry>().fetch_all(conn).await
}

/// Whether the issue has any entry, a deleted one included.
pub async fn has_entries(db: impl PgExecutor<'_>, issue: IssueId) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"select exists(select 1 from time_entries where issue_id = $1) as "any!""#,
        issue
    )
    .fetch_one(db)
    .await
}

/// The values of these entries.
pub async fn entry_values(
    db: impl PgExecutor<'_>,
    ids: &[i64],
) -> Result<Vec<EntryValue>, sqlx::Error> {
    sqlx::query_as!(
        EntryValue,
        r#"select v.entry_id, v.attribute_id, a.name as "attribute_name",
                  a.builtin as "attribute_builtin",
                  v.value_id, val.name as "value_name", val.color, val.archived_at
           from time_entry_values v
           join time_attributes a on a.id = v.attribute_id
           join time_attribute_values val on val.id = v.value_id
           where v.entry_id = any($1)
           order by v.entry_id, v.attribute_id"#,
        ids
    )
    .fetch_all(db)
    .await
}

pub async fn insert_entry(
    conn: &mut PgConnection,
    entry: &NewEntry<'_>,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        "insert into time_entries
             (project_id, issue_id, author_id, creator_id, date, minutes, type_id, kind,
              description, html, mentioned_users, issue_tokens, render_version, origin)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
         returning id",
        entry.project,
        entry.issue,
        entry.author,
        entry.creator,
        entry.date,
        entry.minutes,
        entry.r#type,
        entry.kind.key(),
        entry.description,
        entry.rendered.html,
        &entry.rendered.users,
        &entry.rendered.issue_tokens,
        entry.rendered.version,
        entry.origin,
    )
    .fetch_one(conn)
    .await
}

/// Writes the values an entry carries; its earlier values go.
pub async fn set_entry_values(
    conn: &mut PgConnection,
    entry: i64,
    pairs: &[(i64, i64)],
) -> Result<(), sqlx::Error> {
    sqlx::query!("delete from time_entry_values where entry_id = $1", entry)
        .execute(&mut *conn)
        .await?;
    let attributes: Vec<i64> = pairs.iter().map(|p| p.0).collect();
    let values: Vec<i64> = pairs.iter().map(|p| p.1).collect();
    sqlx::query!(
        "insert into time_entry_values (entry_id, attribute_id, value_id)
         select $1, given.attribute_id, given.value_id
         from unnest($2::bigint[], $3::bigint[]) as given(attribute_id, value_id)",
        entry,
        attributes.as_slice(),
        values.as_slice()
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Changes an entry; its version grows.
pub async fn update_entry(
    conn: &mut PgConnection,
    id: i64,
    change: &EntryChange<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "update time_entries
         set project_id = $2, issue_id = $3, author_id = $4, date = $5, minutes = $6,
             type_id = $7, description = $8, html = $9, mentioned_users = $10,
             issue_tokens = $11, render_version = $12,
             updated_at = now(), version = version + 1
         where id = $1",
        id,
        change.project,
        change.issue,
        change.author,
        change.date,
        change.minutes,
        change.r#type,
        change.description,
        change.rendered.html,
        &change.rendered.users,
        &change.rendered.issue_tokens,
        change.rendered.version,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Entries whose description was rendered with older rules: `(id, text)` after `after`. An
/// entry without one comes with an empty text, so its version grows too and the job ends.
pub async fn stale_entries(
    db: impl PgExecutor<'_>,
    version: i16,
    after: i64,
    limit: i64,
) -> Result<Vec<(i64, String)>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"select id, coalesce(description, '')::text as "description!"
         from time_entries where render_version < $1 and id > $2
         order by id limit $3"#,
        version,
        after,
        limit
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|r| (r.id, r.description)).collect())
}

/// Stores an entry's rendering; the entry itself does not count as edited.
pub async fn set_entry_render(
    conn: &mut PgConnection,
    id: i64,
    rendered: &Rendered,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "update time_entries set html = $2, mentioned_users = $3, issue_tokens = $4,
                             render_version = $5
         where id = $1",
        id,
        rendered.html,
        &rendered.users,
        &rendered.issue_tokens,
        rendered.version
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Deletes an entry for its readers: a placeholder stays.
pub async fn mark_entry_deleted(
    conn: &mut PgConnection,
    id: i64,
    by: UserId,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "update time_entries set deleted_at = now(), deleted_by = $2, version = version + 1
         where id = $1",
        id,
        by
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn restore_entry(conn: &mut PgConnection, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "update time_entries set deleted_at = null, deleted_by = null, version = version + 1
         where id = $1",
        id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The entries of these issues go before the issues do: the foreign key would cascade one
/// issue at a time, this is one statement for the batch.
pub async fn delete_entries_of_issues(
    conn: &mut PgConnection,
    issues: &[IssueId],
) -> Result<u64, sqlx::Error> {
    Ok(
        sqlx::query!("delete from time_entries where issue_id = any($1)", issues)
            .execute(conn)
            .await?
            .rows_affected(),
    )
}

/// The entries of an issue follow it into its new project: the sums are read by the issue's
/// project.
pub async fn move_entries(
    conn: &mut PgConnection,
    issue: IssueId,
    project: ProjectId,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "update time_entries set project_id = $2 where issue_id = $1",
        issue,
        project
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Makes the spent fields of these issues the sum of their live entries (TIME-039), in two
/// statements: the sums go in, then the mirror of an issue with no live entry goes. An issue of
/// a project that does not track time, or without a spent field, is left alone.
pub async fn resync(conn: &mut PgConnection, issue_ids: &[IssueId]) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "insert into issue_int_values (issue_id, field_id, value)
         select i.id, t.spent_field_id, least(sum(e.minutes)::bigint, $2::bigint)
         from issues i
         join project_time_tracking t
             on t.project_id = i.project_id and t.enabled and t.spent_field_id is not null
         join time_entries e on e.issue_id = i.id and e.deleted_at is null
         where i.id = any($1)
         group by i.id, t.spent_field_id
         on conflict (issue_id, field_id) do update set value = excluded.value",
        issue_ids,
        prostor_domain::duration::DURATION_MAX
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "delete from issue_int_values v
         using issues i
         join project_time_tracking t
             on t.project_id = i.project_id and t.enabled and t.spent_field_id is not null
         where v.issue_id = i.id and i.id = any($1) and v.field_id = t.spent_field_id
           and not exists (select 1 from time_entries e
                           where e.issue_id = i.id and e.deleted_at is null)",
        issue_ids
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// What one issue holds, in minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Measure {
    pub issue: IssueId,
    pub estimation: Option<i64>,
    pub spent: Option<i64>,
}

/// The estimation and the spent time these issues hold, in minutes, through their projects'
/// tracking: one query for a page of issues.
pub async fn measure(
    db: impl PgExecutor<'_>,
    issues: &[IssueId],
) -> Result<Vec<Measure>, sqlx::Error> {
    sqlx::query_as!(
        Measure,
        r#"select i.id as "issue!", e.value as "estimation?", s.value as "spent?"
           from issues i
           left join project_time_tracking te on te.project_id = i.project_id
               and te.estimation_field_id is not null
           left join issue_int_values e on e.issue_id = i.id
               and e.field_id = te.estimation_field_id
           left join project_time_tracking ts on ts.project_id = i.project_id
               and ts.enabled and ts.spent_field_id is not null
           left join issue_int_values s on s.issue_id = i.id
               and s.field_id = ts.spent_field_id
           where i.id = any($1)"#,
        issues
    )
    .fetch_all(db)
    .await
}

/// A row of [`descendants`]: a subtask with what it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Descendant {
    /// The issue of the request the subtask hangs under.
    pub root: IssueId,
    pub issue: Linked,
    pub estimation: Option<i64>,
    pub spent: i64,
}

/// The subtasks under these issues through the built-in subtask type (the parent is the
/// source), to depth 10 and at most `cap` issues per root, each with the estimation and the
/// spent time its project's tracking names: one recursive query for a page of roots.
pub async fn descendants(
    db: impl PgExecutor<'_>,
    roots: &[IssueId],
    cap: i64,
) -> Result<Vec<Descendant>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"with recursive down(root, id, depth) as (
             select i.id, l.target_id, 1
             from issues i
             join issue_links l on l.source_id = i.id
             join link_types t on t.id = l.type_id and t.builtin = 'subtask'
             where i.id = any($1)
             union all
             select d.root, l.target_id, d.depth + 1
             from down d
             join issue_links l on l.source_id = d.id
             join link_types t on t.id = l.type_id and t.builtin = 'subtask'
             where d.depth < 10
           ),
           picked as (
             select d.root, d.id,
                    row_number() over (partition by d.root order by d.depth, d.id) as n
             from down d
           )
           select d.root as "root!", o.id as "id!", o.project_id, o.number, o.summary,
                  o.reporter_id, o.audience_users, o.audience_groups, o.resolved_at, o.deleted_at,
                  e.value as "estimation?", s.value as "value_2?"
           from picked d
           join issues o on o.id = d.id
           left join project_time_tracking te on te.project_id = o.project_id
               and te.estimation_field_id is not null
           left join issue_int_values e on e.issue_id = o.id
               and e.field_id = te.estimation_field_id
           left join project_time_tracking ts on ts.project_id = o.project_id
               and ts.enabled and ts.spent_field_id is not null
           left join issue_int_values s on s.issue_id = o.id and s.field_id = ts.spent_field_id
           where d.n <= $2
           order by d.root, d.id"#,
        roots,
        cap
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Descendant {
            root: r.root,
            issue: Linked {
                id: r.id,
                project_id: r.project_id,
                number: r.number,
                summary: r.summary,
                reporter_id: r.reporter_id,
                audience_users: r.audience_users,
                audience_groups: r.audience_groups,
                resolved_at: r.resolved_at,
                deleted_at: r.deleted_at,
            },
            estimation: r.estimation,
            spent: r.value_2.unwrap_or(0),
        })
        .collect())
}

/// A value an issue holds in a spent field, in minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    pub issue: IssueId,
    pub minutes: i64,
}

/// What the published issues of the batch hold in a spent field, in the order of the issues.
pub async fn held_in(
    db: impl PgExecutor<'_>,
    issues: &[IssueId],
    field: i64,
) -> Result<Vec<Held>, sqlx::Error> {
    sqlx::query_as!(
        Held,
        r#"select v.issue_id as "issue!", v.value as "minutes!"
           from issue_int_values v
           join issues i on i.id = v.issue_id and i.number is not null
           where v.field_id = $2 and v.issue_id = any($1)
           order by v.issue_id"#,
        issues,
        field
    )
    .fetch_all(db)
    .await
}

/// The issues of the batch that have a live entry.
pub async fn with_live_entries(
    db: impl PgExecutor<'_>,
    issues: &[IssueId],
) -> Result<Vec<IssueId>, sqlx::Error> {
    sqlx::query_scalar!(
        "select distinct issue_id from time_entries
         where issue_id = any($1) and deleted_at is null
         order by issue_id",
        issues
    )
    .fetch_all(db)
    .await
}

/// Locks these issues for the conversion's batch, in the order every writer takes them.
pub async fn lock_issues(conn: &mut PgConnection, issues: &[IssueId]) -> Result<(), sqlx::Error> {
    sqlx::query("select id from issues where id = any($1) order by id for update")
        .bind(issues)
        .execute(conn)
        .await?;
    Ok(())
}

/// How many issues a project has, drafts included: the conversion's progress.
pub async fn count_issues(db: impl PgExecutor<'_>, project: ProjectId) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar!(
        r#"select count(*) as "count!" from issues where project_id = $1"#,
        project
    )
    .fetch_one(db)
    .await
}

/// The log-time form of one person on one issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub id: i64,
    pub user_id: UserId,
    pub issue_id: IssueId,
    pub records: Json,
    pub updated_at: OffsetDateTime,
}

/// The person's draft on the issue, if any.
pub async fn draft(
    db: impl PgExecutor<'_>,
    user: UserId,
    issue: IssueId,
) -> Result<Option<Draft>, sqlx::Error> {
    sqlx::query_as!(
        Draft,
        "select id, user_id, issue_id, records, updated_at from time_entry_drafts
         where user_id = $1 and issue_id = $2",
        user,
        issue
    )
    .fetch_optional(db)
    .await
}

pub async fn lock_draft(conn: &mut PgConnection, id: i64) -> Result<Option<Draft>, sqlx::Error> {
    sqlx::query_as!(
        Draft,
        "select id, user_id, issue_id, records, updated_at from time_entry_drafts
         where id = $1 for update",
        id
    )
    .fetch_optional(conn)
    .await
}

/// Saves the person's draft on the issue, replacing the one there was.
pub async fn save_draft(
    conn: &mut PgConnection,
    user: UserId,
    issue: IssueId,
    records: &Json,
) -> Result<Draft, sqlx::Error> {
    sqlx::query_as!(
        Draft,
        "insert into time_entry_drafts (user_id, issue_id, records, updated_at)
         values ($1, $2, $3, now())
         on conflict (user_id, issue_id) do update set records = excluded.records,
             updated_at = excluded.updated_at
         returning id, user_id, issue_id, records, updated_at",
        user,
        issue,
        records
    )
    .fetch_one(conn)
    .await
}

/// Writes into an existing draft.
pub async fn replace_draft(
    conn: &mut PgConnection,
    id: i64,
    records: &Json,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "update time_entry_drafts set records = $2, updated_at = now() where id = $1",
        id,
        records
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn delete_draft(conn: &mut PgConnection, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query!("delete from time_entry_drafts where id = $1", id)
        .execute(conn)
        .await?;
    Ok(())
}

/// The drafts of accounts that leave; what they logged stays.
pub async fn delete_drafts_of_users(
    conn: &mut PgConnection,
    users: &[UserId],
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query!(
        "delete from time_entry_drafts where user_id = any($1)",
        users
    )
    .execute(conn)
    .await?
    .rows_affected())
}

/// Drafts untouched for `idle` go, in batches.
pub async fn sweep_drafts(
    conn: &mut PgConnection,
    idle: Duration,
    limit: i64,
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query!(
        "delete from time_entry_drafts
         where id in (
             select id from time_entry_drafts
             where updated_at < now() - make_interval(secs => $1)
             order by updated_at
             limit $2
             for update skip locked
         )",
        idle.as_secs_f64(),
        limit
    )
    .execute(conn)
    .await?
    .rows_affected())
}

/// The values by these ids — the types of a page of entries; a purged one is left out.
pub async fn values_by_ids(
    db: impl PgExecutor<'_>,
    ids: &[i64],
) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_as!(
        Value,
        "select id, attribute_id, project_id, name, color, rank, archived_at
         from time_attribute_values where id = any($1) order by id",
        ids
    )
    .fetch_all(db)
    .await
}
