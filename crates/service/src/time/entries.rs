//! Time entries of an issue (TIME-014, TIME-027…TIME-033, TIME-037, TIME-039): logging, editing,
//! deleting and restoring, the drafts of the log-time form, and what answers about entries
//! carry. Every writer is one transaction, as a comment's is: the issue is locked, the entry is
//! written, the spent field becomes the sum of the live entries, the issue is marked changed
//! and the automation runs — where the rule of a set may veto the change; the change reaches
//! the history as a record, and the issue and the entry get their live events (TIME-034,
//! TIME-064).

use prostor_domain::access::Access;
use prostor_domain::access::permission::Permission;
use prostor_domain::automation::names;
use prostor_domain::issues::history::{Origin, Record, TimeEdit};
use prostor_domain::live::Change;
use prostor_domain::settings::Language;
use prostor_domain::time::entries as rules;
use prostor_domain::time::rights;
use prostor_domain::validation::Problem;
use prostor_domain::{FieldId, IssueId, ProjectId, TimeEntryId, UserId, ValueId};
use prostor_markup::Profile;
use prostor_store::PgPool;
use prostor_store::issue_history::{self, Author};
use prostor_store::issues::Issue;
use prostor_store::projects::{self, Project};
use prostor_store::time::entries::{
    self as store, Across as StoredAcross, Entry, EntryChange, EntryValue, NewEntry as StoredNew,
};
use prostor_store::time::{self as list_store, Value};
use prostor_store::users::{self, User};
use sqlx::PgConnection;
use time::{Date, Month, OffsetDateTime};

use crate::issues;
use crate::live::Batch;
use crate::projects::require;
use crate::text::{self, Refs};
use crate::{Error, Result};

/// Entries one page of an issue lists at most.
pub const PAGE_MAX: u32 = 100;

/// Entries one `batch` reads at most.
pub const BATCH_MAX: usize = 100;

/// A record to log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEntry {
    pub date: Date,
    pub minutes: i32,
    /// A value of the work type the project offers.
    pub r#type: Option<i64>,
    /// One value per list the project offers: `(attribute, value)`.
    pub attributes: Vec<(i64, i64)>,
    pub author: UserId,
    /// Markdown; blank is none.
    pub description: Option<String>,
}

/// Changes of an entry. An absent field stays; `Some(None)` clears the type or the
/// description.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryPatch {
    pub issue: Option<IssueId>,
    pub author: Option<UserId>,
    pub date: Option<Date>,
    pub minutes: Option<i32>,
    pub r#type: Option<Option<i64>>,
    pub attributes: Option<Vec<(i64, i64)>>,
    pub description: Option<Option<String>>,
    /// The version the edit started from: a stale one is refused.
    pub version: i64,
}

/// One record of a draft of the log-time form: any field may be missing, as the form stands.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DraftRecord {
    #[serde(default)]
    pub date: Option<Date>,
    #[serde(default)]
    pub minutes: Option<i32>,
    #[serde(default, rename = "type_id")]
    pub r#type: Option<i64>,
    #[serde(default)]
    pub attributes: Vec<DraftValue>,
    #[serde(default)]
    pub author_id: Option<UserId>,
    #[serde(default)]
    pub description: Option<String>,
}

/// A value a draft's record names.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DraftValue {
    pub attribute_id: i64,
    pub value_id: i64,
}

/// What answers about entries carry.
#[derive(Debug, Clone, Default)]
pub struct Described {
    pub users: Vec<User>,
    /// The values the entries carry.
    pub values: Vec<EntryValue>,
    /// The types of work the entries carry.
    pub types: Vec<Value>,
    /// The issues of the entries with their projects.
    pub issues: Vec<(Issue, Project)>,
    /// What the descriptions refer to.
    pub refs: Refs,
}

impl Described {
    pub fn user(&self, id: UserId) -> Option<&User> {
        self.users.iter().find(|u| u.id == id)
    }

    pub fn issue(&self, id: IssueId) -> Option<&(Issue, Project)> {
        self.issues.iter().find(|(issue, _)| issue.id == id)
    }

    pub fn values_of(&self, entry: i64) -> impl Iterator<Item = &EntryValue> {
        self.values
            .iter()
            .filter(move |value| value.entry_id == entry)
    }
}

/// Entries with what they refer to.
#[derive(Debug, Clone, Default)]
pub struct Many {
    pub entries: Vec<Entry>,
    pub described: Described,
}

/// One entry with what it refers to.
#[derive(Debug, Clone)]
pub struct One {
    pub entry: Entry,
    pub described: Described,
}

/// The issue, when the viewer sees it.
async fn visible(conn: &mut PgConnection, viewer: &Access, id: IssueId) -> Result<Issue> {
    let found = prostor_store::issues::get(&mut *conn, id).await?;
    Ok(issues::checked(conn, viewer, found).await?.0)
}

/// The entries the viewer may read — the issue seen and [`rights::may_read`] — in the order
/// given, with what they refer to: one query per relation.
pub(crate) async fn describe(
    conn: &mut PgConnection,
    viewer: &Access,
    found: Vec<Entry>,
) -> Result<Many> {
    if found.is_empty() {
        return Ok(Many {
            entries: Vec::new(),
            described: Described::default(),
        });
    }
    let mut issue_ids: Vec<IssueId> = found.iter().map(|e| e.issue_id).collect();
    issue_ids.sort_unstable();
    issue_ids.dedup();
    let issues_found = prostor_store::issues::get_many(&mut *conn, &issue_ids).await?;
    let mut project_ids: Vec<ProjectId> = issues_found.iter().map(|i| i.project_id).collect();
    project_ids.sort_unstable();
    project_ids.dedup();
    let projects_found = projects::get_many(&mut *conn, &project_ids).await?;
    let pairs: Vec<(Issue, Project)> = issues_found
        .into_iter()
        .filter_map(|issue| {
            projects_found
                .iter()
                .find(|project| project.id == issue.project_id)
                .map(|project| (issue, project.clone()))
        })
        .collect();
    let mut kept = Vec::new();
    for entry in found {
        let Some((issue, project)) = pairs.iter().find(|(i, _)| i.id == entry.issue_id) else {
            continue;
        };
        if issues::can_read(viewer, issue, project)
            && rights::may_read(viewer, entry.project_id, entry.author_id)
        {
            kept.push(entry);
        }
    }
    let ids: Vec<i64> = kept.iter().map(|e| e.id).collect();
    let values = store::entry_values(&mut *conn, &ids).await?;
    let mut type_ids: Vec<i64> = kept.iter().filter_map(|e| e.type_id).collect();
    type_ids.sort_unstable();
    type_ids.dedup();
    let types = store::values_by_ids(&mut *conn, &type_ids).await?;
    let mut user_ids: Vec<UserId> = kept
        .iter()
        .flat_map(|e| [e.author_id, e.creator_id])
        .chain(kept.iter().flat_map(|e| e.mentioned_users.iter().copied()))
        .collect();
    user_ids.sort_unstable();
    user_ids.dedup();
    let users = users::get_many(&mut *conn, &user_ids).await?;
    let mentioned: Vec<UserId> = kept
        .iter()
        .flat_map(|e| e.mentioned_users.iter().copied())
        .collect();
    let tokens: Vec<String> = kept
        .iter()
        .flat_map(|e| e.issue_tokens.iter().cloned())
        .collect();
    let refs = text::refs(&mut *conn, viewer, &mentioned, &tokens, None).await?;
    Ok(Many {
        entries: kept,
        described: Described {
            users,
            values,
            types,
            issues: pairs,
            refs,
        },
    })
}

/// One entry (TIME-030); a deleted one is a placeholder.
pub async fn get(pool: &PgPool, viewer: &Access, id: i64) -> Result<One> {
    let mut conn = pool.acquire().await?;
    let Some(found) = store::get_entry(&mut *conn, id).await? else {
        return Err(Error::NotFound("no such entry"));
    };
    let Many { entries, described } = describe(&mut conn, viewer, vec![found]).await?;
    let entry = entries
        .into_iter()
        .next()
        .ok_or(Error::NotFound("no such entry"))?;
    Ok(One { entry, described })
}

/// A page of an issue's entries, newest first, deleted ones included; the next page starts
/// before `before`. The viewer reads every entry with `time.read`, own ones with `time.create`.
pub async fn list(
    pool: &PgPool,
    viewer: &Access,
    issue: IssueId,
    before: Option<(OffsetDateTime, i64)>,
    limit: u32,
) -> Result<Many> {
    let mut conn = pool.acquire().await?;
    let found = prostor_store::issues::get(&mut *conn, issue).await?;
    let (_, project) = issues::checked(&mut conn, viewer, found).await?;
    let author = if viewer.has_in(Permission::TimeRead, project.id) {
        None
    } else if viewer.has_in(Permission::TimeCreate, project.id) {
        Some(viewer.user())
    } else {
        return Ok(Many {
            entries: Vec::new(),
            described: Described::default(),
        });
    };
    let limit = i64::from(limit.min(PAGE_MAX)) + 1;
    let found = store::entries_of_issue(&mut *conn, issue, before, author, limit).await?;
    describe(&mut conn, viewer, found).await
}

/// The entries of these ids the viewer may read, in the order of their ids (the stream's cards).
pub async fn batch(pool: &PgPool, viewer: &Access, ids: &[i64]) -> Result<Many> {
    if ids.len() > BATCH_MAX {
        return Err(Error::field(
            "ids",
            Problem::TooLong,
            format!("at most {BATCH_MAX} entries in one request"),
        ));
    }
    let mut conn = pool.acquire().await?;
    let found = store::get_entries(&mut *conn, ids).await?;
    describe(&mut conn, viewer, found).await
}

/// What the listing across issues selects (TIME-038).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Across {
    /// Only this project's entries; the issue query's names resolve within it.
    pub project: Option<ProjectId>,
    /// An issue query, as the search bar reads it; empty is every issue the viewer sees.
    pub query: Option<String>,
    /// IANA name; the instance's zone when `None`.
    pub time_zone: Option<String>,
    /// From this day.
    pub from: Option<Date>,
    /// To this day.
    pub to: Option<Date>,
    /// Whose entries; empty is everyone's.
    pub authors: Vec<UserId>,
    /// The types of work.
    pub types: Types,
    /// Values of lists as `(attribute, value)`: an entry matches when each list named carries
    /// one of its values named.
    pub attributes: Vec<(i64, i64)>,
}

/// The types of work a listing names (TIME-038).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Types {
    /// The entries without a type.
    pub none: bool,
    /// The entries of these values.
    pub ids: Vec<ValueId>,
}

/// The live entries across issues (TIME-038): on the issues the query matches, as the viewer
/// sees them, newest first by `(date, id)`; the next page starts before `before`. The viewer
/// reads each entry with `time.read` in its project, or as their own with `time.create`.
pub async fn across(
    pool: &PgPool,
    viewer: &Access,
    across: &Across,
    before: Option<(Date, i64)>,
    limit: u32,
) -> Result<Many> {
    if let (Some(from), Some(to)) = (across.from, across.to)
        && from > to
    {
        return Err(Error::field(
            "from",
            Problem::Invalid,
            "the first day is after the last one",
        ));
    }
    let mut conn = pool.acquire().await?;
    let input = crate::search::SearchInput {
        text: across.query.clone().unwrap_or_default(),
        project: across.project,
        time_zone: across.time_zone.clone(),
        ..crate::search::SearchInput::default()
    };
    let prepared = crate::search::prepare(&mut conn, viewer, &input).await?;
    let found = store::across(
        &mut conn,
        &prepared.filter,
        &prepared.vis,
        &StoredAcross {
            project: across.project,
            from: across.from,
            to: across.to,
            authors: &across.authors,
            no_type: across.types.none,
            types: &across.types.ids,
            attributes: &across.attributes,
        },
        before,
        i64::from(limit.min(PAGE_MAX)) + 1,
    )
    .await?;
    describe(&mut conn, viewer, found).await
}

/// What a new entry of the project may carry (TIME-026): the type of work and the values of
/// the lists the project offers.
pub(crate) struct Lists {
    work_type: Option<i64>,
    values: Vec<Value>,
    attached: Vec<i64>,
    /// The attached lists by id and name, as a rule may name them (AUT-042).
    named: Vec<(i64, String)>,
}

impl Lists {
    pub(crate) async fn load(conn: &mut PgConnection, project: ProjectId) -> Result<Self> {
        let work_type =
            list_store::by_builtin(&mut *conn, prostor_domain::time::attributes::WORK_TYPE)
                .await?
                .map(|attribute| attribute.id);
        let values = list_store::offered_values(&mut *conn, project).await?;
        let ids = list_store::attributes_of(&mut *conn, project).await?;
        let named: Vec<(i64, String)> = list_store::get_many(&mut *conn, &ids)
            .await?
            .iter()
            .filter(|attribute| !attribute.is_archived())
            .map(|attribute| (attribute.id, attribute.name.clone()))
            .collect();
        let attached = named.iter().map(|(id, _)| *id).collect();
        Ok(Lists {
            work_type,
            values,
            attached,
            named,
        })
    }

    /// The type is a value of the work type the project offers.
    fn check_type(&self, r#type: Option<i64>, path: &str) -> Result<()> {
        let Some(value) = r#type else {
            return Ok(());
        };
        let offered = self.work_type.is_some_and(|work| {
            self.values
                .iter()
                .any(|v| v.id == value && v.attribute_id == work)
        });
        if offered {
            Ok(())
        } else {
            Err(Error::field(
                path,
                Problem::Invalid,
                "not a type of work the project offers",
            ))
        }
    }

    /// Each list is attached in the project, with one of the values it offers.
    fn check_attributes(&self, pairs: &[(i64, i64)], path: &str) -> Result<()> {
        for (m, (attribute, value)) in pairs.iter().enumerate() {
            if Some(*attribute) == self.work_type {
                return Err(Error::field(
                    &format!("{path}.{m}.attribute_id"),
                    Problem::Invalid,
                    "the type of work goes in type_id",
                ));
            }
            if !self.attached.contains(attribute) {
                return Err(Error::field(
                    &format!("{path}.{m}.attribute_id"),
                    Problem::Invalid,
                    "the project does not offer this list",
                ));
            }
            if !self
                .values
                .iter()
                .any(|v| v.id == *value && v.attribute_id == *attribute)
            {
                return Err(Error::field(
                    &format!("{path}.{m}.value_id"),
                    Problem::Invalid,
                    "not a value the project offers",
                ));
            }
        }
        Ok(())
    }

    /// The types of work the project offers, as `ctx.project.workTypes()` answers them
    /// (AUT-042).
    pub(crate) fn work_types(&self) -> Vec<serde_json::Value> {
        self.values
            .iter()
            .filter(|value| Some(value.attribute_id) == self.work_type)
            .map(|value| serde_json::json!({ "id": value.id, "name": value.name }))
            .collect()
    }

    /// The lists an entry may carry, as `ctx.project.timeAttributes()` answers them (AUT-042).
    pub(crate) fn time_attributes(&self) -> Vec<serde_json::Value> {
        self.named
            .iter()
            .filter(|(id, _)| Some(*id) != self.work_type)
            .map(|(id, name)| {
                serde_json::json!({
                    "id": id,
                    "name": name,
                    "values": self
                        .values
                        .iter()
                        .filter(|value| value.attribute_id == *id)
                        .map(|value| serde_json::json!({ "id": value.id, "name": value.name }))
                        .collect::<Vec<_>>(),
                })
            })
            .collect()
    }

    /// The type a rule named — an id, or a name in any case — among the types the project
    /// offers; `None` for a type left empty.
    fn rule_type(&self, named: Option<&Named>) -> Result<Option<ValueId>> {
        let Some(named) = named else {
            return Ok(None);
        };
        match named {
            Named::Id(id) => {
                self.check_type(Some(*id), "type")?;
                Ok(Some(*id))
            }
            Named::Name(name) => self
                .values
                .iter()
                .find(|value| {
                    Some(value.attribute_id) == self.work_type && names::eq_own(&value.name, name)
                })
                .map(|value| Some(value.id))
                .ok_or_else(|| {
                    Error::field(
                        "type",
                        Problem::Invalid,
                        "not a type of work the project offers",
                    )
                }),
        }
    }

    /// Each list and its value as a rule named them — an id, or a name in any case.
    fn rule_attributes(&self, named: &[(Named, Named)]) -> Result<Vec<(i64, i64)>> {
        named
            .iter()
            .map(|(attribute, value)| {
                let attribute = match attribute {
                    Named::Id(id) => *id,
                    Named::Name(name) => self
                        .named
                        .iter()
                        .find(|(_, held)| names::eq_own(held, name))
                        .map(|(id, _)| *id)
                        .ok_or_else(|| {
                            Error::field(
                                "attributes",
                                Problem::Invalid,
                                "the project does not offer this list",
                            )
                        })?,
                };
                let value = match value {
                    Named::Id(id) => *id,
                    Named::Name(name) => self
                        .values
                        .iter()
                        .find(|held| {
                            held.attribute_id == attribute && names::eq_own(&held.name, name)
                        })
                        .map(|held| held.id)
                        .ok_or_else(|| {
                            Error::field(
                                "attributes",
                                Problem::Invalid,
                                "not a value the project offers",
                            )
                        })?,
                };
                Ok((attribute, value))
            })
            .collect()
    }
}

/// Logging needs `time.create` in the project, and for another person `time.create.other`.
fn require_add(actor: &Access, project: ProjectId, author: UserId) -> Result<()> {
    require(actor, Permission::TimeCreate, project)?;
    if author != actor.user() {
        require(actor, Permission::TimeCreateOther, project)?;
    }
    Ok(())
}

/// Editing and deleting need `time.update.any`, or one's own entry with `time.update.own`;
/// the refusal names the permission the entry would need.
fn require_change(actor: &Access, entry: &Entry) -> Result<()> {
    if rights::may_change(actor, entry.project_id, entry.author_id) {
        return Ok(());
    }
    let needed = if entry.author_id == actor.user() {
        Permission::TimeUpdateOwn
    } else {
        Permission::TimeUpdateAny
    };
    require(actor, needed, entry.project_id)
}

/// Logging needs tracking with a spent field (TIME-009).
fn require_tracking(
    tracking: &list_store::Tracking,
) -> std::result::Result<(), rules::TimeRefusal> {
    if !tracking.enabled || tracking.spent_field_id.is_none() {
        return Err(rules::TimeRefusal::TrackingOff);
    }
    Ok(())
}

fn refuse_draft(issue: &Issue) -> Result<()> {
    if issue.is_draft() {
        return Err(Error::Conflict("a draft takes no entries"));
    }
    Ok(())
}

/// The authors are accounts one may log time for: active people, neither the guest nor the
/// automation account. `prefix` names where the request has them.
async fn check_authors(
    conn: &mut PgConnection,
    prefix: &str,
    authors: &[(usize, UserId)],
) -> Result<()> {
    let mut ids: Vec<UserId> = authors.iter().map(|(_, id)| *id).collect();
    ids.sort_unstable();
    ids.dedup();
    let found = users::get_many(conn, &ids).await?;
    for (n, id) in authors {
        let person = found.iter().any(|u| {
            u.id == *id
                && !u.is_deleted()
                && !u.is_guest()
                && !u.is_automation()
                && u.disabled_at.is_none()
        });
        if !person {
            let path = if prefix.is_empty() {
                "author_id".to_owned()
            } else {
                format!("{prefix}.{n}.author_id")
            };
            return Err(Error::field(
                &path,
                Problem::Invalid,
                "not an active account",
            ));
        }
    }
    Ok(())
}

/// What a writer leaves on one issue.
struct Written<'a> {
    issue: &'a Issue,
    records: &'a [Record],
    /// The accounts the change's new descriptions name.
    mentions: &'a [UserId],
}

/// What every writer leaves on the issues it touched: each marked changed with its live event;
/// those with records get them through [`issues::finish_change`] — the history, and the
/// automation over the transaction, where the rule of a set may veto the change. The balances
/// made on the way reach the history as silent records. Then the events: the issues' and, for
/// every entry changed, its own (TIME-064).
async fn finish(
    pool: &PgPool,
    tx: &mut PgConnection,
    actor: &Access,
    origin: Origin,
    written: &[Written<'_>],
    events: &[(TimeEntryId, Change)],
    balances: &[(IssueId, TimeEntryId)],
) -> Result<()> {
    let mut batch = Batch::new();
    balance_history(tx, &mut batch, balances, actor.user()).await?;
    for (id, change) in events {
        batch.time_entry(*id, *change);
    }
    let mut journal = crate::automation::Journal::new();
    for left in written {
        if left.records.is_empty() {
            // Nothing to record: an edit that moved nothing, or an issue that only lost an entry.
            prostor_store::issues::touch(&mut *tx, left.issue.id, actor.user()).await?;
            batch.issue(left.issue.id, Change::Updated);
            continue;
        }
        let who = issues::author(actor, origin, false, left.issue.project_id)?;
        issues::finish_change(
            tx,
            &mut batch,
            left.issue,
            who,
            left.records,
            left.mentions,
            &mut journal,
        )
        .await?;
    }
    crate::automation::run(pool, tx, &mut batch, &mut journal, actor, &mut Vec::new()).await?;
    batch.publish(&mut *tx).await?;
    Ok(())
}

/// Each balance reaches the history as a silent record of the system (TIME-011), and the topic
/// of its issue hears of the entry. The issue itself is left to the change that made the
/// balance — or, in the conversion job, stays as it was: its sums do not move.
pub(crate) async fn balance_history(
    conn: &mut PgConnection,
    batch: &mut Batch,
    balances: &[(IssueId, TimeEntryId)],
    by: UserId,
) -> Result<()> {
    if balances.is_empty() {
        return Ok(());
    }
    let issues: Vec<IssueId> = balances.iter().map(|(issue, _)| *issue).collect();
    let records: Vec<Record> = balances
        .iter()
        .map(|(_, entry)| Record::time_added(*entry))
        .collect();
    issue_history::record_many(
        conn,
        &issues,
        Author {
            user: by,
            origin: Origin::System,
            silent: true,
        },
        &records,
    )
    .await?;
    for (_, entry) in balances {
        batch.time_entry(*entry, Change::Created);
    }
    Ok(())
}

/// Logs records on a published issue the actor sees (TIME-027, TIME-029): tracking on with a
/// spent field, `time.create` — not `issue.update` — for each record's author. All the records
/// or none: a bad one refuses the request before anything is written.
pub async fn add(
    pool: &PgPool,
    actor: &Access,
    origin: Origin,
    issue: IssueId,
    records: Vec<NewEntry>,
) -> Result<Many> {
    let descriptions = check(&records)?;
    let mut tx = pool.begin().await?;
    let (issue, _) = issues::lock_for_change(&mut tx, actor, issue).await?;
    refuse_draft(&issue)?;
    let tracking = list_store::tracking(&mut *tx, issue.project_id).await?;
    require_tracking(&tracking)?;
    for record in &records {
        require_add(actor, issue.project_id, record.author)?;
    }
    let authors: Vec<(usize, UserId)> = records
        .iter()
        .enumerate()
        .map(|(n, record)| (n, record.author))
        .collect();
    check_authors(&mut tx, "records", &authors).await?;
    let (ids, mentions, balances) = write(
        &mut tx,
        actor.user(),
        origin,
        &issue,
        &tracking,
        &records,
        &descriptions,
    )
    .await?;
    // One record per entry: the entry is the record, the mirror writes none (TIME-034).
    let history: Vec<Record> = ids.iter().map(|id| Record::time_added(*id)).collect();
    let events: Vec<_> = ids.iter().map(|id| (*id, Change::Created)).collect();
    finish(
        pool,
        &mut tx,
        actor,
        origin,
        &[Written {
            issue: &issue,
            records: &history,
            mentions: &mentions,
        }],
        &events,
        &balances,
    )
    .await?;
    tx.commit().await?;
    batch(pool, actor, &ids).await
}

/// What logging on a locked issue leaves: the entry, the accounts its description names and
/// the opening balance made before it, if any.
pub(crate) struct Added {
    pub id: TimeEntryId,
    pub mentions: Vec<UserId>,
    pub balances: Vec<(IssueId, TimeEntryId)>,
}

/// Logs one record on the caller's transaction, the issue locked and seen (the `log` command,
/// step 2.4 plan §11): the checks and writes of [`add`], and none of its end — the caller
/// records the history, runs the automation and publishes.
pub(crate) async fn add_within(
    tx: &mut PgConnection,
    actor: &Access,
    origin: Origin,
    issue: &Issue,
    tracking: &list_store::Tracking,
    record: NewEntry,
) -> Result<Added> {
    let descriptions = check(std::slice::from_ref(&record))?;
    require_add(actor, issue.project_id, record.author)?;
    check_authors(tx, "records", &[(0, record.author)]).await?;
    let (ids, mentions, balances) = write(
        tx,
        actor.user(),
        origin,
        issue,
        tracking,
        std::slice::from_ref(&record),
        &descriptions,
    )
    .await?;
    Ok(Added {
        id: ids[0],
        mentions,
        balances,
    })
}

/// The rules that need no database, naming the record they break; answers each record's
/// description as it is stored.
fn check(records: &[NewEntry]) -> Result<Vec<Option<String>>> {
    if records.is_empty() {
        return Err(Error::field(
            "records",
            Problem::Required,
            "log at least one record",
        ));
    }
    if records.len() > rules::RECORDS_MAX {
        return Err(Error::field(
            "records",
            Problem::TooLong,
            format!("at most {} records in one request", rules::RECORDS_MAX),
        ));
    }
    // The rules that need no database name the record they break.
    let mut descriptions = Vec::with_capacity(records.len());
    for (n, record) in records.iter().enumerate() {
        rules::minutes(record.minutes)
            .map_err(|r| Error::rejected(&format!("records.{n}.minutes"), r))?;
        rules::date(record.date).map_err(|r| Error::rejected(&format!("records.{n}.date"), r))?;
        let description = rules::description(record.description.as_deref())
            .map_err(|r| Error::rejected(&format!("records.{n}.description"), r))?;
        descriptions.push(description);
        if let Some(m) = rules::repeated_attribute(&record.attributes) {
            return Err(Error::field(
                &format!("records.{n}.attributes.{m}.attribute_id"),
                Problem::Invalid,
                "one value per list",
            ));
        }
    }
    Ok(descriptions)
}

/// The writes of [`add`] and [`add_within`] on the caller's transaction: the opening balance
/// while the conversion has not reached the issue, the records, and the sum of the issue's live
/// entries in its spent field. Answers the entries, the accounts their descriptions name and
/// the balances made. `creator` is the account the write is credited to — a rule's write names
/// the triggering account, as a person's does.
async fn write(
    tx: &mut PgConnection,
    creator: UserId,
    origin: Origin,
    issue: &Issue,
    tracking: &list_store::Tracking,
    records: &[NewEntry],
    descriptions: &[Option<String>],
) -> Result<(Vec<TimeEntryId>, Vec<UserId>, Vec<(IssueId, TimeEntryId)>)> {
    let mut balances = Vec::new();
    if let Some(spent) = tracking.spent_field_id
        && tracking.setup_job_id.is_some()
    {
        balances =
            opening_balances(&mut *tx, issue.project_id, spent, &[issue.id], creator).await?;
    }
    let lists = Lists::load(&mut *tx, issue.project_id).await?;
    for (n, record) in records.iter().enumerate() {
        let _ = n;
        lists.check_type(record.r#type, &format!("records.{n}.type_id"))?;
        lists.check_attributes(&record.attributes, &format!("records.{n}.attributes"))?;
    }
    let mut ids = Vec::with_capacity(records.len());
    let mut mentions: Vec<UserId> = Vec::new();
    for (record, description) in records.iter().zip(descriptions.iter()) {
        let rendered = text::prepare(
            &mut *tx,
            description.as_deref().unwrap_or(""),
            Profile::Full,
        )
        .await?;
        let id = store::insert_entry(
            &mut *tx,
            &StoredNew {
                project: issue.project_id,
                issue: issue.id,
                author: record.author,
                creator,
                date: record.date,
                minutes: record.minutes,
                r#type: record.r#type,
                kind: rules::TimeEntryKind::Work,
                description: description.as_deref(),
                rendered: &rendered,
                origin: origin.key(),
            },
        )
        .await?;
        store::set_entry_values(&mut *tx, id, &record.attributes).await?;
        ids.push(id);
        mentions.extend(rendered.users.iter().copied());
    }
    store::resync(&mut *tx, &[issue.id]).await?;
    Ok((ids, mentions, balances))
}

/// The rules of a record that need no database, as a rule's write meets them (AUT-042): what
/// is given is checked, and the refusal reads in words a script's `catch` shows its author.
pub fn check_rule_record(
    date: Option<Date>,
    minutes: Option<i32>,
    description: Option<&str>,
) -> std::result::Result<(), String> {
    if let Some(minutes) = minutes {
        rules::minutes(minutes).map_err(|r| format!("the duration is invalid: {}", r.message))?;
    }
    if let Some(date) = date {
        rules::date(date).map_err(|r| format!("the date is invalid: {}", r.message))?;
    }
    if let Some(text) = description {
        rules::description(Some(text))
            .map_err(|r| format!("the description is invalid: {}", r.message))?;
    }
    Ok(())
}

/// What a rule's time write broke, in words its author reads in the rule log (AUT-042): each
/// invalid field with its path and message, anything else as the error says it.
pub fn words(error: &Error) -> String {
    match error {
        Error::Invalid(problems) => problems
            .iter()
            .map(|problem| format!("{}: {}", problem.path, problem.message))
            .collect::<Vec<_>>()
            .join("; "),
        other => other.to_string(),
    }
}

/// A type or a value a rule names (AUT-042): by its id, or by a name of the project's own —
/// read trimmed and folded in any script ([`names::eq_own`]) when the apply step meets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Named {
    Id(i64),
    Name(String),
}

impl Named {
    /// What a script gave: a whole positive number is an id, a non-empty text a name. `what`
    /// names the thing in the refusal.
    pub fn read(value: &serde_json::Value, what: &str) -> Result<Self, String> {
        match value {
            serde_json::Value::Number(number) => number
                .as_i64()
                .filter(|id| *id > 0)
                .map(Named::Id)
                .ok_or_else(|| format!("{what} as an id is a whole positive number")),
            serde_json::Value::String(text) => {
                let name = text.trim();
                if name.is_empty() {
                    Err(format!("{what} needs a name or an id"))
                } else {
                    Ok(Named::Name(name.to_owned()))
                }
            }
            _ => Err(format!("{what} needs a name or an id")),
        }
    }

    /// The name when the rule gave one: what a queued write shows before the apply step.
    pub fn name(&self) -> Option<&str> {
        match self {
            Named::Id(_) => None,
            Named::Name(name) => Some(name),
        }
    }
}

/// One record a rule logged (AUT-042, the plan's §12): what the script named — its type and
/// its lists by id, or by a name in any case — read at the apply step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleAdd {
    pub date: Date,
    pub minutes: i32,
    pub r#type: Option<Named>,
    pub attributes: Vec<(Named, Named)>,
    pub description: Option<String>,
}

/// What a rule changes on an entry (AUT-042): what is `Some` changes; `None` inside clears the
/// type or the description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleEdit {
    pub date: Option<Date>,
    pub minutes: Option<i32>,
    pub r#type: Option<Option<Named>>,
    pub description: Option<Option<String>>,
}

/// Logs one record for a rule (AUT-042, the plan's §12): what [`add_within`] writes, with no
/// rights check — a rule acts for the project — and none of its end. The author is an account
/// the rule named and the caller checked, or the system one; `creator` is the triggering
/// account.
pub(crate) async fn add_as_rule(
    conn: &mut PgConnection,
    creator: UserId,
    origin: Origin,
    issue: &Issue,
    tracking: &list_store::Tracking,
    author: UserId,
    record: RuleAdd,
) -> Result<Added> {
    refuse_draft(issue)?;
    require_tracking(tracking)?;
    let lists = Lists::load(conn, issue.project_id).await?;
    let r#type = lists.rule_type(record.r#type.as_ref())?;
    let attributes = lists.rule_attributes(&record.attributes)?;
    lists.check_attributes(&attributes, "attributes")?;
    let new = NewEntry {
        date: record.date,
        minutes: record.minutes,
        r#type,
        attributes,
        author,
        description: record.description,
    };
    let descriptions = check(std::slice::from_ref(&new))?;
    let (ids, mentions, balances) = write(
        conn,
        creator,
        origin,
        issue,
        tracking,
        std::slice::from_ref(&new),
        &descriptions,
    )
    .await?;
    Ok(Added {
        id: ids[0],
        mentions,
        balances,
    })
}

/// Changes an entry for a rule (AUT-042): its duration, type, description or date, the entry
/// staying on its issue. No rights check and none of the end; answers the record — `None` when
/// nothing moved — and the accounts the new description names.
pub async fn set_as_rule(
    conn: &mut PgConnection,
    issue: &Issue,
    id: i64,
    edit: RuleEdit,
) -> Result<(Option<Record>, Vec<UserId>)> {
    let RuleEdit {
        date,
        minutes,
        r#type,
        description,
    } = edit;
    refuse_draft(issue)?;
    let entry = store::lock_entry(conn, id)
        .await?
        .filter(|entry| entry.issue_id == issue.id)
        .ok_or(Error::NotFound("no such entry"))?;
    if entry.is_deleted() {
        return Err(Error::Conflict("the entry is deleted"));
    }
    let date = date.unwrap_or(entry.date);
    let minutes = minutes.unwrap_or(entry.minutes);
    // The text is chosen now that the entry is known: a new description as it is stored.
    let (description, retexted) = match description {
        Some(raw) => (
            rules::description(raw.as_deref()).map_err(|r| Error::rejected("description", r))?,
            true,
        ),
        None => (entry.description.clone(), false),
    };
    let r#type = match r#type {
        Some(None) => None,
        Some(Some(named)) => {
            let lists = Lists::load(conn, issue.project_id).await?;
            lists.rule_type(Some(&named))?
        }
        None => entry.type_id,
    };
    rules::minutes(minutes).map_err(|r| Error::rejected("minutes", r))?;
    rules::date(date).map_err(|r| Error::rejected("date", r))?;
    let held: Vec<(i64, i64)> = store::entry_values(&mut *conn, &[id])
        .await?
        .iter()
        .map(|value| (value.attribute_id, value.value_id))
        .collect();
    let record = Record::time_edited(
        id,
        TimeEdit {
            author: (entry.author_id, entry.author_id),
            date: (entry.date, date),
            minutes: (entry.minutes, minutes),
            r#type: (entry.type_id, r#type),
            attributes: (&held, &held),
            description: description != entry.description,
        },
    );
    // Nothing moved: no write, the entry keeps its version.
    let Some(record) = record else {
        return Ok((None, Vec::new()));
    };
    let rendered = if retexted {
        text::prepare(
            &mut *conn,
            description.as_deref().unwrap_or(""),
            Profile::Full,
        )
        .await?
    } else {
        entry.rendered()
    };
    store::update_entry(
        conn,
        id,
        &EntryChange {
            project: issue.project_id,
            issue: issue.id,
            author: entry.author_id,
            date,
            minutes,
            r#type,
            description: description.as_deref(),
            rendered: &rendered,
        },
    )
    .await?;
    store::resync(conn, &[issue.id]).await?;
    // Accounts the new description names and the old one did not are mentions of the change.
    let mut mentions = Vec::new();
    if description != entry.description {
        mentions.extend(
            rendered
                .users
                .iter()
                .filter(|user| !entry.mentioned_users.contains(user))
                .copied(),
        );
    }
    Ok((Some(record), mentions))
}

/// Deletes an entry for a rule (AUT-042), to a placeholder as a person's delete does. A deleted
/// entry answers `false` and nothing is written.
pub async fn remove_as_rule(
    conn: &mut PgConnection,
    by: UserId,
    issue: &Issue,
    id: i64,
) -> Result<bool> {
    let entry = store::lock_entry(conn, id)
        .await?
        .filter(|entry| entry.issue_id == issue.id)
        .ok_or(Error::NotFound("no such entry"))?;
    if entry.is_deleted() {
        return Ok(false);
    }
    refuse_draft(issue)?;
    store::mark_entry_deleted(conn, id, by).await?;
    store::resync(conn, &[issue.id]).await?;
    Ok(true)
}

/// What a rule's time write leaves on the issue (AUT-042): the entry's live event, the
/// balances the write made as silent records, and the issue's change — its history and the
/// automation over the transaction. The caller owns the transaction, the issue's lock and the
/// journal; the change speaks of the rule.
#[allow(clippy::too_many_arguments)]
pub async fn finish_rule(
    conn: &mut PgConnection,
    batch: &mut Batch,
    by: UserId,
    issue: &Issue,
    records: &[Record],
    mentions: &[UserId],
    events: &[(TimeEntryId, Change)],
    balances: &[(IssueId, TimeEntryId)],
    journal: &mut crate::automation::Journal,
) -> Result<()> {
    balance_history(conn, batch, balances, by).await?;
    for (id, change) in events {
        batch.time_entry(*id, *change);
    }
    // Nothing moved: no record, no touch, no event.
    if records.is_empty() {
        return Ok(());
    }
    issues::finish_change(
        conn,
        batch,
        issue,
        Author {
            user: by,
            origin: Origin::Rule,
            silent: false,
        },
        records,
        mentions,
        journal,
    )
    .await?;
    Ok(())
}

/// The issue of an entry and the entry, both locked for a change by someone who sees them;
/// locks go issue first, then the entry.
async fn locked(conn: &mut PgConnection, actor: &Access, id: i64) -> Result<(Issue, Entry)> {
    let issue_id = store::issue_of_entry(&mut *conn, id)
        .await?
        .ok_or(Error::NotFound("no such entry"))?;
    let (issue, _) = issues::lock_for_change(conn, actor, issue_id)
        .await
        .map_err(|error| match error {
            Error::NotFound(_) => Error::NotFound("no such entry"),
            other => other,
        })?;
    let entry = store::lock_entry(conn, id)
        .await?
        .ok_or(Error::NotFound("no such entry"))?;
    Ok((issue, entry))
}

/// Changes an entry (TIME-029, TIME-032): its author, issue, date, minutes, type, the lists it
/// carries and its description. A new author or issue also needs [`require_add`] there, and
/// the entry takes the new issue's project. Both issues end the sum of their live entries.
pub async fn update(
    pool: &PgPool,
    actor: &Access,
    origin: Origin,
    id: i64,
    change: EntryPatch,
) -> Result<One> {
    // The rules that need no database.
    if let Some(minutes) = change.minutes {
        rules::minutes(minutes).map_err(|r| Error::rejected("minutes", r))?;
    }
    if let Some(date) = change.date {
        rules::date(date).map_err(|r| Error::rejected("date", r))?;
    }
    if let Some(attributes) = &change.attributes
        && let Some(m) = rules::repeated_attribute(attributes)
    {
        return Err(Error::field(
            &format!("attributes.{m}.attribute_id"),
            Problem::Invalid,
            "one value per list",
        ));
    }
    if let Some(raw) = &change.description {
        rules::description(raw.as_deref()).map_err(|r| Error::rejected("description", r))?;
    }
    let mut tx = pool.begin().await?;
    let (issue, entry) = locked(&mut tx, actor, id).await?;
    require_change(actor, &entry)?;
    if entry.is_deleted() {
        return Err(Error::Conflict("the entry is deleted"));
    }
    if entry.version != change.version {
        return Err(Error::Conflict("the entry was changed by someone else"));
    }
    refuse_draft(&issue)?;
    // The rules ran above; the text is chosen now that the entry is known.
    let description = match &change.description {
        Some(raw) => {
            rules::description(raw.as_deref()).map_err(|r| Error::rejected("description", r))?
        }
        None => entry.description.clone(),
    };
    // The entry may move to another issue; both are locked, in the order of their ids.
    let (target, moved) = match change.issue {
        Some(other) if other != issue.id => {
            let (target, _) = issues::lock_for_change(&mut tx, actor, other).await?;
            refuse_draft(&target)?;
            (target, true)
        }
        _ => (issue.clone(), false),
    };
    let mut balances = Vec::new();
    let tracking = list_store::tracking(&mut *tx, target.project_id).await?;
    require_tracking(&tracking)?;
    if let Some(spent) = tracking.spent_field_id
        && moved
        && tracking.setup_job_id.is_some()
    {
        balances = opening_balances(
            &mut tx,
            target.project_id,
            spent,
            &[target.id],
            actor.user(),
        )
        .await?;
    }
    let author = change.author.unwrap_or(entry.author_id);
    let r#type = change.r#type.unwrap_or(entry.type_id);
    let held: Vec<(i64, i64)> = store::entry_values(&mut *tx, &[id])
        .await?
        .iter()
        .map(|value| (value.attribute_id, value.value_id))
        .collect();
    let attributes = match &change.attributes {
        Some(attributes) => attributes.clone(),
        None => held.clone(),
    };
    if author != entry.author_id {
        check_authors(&mut tx, "", &[(0, author)]).await?;
    }
    if author != entry.author_id || moved {
        require_add(actor, target.project_id, author)?;
    }
    // What the entry keeps is still offered where it was logged; what changes, or moves to
    // another project, is checked against the project it lands in.
    let rechecked = moved || change.r#type.is_some() || change.attributes.is_some();
    if rechecked {
        let lists = Lists::load(&mut tx, target.project_id).await?;
        if moved || change.r#type.is_some() {
            lists.check_type(r#type, "type_id")?;
        }
        if moved || change.attributes.is_some() {
            lists.check_attributes(&attributes, "attributes")?;
        }
    }
    let rendered = if change.description.is_some() {
        text::prepare(&mut tx, description.as_deref().unwrap_or(""), Profile::Full).await?
    } else {
        entry.rendered()
    };
    store::update_entry(
        &mut tx,
        id,
        &EntryChange {
            project: target.project_id,
            issue: target.id,
            author,
            date: change.date.unwrap_or(entry.date),
            minutes: change.minutes.unwrap_or(entry.minutes),
            r#type,
            description: description.as_deref(),
            rendered: &rendered,
        },
    )
    .await?;
    if let Some(attributes) = &change.attributes {
        store::set_entry_values(&mut tx, id, attributes).await?;
    }
    let mut touched = vec![issue.id];
    if moved {
        touched.push(target.id);
    }
    store::resync(&mut tx, &touched).await?;
    // What moved goes to the record (TIME-032). An entry that changes issue is shown from its
    // new issue's stream (TIME-034); the issue it left only gets its live event.
    let edit = TimeEdit {
        author: (entry.author_id, author),
        date: (entry.date, change.date.unwrap_or(entry.date)),
        minutes: (entry.minutes, change.minutes.unwrap_or(entry.minutes)),
        r#type: (entry.type_id, r#type),
        attributes: (&held, &attributes),
        description: description != entry.description,
    };
    let mut history: Vec<Record> = Record::time_edited(id, edit).into_iter().collect();
    if moved {
        history.push(Record::time_added(id));
    }
    // Accounts the new description names and the old one did not are mentions of the change.
    let mut mentions: Vec<UserId> = Vec::new();
    if description != entry.description {
        mentions.extend(
            rendered
                .users
                .iter()
                .filter(|u| !entry.mentioned_users.contains(u))
                .copied(),
        );
    }
    let mut left = vec![Written {
        issue: &target,
        records: &history,
        mentions: &mentions,
    }];
    if moved {
        left.push(Written {
            issue: &issue,
            records: &[],
            mentions: &[],
        });
    }
    finish(
        pool,
        &mut tx,
        actor,
        origin,
        &left,
        &[(id, Change::Updated)],
        &balances,
    )
    .await?;
    tx.commit().await?;
    get(pool, actor, id).await
}

/// Deletes an entry to a placeholder (TIME-033): its minutes leave the sums at once.
pub async fn delete(pool: &PgPool, actor: &Access, origin: Origin, id: i64) -> Result<()> {
    let mut tx = pool.begin().await?;
    let (issue, entry) = locked(&mut tx, actor, id).await?;
    require_change(actor, &entry)?;
    if !entry.is_deleted() {
        store::mark_entry_deleted(&mut tx, id, actor.user()).await?;
        store::resync(&mut tx, &[issue.id]).await?;
        finish(
            pool,
            &mut tx,
            actor,
            origin,
            &[Written {
                issue: &issue,
                records: &[Record::time_deleted(id)],
                mentions: &[],
            }],
            &[(id, Change::Updated)],
            &[],
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Restores a deleted entry (TIME-033): whoever could delete it; its minutes return to the sums.
pub async fn restore(pool: &PgPool, actor: &Access, origin: Origin, id: i64) -> Result<One> {
    let mut tx = pool.begin().await?;
    let (issue, entry) = locked(&mut tx, actor, id).await?;
    require_change(actor, &entry)?;
    if entry.is_deleted() {
        let tracking = list_store::tracking(&mut *tx, issue.project_id).await?;
        let mut balances = Vec::new();
        if let Some(spent) = tracking.spent_field_id
            && tracking.setup_job_id.is_some()
        {
            balances =
                opening_balances(&mut tx, issue.project_id, spent, &[issue.id], actor.user())
                    .await?;
        }
        store::restore_entry(&mut tx, id).await?;
        store::resync(&mut tx, &[issue.id]).await?;
        finish(
            pool,
            &mut tx,
            actor,
            origin,
            &[Written {
                issue: &issue,
                records: &[Record::time_restored(id)],
                mentions: &[],
            }],
            &[(id, Change::Updated)],
            &balances,
        )
        .await?;
    }
    tx.commit().await?;
    get(pool, actor, id).await
}

fn check_draft(records: &[DraftRecord]) -> Result<()> {
    if records.len() > rules::RECORDS_MAX {
        return Err(Error::field(
            "records",
            Problem::TooLong,
            format!("at most {} records in a draft", rules::RECORDS_MAX),
        ));
    }
    Ok(())
}

fn draft_json(records: &[DraftRecord]) -> Result<serde_json::Value> {
    serde_json::to_value(records).map_err(|e| Error::Internal(e.to_string()))
}

/// The viewer's draft of the log-time form on an issue they see; `None` when there is none.
pub async fn draft(pool: &PgPool, viewer: &Access, issue: IssueId) -> Result<Option<store::Draft>> {
    let mut conn = pool.acquire().await?;
    visible(&mut conn, viewer, issue).await?;
    Ok(store::draft(&mut *conn, viewer.user(), issue).await?)
}

/// Saves the viewer's draft on the issue, replacing the one there was.
pub async fn save_draft(
    pool: &PgPool,
    viewer: &Access,
    issue: IssueId,
    records: Vec<DraftRecord>,
) -> Result<store::Draft> {
    check_draft(&records)?;
    let mut conn = pool.acquire().await?;
    visible(&mut conn, viewer, issue).await?;
    let json = draft_json(&records)?;
    Ok(store::save_draft(&mut conn, viewer.user(), issue, &json).await?)
}

/// Replaces the records of the viewer's draft.
pub async fn replace_draft(
    pool: &PgPool,
    viewer: &Access,
    id: i64,
    records: Vec<DraftRecord>,
) -> Result<store::Draft> {
    check_draft(&records)?;
    let mut tx = pool.begin().await?;
    let mut draft = own_draft(&mut tx, viewer, id).await?;
    visible(&mut tx, viewer, draft.issue_id).await?;
    let json = draft_json(&records)?;
    store::replace_draft(&mut tx, id, &json).await?;
    tx.commit().await?;
    draft.records = json;
    Ok(draft)
}

/// Deletes the viewer's draft.
pub async fn delete_draft(pool: &PgPool, viewer: &Access, id: i64) -> Result<()> {
    let mut tx = pool.begin().await?;
    own_draft(&mut tx, viewer, id).await?;
    store::delete_draft(&mut tx, id).await?;
    tx.commit().await?;
    Ok(())
}

/// The viewer's own draft, locked; another person's is as good as absent.
async fn own_draft(conn: &mut PgConnection, viewer: &Access, id: i64) -> Result<store::Draft> {
    store::lock_draft(conn, id)
        .await?
        .filter(|draft| draft.user_id == viewer.user())
        .ok_or(Error::NotFound("no such draft"))
}

/// The opening balances of a conversion (TIME-011): a value the spent field holds on an issue
/// of `batch` that has no live entry is nobody's sum — it is a value typed by hand before the
/// project tracked time, and becomes one balance entry. While the project's `time.setup` waits
/// or runs, the writers call this too, so an entry logged before the job reaches its issue
/// does not replace the value. Answers the balances made, each with its issue.
pub(crate) async fn opening_balances(
    conn: &mut PgConnection,
    project: ProjectId,
    spent: FieldId,
    batch: &[IssueId],
    by: UserId,
) -> Result<Vec<(IssueId, TimeEntryId)>> {
    let held = store::held_in(&mut *conn, batch, spent).await?;
    if held.is_empty() {
        return Ok(Vec::new());
    }
    let live = store::with_live_entries(&mut *conn, batch).await?;
    let kept: Vec<(IssueId, i64)> = held
        .iter()
        .filter(|held| held.minutes >= 1 && !live.contains(&held.issue))
        .map(|held| (held.issue, held.minutes))
        .collect();
    if kept.is_empty() {
        return Ok(Vec::new());
    }
    let description = balance_description(&mut *conn, spent).await?;
    let rendered = text::prepare(&mut *conn, &description, Profile::Full).await?;
    let today = today(&mut *conn).await?;
    let mut made = Vec::with_capacity(kept.len());
    for (issue, minutes) in &kept {
        let id = store::insert_entry(
            &mut *conn,
            &StoredNew {
                project,
                issue: *issue,
                author: by,
                creator: by,
                date: today,
                minutes: minutes_i32(*minutes),
                r#type: None,
                kind: rules::TimeEntryKind::Balance,
                description: Some(&description),
                rendered: &rendered,
                origin: Origin::System.key(),
            },
        )
        .await?;
        made.push((*issue, id));
    }
    Ok(made)
}

fn minutes_i32(minutes: i64) -> i32 {
    i32::try_from(minutes.min(prostor_domain::duration::DURATION_MAX)).unwrap_or(i32::MAX)
}

/// What a balance entry says: the field the value came from, in the instance's language.
pub(crate) async fn balance_description(conn: &mut PgConnection, spent: FieldId) -> Result<String> {
    let language = crate::rules::instance_language(&mut *conn).await?;
    let name = prostor_store::fields::get(&mut *conn, spent)
        .await?
        .map(|field| field.name)
        .unwrap_or_default();
    Ok(match language {
        Language::Ru => format!("Перенос значения из поля „{name}“"),
        Language::En => format!("Value moved from the field “{name}”"),
    })
}

/// Today in the instance's zone (`default_time_zone`; UTC without it).
async fn today(conn: &mut PgConnection) -> Result<Date> {
    let stored = prostor_store::settings::value(&mut *conn, "default_time_zone").await?;
    let zone = stored
        .as_ref()
        .and_then(|value| value.as_str())
        .and_then(|name| jiff::tz::TimeZone::get(name).ok())
        .unwrap_or(jiff::tz::TimeZone::UTC);
    let date = jiff::Zoned::now().with_time_zone(zone).date();
    let year = i32::from(date.year());
    let month = u8::try_from(date.month()).unwrap_or(1);
    let day = u8::try_from(date.day()).unwrap_or(1);
    Ok(
        Date::from_calendar_date(year, Month::try_from(month).unwrap_or(Month::January), day)
            .unwrap_or(Date::MIN),
    )
}
