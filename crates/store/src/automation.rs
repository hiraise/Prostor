//! Automation packages (step 2.3 §3): rule sets, their modules, attach state, settings and the
//! rule log. Rules for the values: `prostor_domain::automation`. A secret setting is sealed
//! before it reaches here and is never selected back (AUT-054).

use prostor_domain::ProjectId;
use prostor_domain::UserId;
use prostor_domain::automation::builtin::{self, BuiltinSet};
use prostor_domain::automation::{ModuleKind, SettingDecl};
use serde_json::Value as Json;
use sqlx::{PgConnection, PgExecutor};
use time::OffsetDateTime;

/// A rule set row. For a built-in set the row is the identity plus local overrides; the shipped
/// definition lives in code (`builtin::ALL`).
#[derive(Debug, Clone)]
pub struct RuleSetRow {
    pub id: i64,
    pub machine_name: String,
    pub title: String,
    pub built_in: bool,
    pub auto_attach: bool,
    pub settings_decl: Json,
    /// The set's message catalogs (AUT-057's mechanism): language → key → text.
    pub messages: Json,
    pub created_by: UserId,
    pub created_at: OffsetDateTime,
    pub updated_by: UserId,
    pub updated_at: OffsetDateTime,
    pub shipped_digest: Option<String>,
}

/// A module row: exactly one rule or a helper. `text` is the shipped text (the only text of a
/// custom module); `override_text`, a built-in module's local text, wins over it (AUT-029).
#[derive(Debug, Clone)]
pub struct ModuleRow {
    pub id: i64,
    pub rule_set_id: i64,
    pub name: String,
    pub kind: String,
    pub text: String,
    pub override_text: Option<String>,
    pub updated_by: UserId,
    pub updated_at: OffsetDateTime,
}

impl ModuleRow {
    /// The text that runs: the local override when there is one, the shipped text otherwise.
    pub fn effective_text(&self) -> &str {
        self.override_text.as_deref().unwrap_or(&self.text)
    }

    pub fn kind(&self) -> Option<ModuleKind> {
        ModuleKind::parse(&self.kind)
    }
}

/// One row of a set's settings: the value, or the fact that a secret is set (never the secret).
#[derive(Debug, Clone)]
pub struct SettingRow {
    pub key: String,
    pub value: Json,
    pub has_secret: bool,
}

/// One printed line of the rule log (AUT-115).
#[derive(Debug, Clone)]
pub struct LogRow {
    pub id: i64,
    pub module_id: i64,
    /// The module the line came from, by name: what the console filters and shows.
    pub module: String,
    pub project_id: Option<ProjectId>,
    pub level: String,
    pub message: String,
    pub created_at: OffsetDateTime,
}

/// How many log lines a module keeps; the newest stay.
const LOG_KEEP: i64 = 500;

/// Every set, by title then machine name: the admin list's default order.
pub async fn list(db: impl PgExecutor<'_>) -> Result<Vec<RuleSetRow>, sqlx::Error> {
    let rows = sqlx::query_as!(
        RuleSetRow,
        r#"select id, machine_name, title, built_in, auto_attach, settings_decl, messages,
                   created_by, created_at, updated_by, updated_at, shipped_digest
            from rule_sets order by title, machine_name"#,
    )
    .fetch_all(db)
    .await?;
    Ok(rows)
}

/// The sets attached to a project, in the tab's default order (AUT-025).
pub async fn of_project(
    db: impl PgExecutor<'_>,
    project: ProjectId,
) -> Result<Vec<RuleSetRow>, sqlx::Error> {
    let rows = sqlx::query_as!(
        RuleSetRow,
        r#"select s.id, s.machine_name, s.title, s.built_in, s.auto_attach, s.settings_decl, s.messages,
                  s.created_by, s.created_at, s.updated_by, s.updated_at, s.shipped_digest
           from rule_sets s
           join rule_set_projects p on p.rule_set_id = s.id
           where p.project_id = $1 order by s.title, s.machine_name"#,
        project
    )
    .fetch_all(db)
    .await?;
    Ok(rows)
}

/// The ids of sets attached to any of these active projects: the read filter of ACC-043.
pub async fn attached_to_any(
    db: impl PgExecutor<'_>,
    projects: &[ProjectId],
) -> Result<Vec<i64>, sqlx::Error> {
    let rows = sqlx::query_scalar!(
        r#"select distinct p.rule_set_id from rule_set_projects p
           join projects pr on pr.id = p.project_id
           where p.project_id = any($1) and pr.archived_at is null"#,
        projects
    )
    .fetch_all(db)
    .await?;
    Ok(rows)
}

/// The ids of sets with at least one active attachment: the read scope of a global
/// `automation.read` holder (ACC-043).
pub async fn attached_sets(db: impl PgExecutor<'_>) -> Result<Vec<i64>, sqlx::Error> {
    let rows = sqlx::query_scalar!(
        r#"select distinct p.rule_set_id from rule_set_projects p
           join projects pr on pr.id = p.project_id
           where pr.archived_at is null"#
    )
    .fetch_all(db)
    .await?;
    Ok(rows)
}

/// The projects a set is attached to, with their state, oldest attach first.
pub async fn attachments(
    db: impl PgExecutor<'_>,
    rule_set: i64,
) -> Result<Vec<(ProjectId, bool)>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"select project_id as "project_id!", archived_at is not null as "archived!"
           from rule_set_projects p join projects pr on pr.id = p.project_id
           where p.rule_set_id = $1 order by p.attached_at, p.project_id"#,
        rule_set
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.project_id, row.archived))
        .collect())
}

pub async fn by_id(db: impl PgExecutor<'_>, id: i64) -> Result<Option<RuleSetRow>, sqlx::Error> {
    sqlx::query_as!(
        RuleSetRow,
        r#"select id, machine_name, title, built_in, auto_attach, settings_decl, messages,
                  created_by, created_at, updated_by, updated_at, shipped_digest
           from rule_sets where id = $1"#,
        id
    )
    .fetch_optional(db)
    .await
}

pub async fn by_machine_name(
    db: impl PgExecutor<'_>,
    name: &str,
) -> Result<Option<RuleSetRow>, sqlx::Error> {
    sqlx::query_as!(
        RuleSetRow,
        r#"select id, machine_name, title, built_in, auto_attach, settings_decl, messages,
                  created_by, created_at, updated_by, updated_at, shipped_digest
           from rule_sets where machine_name = $1"#,
        name
    )
    .fetch_optional(db)
    .await
}

/// Unique constraints of the table; a violation names one of these.
pub const MACHINE_NAME_KEY: &str = "rule_sets_machine_name_key";

/// A set to create. Values are already validated.
pub struct NewRuleSet<'a> {
    pub machine_name: &'a str,
    pub title: &'a str,
    pub settings_decl: &'a [SettingDecl],
    /// The message catalogs, already serialized (language → key → text).
    pub messages: Json,
    pub created_by: UserId,
}

pub async fn insert(conn: &mut PgConnection, set: &NewRuleSet<'_>) -> Result<i64, sqlx::Error> {
    let decl = serde_json::to_value(set.settings_decl).unwrap_or(Json::Array(vec![]));
    let id = sqlx::query_scalar!(
        "insert into rule_sets (machine_name, title, settings_decl, messages, created_by, updated_by)
         values ($1, $2, $3, $4, $5, $5) returning id",
        set.machine_name,
        set.title,
        decl,
        set.messages,
        set.created_by
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(id)
}

/// Changes a set's own columns; `true` when a row changed. Module texts change through
/// [`put_module`], which bumps the set's `updated_*` too.
pub async fn update(
    conn: &mut PgConnection,
    id: i64,
    title: Option<&str>,
    auto_attach: Option<bool>,
    settings_decl: Option<&[SettingDecl]>,
    messages: Option<&Json>,
    updated_by: UserId,
) -> Result<bool, sqlx::Error> {
    let decl = settings_decl.map(|decl| serde_json::to_value(decl).unwrap_or(Json::Array(vec![])));
    let done = sqlx::query!(
        "update rule_sets set
            title = coalesce($2, title),
            auto_attach = coalesce($3, auto_attach),
            settings_decl = coalesce($4, settings_decl),
            messages = coalesce($5, messages),
            updated_by = $6, updated_at = now()
         where id = $1
           and (coalesce($2, title) is distinct from title
                or coalesce($3, auto_attach) is distinct from auto_attach
                or coalesce($4, settings_decl) is distinct from settings_decl
                or coalesce($5, messages) is distinct from messages)",
        id,
        title,
        auto_attach,
        decl,
        messages,
        updated_by
    )
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

pub async fn delete(conn: &mut PgConnection, id: i64) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!("delete from rule_sets where id = $1", id)
        .execute(&mut *conn)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// Restores a built-in set to its shipped definition (AUT-029): the title, the auto-attach
/// flag, the settings declaration, the message catalogs and the digest come back as shipped;
/// modules the shipped set does not name go (their per-project states with them, by the
/// cascade), and every shipped module loses its local override. The caller has checked the
/// set is built in and holds the edit right; `updated_by` names who restored it.
#[allow(clippy::too_many_arguments)]
pub async fn restore(
    conn: &mut PgConnection,
    id: i64,
    updated_by: UserId,
    title: &str,
    auto_attach: bool,
    settings_decl: &Json,
    messages: &Json,
    digest: &str,
    shipped: &[crate::automation::builtin::BuiltinModule],
) -> Result<(), sqlx::Error> {
    let names: Vec<String> = shipped
        .iter()
        .map(|module| module.name.to_owned())
        .collect();
    sqlx::query!(
        "delete from rule_modules where rule_set_id = $1 and name <> all($2)",
        id,
        &names
    )
    .execute(&mut *conn)
    .await?;
    for module in shipped {
        sqlx::query!(
            "update rule_modules set kind = $3, text = $4, override_text = null,
                                    start_disabled = $5, updated_by = $6, updated_at = now()
             where rule_set_id = $1 and name = $2",
            id,
            module.name,
            module.kind.key(),
            module.text,
            module.start_disabled,
            updated_by
        )
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query!(
        "update rule_sets set title = $2, auto_attach = $3, settings_decl = $4, messages = $5,
                             shipped_digest = $6, updated_by = $7, updated_at = now()
         where id = $1",
        id,
        title,
        auto_attach,
        settings_decl,
        messages,
        digest,
        updated_by
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// A set's modules, by name.
pub async fn modules(
    db: impl PgExecutor<'_>,
    rule_set: i64,
) -> Result<Vec<ModuleRow>, sqlx::Error> {
    let rows = sqlx::query_as!(
        ModuleRow,
        r#"select id, rule_set_id, name, kind, text, override_text, updated_by, updated_at
           from rule_modules where rule_set_id = $1 order by name"#,
        rule_set
    )
    .fetch_all(db)
    .await?;
    Ok(rows)
}

/// Every module of several sets at once: `(set, module)` rows for the project tab.
pub async fn modules_of_sets(
    db: impl PgExecutor<'_>,
    sets: &[i64],
) -> Result<Vec<ModuleRow>, sqlx::Error> {
    let rows = sqlx::query_as!(
        ModuleRow,
        r#"select id, rule_set_id, name, kind, text, override_text, updated_by, updated_at
           from rule_modules where rule_set_id = any($1) order by rule_set_id, name"#,
        sets
    )
    .fetch_all(db)
    .await?;
    Ok(rows)
}

/// One attached, enabled on-change module of a project, as the engine runs it (§6.2).
#[derive(Debug, Clone)]
pub struct OnChangeModule {
    pub set_id: i64,
    pub set_machine_name: String,
    pub module_id: i64,
    pub module_name: String,
}

/// The project's attached, enabled on-change modules in their order: the stored position first
/// (a dense rank over on-change modules, null = the default), then set title and module name.
/// The zero-rule path is this one indexed read: nothing attached and enabled answers nothing.
pub async fn on_change_modules(
    db: impl PgExecutor<'_>,
    project: ProjectId,
) -> Result<Vec<OnChangeModule>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"select s.id as set_id, s.machine_name as set_machine_name,
                  m.id as module_id, m.name as module_name
           from rule_module_projects mp
           join rule_modules m on m.id = mp.module_id
           join rule_sets s on s.id = m.rule_set_id
           where mp.project_id = $1 and mp.enabled and m.kind = 'on-change'
           order by mp.position nulls last, s.title, s.machine_name, m.name"#,
        project
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| OnChangeModule {
            set_id: row.set_id,
            set_machine_name: row.set_machine_name,
            module_id: row.module_id,
            module_name: row.module_name,
        })
        .collect())
}

/// One attached, enabled action module of a project, as the command dialog and the action run
/// need it (§7.4): the word itself lives in the module's declaration, so the caller reads it
/// from the compiled snapshot — this is the routing, not the vocabulary.
#[derive(Debug, Clone)]
pub struct ActionModule {
    pub set_id: i64,
    pub set_machine_name: String,
    pub module_id: i64,
    pub module_name: String,
}

/// The project's attached, enabled action modules.
pub async fn action_modules(
    db: impl PgExecutor<'_>,
    project: ProjectId,
) -> Result<Vec<ActionModule>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"select s.id as set_id, s.machine_name as set_machine_name,
                  m.id as module_id, m.name as module_name
           from rule_module_projects mp
           join rule_modules m on m.id = mp.module_id
           join rule_sets s on s.id = m.rule_set_id
           where mp.project_id = $1 and mp.enabled and m.kind = 'action'
           order by s.title, s.machine_name, m.name"#,
        project
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| ActionModule {
            set_id: row.set_id,
            set_machine_name: row.set_machine_name,
            module_id: row.module_id,
            module_name: row.module_name,
        })
        .collect())
}

pub async fn module_by_name(
    db: impl PgExecutor<'_>,
    rule_set: i64,
    name: &str,
) -> Result<Option<ModuleRow>, sqlx::Error> {
    sqlx::query_as!(
        ModuleRow,
        "select id, rule_set_id, name, kind, text, override_text, updated_by, updated_at
         from rule_modules where rule_set_id = $1 and name = $2",
        rule_set,
        name
    )
    .fetch_optional(db)
    .await
}

/// The instance entities a set of requirements asked for (AUT-018): one query per kind, the
/// names matched case-insensitively on the database side. Saved searches match by name whatever
/// their owner and sharing — whose question arrives with the search domain in 2.3b; tags match
/// any owner's tag of the name (the first by id).
#[derive(Debug, Clone, Default)]
pub struct RequirementLookups {
    pub users: Vec<(i64, String)>,
    pub groups: Vec<(i64, String)>,
    pub projects: Vec<(i64, String)>,
    pub tags: Vec<(i64, String)>,
    pub searches: Vec<(i64, String)>,
    pub issues: Vec<i64>,
    /// Every link type by its direction names: few enough to match in memory.
    pub links: Vec<(i64, String, Option<String>, Option<String>)>,
}

pub async fn requirement_lookups(
    conn: &mut PgConnection,
    logins: &[String],
    names: &[String],
    issue_ids: &[i64],
) -> Result<RequirementLookups, sqlx::Error> {
    let users = sqlx::query!(
        "select id, username from users
         where deleted_at is null and lower(username) = any($1)",
        logins
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|row| (row.id, row.username))
    .collect::<Vec<_>>();
    let groups = sqlx::query!(
        "select id, name from groups where lower(name) = any($1)",
        names
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|row| (row.id, row.name))
    .collect::<Vec<_>>();
    let projects = sqlx::query!(
        "select id, name from projects
         where deleting_at is null and lower(name) = any($1)",
        names
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|row| (row.id, row.name))
    .collect::<Vec<_>>();
    let tags = sqlx::query!(
        "select id, name from tags where lower(name) = any($1) order by id",
        names
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|row| (row.id, row.name))
    .collect::<Vec<_>>();
    let searches = sqlx::query!(
        "select id, name from saved_searches
         where hidden_at is null and lower(name) = any($1)",
        names
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|row| (row.id, row.name))
    .collect::<Vec<_>>();
    let issues = sqlx::query_scalar!(
        "select id from issues where id = any($1) and deleted_at is null",
        issue_ids
    )
    .fetch_all(&mut *conn)
    .await?;
    let links = sqlx::query!(
        "select id, source_name, target_name,
                case when direction = 'undirected' then name end as \"undirected\"
         from link_types"
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|row| (row.id, row.source_name, row.target_name, row.undirected))
    .collect::<Vec<_>>();
    Ok(RequirementLookups {
        users,
        groups,
        projects,
        tags,
        searches,
        issues,
        links,
    })
}

/// Every set flagged to attach to new projects (AUT-021), with its modules: the caller checks
/// the sets compile before attaching. Ordered by title, the default order of the engine.
pub async fn auto_attach_sets(
    conn: &mut PgConnection,
) -> Result<Vec<(RuleSetRow, Vec<ModuleRow>)>, sqlx::Error> {
    let sets = sqlx::query_as!(
        RuleSetRow,
        r#"select id, machine_name, title, built_in, auto_attach, settings_decl, messages,
                  created_by, created_at, updated_by, updated_at, shipped_digest
           from rule_sets where auto_attach order by title, machine_name"#,
    )
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<i64> = sets.iter().map(|row| row.id).collect();
    let modules = modules_of_sets(&mut *conn, &ids).await?;
    Ok(sets
        .into_iter()
        .map(|row| {
            let mine = modules
                .iter()
                .filter(|module| module.rule_set_id == row.id)
                .cloned()
                .collect();
            (row, mine)
        })
        .collect())
}

/// Writes one module: a new row, or the text of an existing one — into `override_text` for a
/// built-in set (the shipped text stays for a restore, AUT-029), into `text` otherwise.
/// Absent modules of a set attached somewhere are enabled by their attach rows already present.
pub async fn put_module(
    conn: &mut PgConnection,
    rule_set: i64,
    built_in: bool,
    name: &str,
    kind: ModuleKind,
    text: &str,
    updated_by: UserId,
) -> Result<i64, sqlx::Error> {
    let id = sqlx::query_scalar!(
        "insert into rule_modules (rule_set_id, name, kind, text, override_text, updated_by)
         values ($1, $2, $3, $4, case when $5 then $4 else null end, $6)
         on conflict (rule_set_id, name) do update set
            kind = excluded.kind,
            text = case when $5 then rule_modules.text else excluded.text end,
            override_text = case when $5 then excluded.text
                                 else rule_modules.override_text end,
            updated_by = excluded.updated_by, updated_at = now()
         returning id",
        rule_set,
        name,
        kind.key(),
        text,
        built_in,
        updated_by
    )
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query!(
        "update rule_sets set updated_by = $2, updated_at = now() where id = $1",
        rule_set,
        updated_by
    )
    .execute(&mut *conn)
    .await?;
    Ok(id)
}

/// Unique constraints of the table; a violation names one of these.
pub const MODULE_NAME_KEY: &str = "rule_modules_rule_set_id_name_key";

pub async fn delete_module(
    conn: &mut PgConnection,
    rule_set: i64,
    name: &str,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "delete from rule_modules where rule_set_id = $1 and name = $2",
        rule_set,
        name
    )
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Whether the set holds a rule (not only helpers): only such a set can attach (AUT-001).
pub async fn has_rule(db: impl PgExecutor<'_>, rule_set: i64) -> Result<bool, sqlx::Error> {
    let found = sqlx::query_scalar!(
        r#"select exists(
               select 1 from rule_modules where rule_set_id = $1 and kind <> 'helper'
           ) as "exists!""#,
        rule_set
    )
    .fetch_one(db)
    .await?;
    Ok(found)
}

/// Attaches a set to a project and enables all its modules there (AUT-020). Attaching again
/// changes nothing: per-rule toggles stay as they are.
pub async fn attach(
    conn: &mut PgConnection,
    rule_set: i64,
    project: ProjectId,
    attached_by: UserId,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "insert into rule_set_projects (rule_set_id, project_id, attached_by)
         values ($1, $2, $3) on conflict do nothing",
        rule_set,
        project,
        attached_by
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "insert into rule_module_projects (project_id, module_id, enabled)
         select $2, id, not start_disabled from rule_modules where rule_set_id = $1
         on conflict do nothing",
        rule_set,
        project
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Detaches a set from a project: the attach row and the per-module state of that project go.
pub async fn detach(
    conn: &mut PgConnection,
    rule_set: i64,
    project: ProjectId,
) -> Result<bool, sqlx::Error> {
    sqlx::query!(
        "delete from rule_module_projects where project_id = $2
           and module_id in (select id from rule_modules where rule_set_id = $1)",
        rule_set,
        project
    )
    .execute(&mut *conn)
    .await?;
    let done = sqlx::query!(
        "delete from rule_set_projects where rule_set_id = $1 and project_id = $2",
        rule_set,
        project
    )
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// The per-project state of one module.
#[derive(Debug, Clone, Copy)]
pub struct ModuleState {
    pub module_id: i64,
    pub enabled: bool,
    pub position: Option<i32>,
}

/// The states of a project's modules of the given sets.
pub async fn module_states(
    db: impl PgExecutor<'_>,
    project: ProjectId,
    sets: &[i64],
) -> Result<Vec<ModuleState>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"select m.id as "module_id!", mp.enabled as "enabled!", mp.position
           from rule_module_projects mp
           join rule_modules m on m.id = mp.module_id
           where mp.project_id = $1 and m.rule_set_id = any($2)"#,
        project,
        sets
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| ModuleState {
            module_id: row.module_id,
            enabled: row.enabled,
            position: row.position,
        })
        .collect())
}

/// Turns one module on or off for a project (AUT-020); `true` when the row changed.
pub async fn set_enabled(
    conn: &mut PgConnection,
    project: ProjectId,
    module_id: i64,
    enabled: bool,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query!(
        "update rule_module_projects set enabled = $3
         where project_id = $1 and module_id = $2 and enabled <> $3",
        project,
        module_id,
        enabled
    )
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Stores the on-change order of one set in one project (AUT-026): a dense rank over the given
/// module ids, in order; every other module of the set falls back to the default (null).
pub async fn order_modules(
    conn: &mut PgConnection,
    project: ProjectId,
    ordered: &[(i64, i32)],
) -> Result<(), sqlx::Error> {
    for (module_id, position) in ordered {
        sqlx::query!(
            "update rule_module_projects set position = $3
             where project_id = $1 and module_id = $2",
            project,
            module_id,
            position
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// A setting as stored: a plain value, or a sealed secret (the ciphertext only, AUT-054).
pub enum SettingValue {
    Plain(Json),
    Secret(Vec<u8>),
}

/// Writes one setting of one scope, replacing what was there.
pub async fn put_setting(
    conn: &mut PgConnection,
    rule_set: i64,
    project: Option<ProjectId>,
    key: &str,
    value: &SettingValue,
) -> Result<(), sqlx::Error> {
    let (plain, secret) = match value {
        SettingValue::Plain(value) => (Some(value), None),
        SettingValue::Secret(sealed) => (None, Some(sealed)),
    };
    let plain = plain.unwrap_or(&Json::Null);
    match project {
        Some(project) => {
            sqlx::query!(
                "insert into rule_settings (rule_set_id, project_id, key, value, secret_text)
                 values ($1, $2, $3, $4, $5)
                 on conflict (rule_set_id, project_id, key) where project_id is not null
                 do update set value = excluded.value, secret_text = excluded.secret_text",
                rule_set,
                project,
                key,
                plain,
                secret
            )
        }
        None => {
            sqlx::query!(
                "insert into rule_settings (rule_set_id, project_id, key, value, secret_text)
                 values ($1, null, $2, $3, $4)
                 on conflict (rule_set_id, key) where project_id is null
                 do update set value = excluded.value, secret_text = excluded.secret_text",
                rule_set,
                key,
                plain,
                secret
            )
        }
    }
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// A scope's settings: values and the fact that a secret is set, never the secret itself.
pub async fn settings(
    db: impl PgExecutor<'_>,
    rule_set: i64,
    project: Option<ProjectId>,
) -> Result<Vec<SettingRow>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"select key, value, secret_text is not null as "has_secret!"
           from rule_settings
           where rule_set_id = $1 and project_id is not distinct from $2 order by key"#,
        rule_set,
        project
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| SettingRow {
            key: row.key,
            value: row.value,
            has_secret: row.has_secret,
        })
        .collect())
}

/// The rule log of a set, newest first, after `cursor` when given.
pub async fn log(
    db: impl PgExecutor<'_>,
    rule_set: i64,
    cursor: Option<i64>,
    limit: i64,
) -> Result<Vec<LogRow>, sqlx::Error> {
    log_where(db, rule_set, None, None, cursor, limit).await
}

/// The rule log of a set, newest first, after `cursor` when given — every line, only one
/// module's (`module`, by name) or only one level's: the console's filters (AUT-115). A
/// module's lines go through the set's unique `(rule_set_id, name)` and the module's own
/// `(module_id, id desc)` index.
pub async fn log_where(
    db: impl PgExecutor<'_>,
    rule_set: i64,
    module: Option<&str>,
    level: Option<&str>,
    cursor: Option<i64>,
    limit: i64,
) -> Result<Vec<LogRow>, sqlx::Error> {
    sqlx::query_as!(
        LogRow,
        r#"select l.id, l.module_id, m.name as "module", l.project_id, l.level, l.message,
                  l.created_at
           from rule_log l
           join rule_modules m on m.id = l.module_id
           where l.rule_set_id = $1 and m.rule_set_id = $1
             and ($2::text is null or m.name = $2)
             and ($3::text is null or l.level = $3)
             and ($4::bigint is null or l.id < $4)
           order by l.id desc limit $5"#,
        rule_set,
        module,
        level,
        cursor,
        limit
    )
    .fetch_all(db)
    .await
}

/// A setting of both scopes with its sealed secret, for the run-time host only (AUT-054):
/// values cross to the script, a secret never does — the host unseals and injects it into
/// HTTP calls. The project scope wins over the global one.
#[derive(Debug, Clone)]
pub struct SettingFull {
    pub key: String,
    pub value: Json,
    /// The sealed secret with the scope it was sealed under, so it opens with the same name.
    pub sealed: Option<(Option<ProjectId>, Vec<u8>)>,
}

/// Both scopes of a set's settings for one project, the project scope winning: what an
/// execution resolves its settings and secrets from.
pub async fn settings_all(
    conn: &mut PgConnection,
    rule_set: i64,
    project: ProjectId,
) -> Result<Vec<SettingFull>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"select key, value as "value!: Json",
                  secret_text as "sealed!: Option<Vec<u8>>", project_id as "scope!: Option<ProjectId>"
           from rule_settings
           where rule_set_id = $1 and (project_id is null or project_id = $2)
           order by (project_id is null) desc, key"#,
        rule_set,
        project
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut merged: Vec<SettingFull> = Vec::with_capacity(rows.len());
    for row in rows {
        // The global scope arrives first (the order clause), so the project row with the
        // same key replaces it: the project scope wins.
        let full = SettingFull {
            key: row.key,
            value: row.value,
            sealed: row.sealed.map(|sealed| (row.scope, sealed)),
        };
        match merged.iter_mut().find(|kept| kept.key == full.key) {
            Some(kept) => *kept = full,
            None => merged.push(full),
        }
    }
    Ok(merged)
}

/// Adds a line to the rule log and trims the module to the newest `LOG_KEEP` lines.
pub async fn append_log(
    conn: &mut PgConnection,
    rule_set: i64,
    module_id: i64,
    project: Option<ProjectId>,
    level: &str,
    message: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "insert into rule_log (rule_set_id, module_id, project_id, level, message)
         values ($1, $2, $3, $4, $5)",
        rule_set,
        module_id,
        project,
        level,
        message
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "delete from rule_log
         where module_id = $1 and id not in (
             select id from rule_log where module_id = $1 order by id desc limit $2)",
        module_id,
        LOG_KEEP
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Clears a set's rule log; how many lines went.
pub async fn clear_log(conn: &mut PgConnection, rule_set: i64) -> Result<u64, sqlx::Error> {
    let done = sqlx::query!("delete from rule_log where rule_set_id = $1", rule_set)
        .execute(&mut *conn)
        .await?;
    Ok(done.rows_affected())
}

/// Seeds the shipped sets (AUT-029): a missing set is created; an upgrade rewrites the title,
/// the digest and the module texts only of a set still equal to its shipped digest — a locally
/// modified set keeps every row and its old digest, so the «изменён» badge survives the upgrade.
/// The auto-attach flag is an owner's choice and is never undone here.
pub async fn seed_builtins(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    for set in builtin::ALL {
        let digest = set.digest();
        let existing = by_machine_name(&mut *conn, set.machine_name).await?;
        let id = match existing {
            Some(row) => {
                let stored = modules(&mut *conn, row.id).await?;
                let effective: Vec<_> = stored
                    .iter()
                    .filter_map(|module| {
                        Some((
                            module.name.clone(),
                            module.kind()?,
                            module.effective_text().to_owned(),
                        ))
                    })
                    .collect();
                let settings: Vec<SettingDecl> =
                    serde_json::from_value(row.settings_decl.clone()).unwrap_or_default();
                let catalogs: Vec<(String, Vec<(String, String)>)> =
                    builtin::catalogs_from_json(&row.messages);
                let now = builtin::effective_digest(
                    &row.machine_name,
                    &row.title,
                    row.auto_attach,
                    &effective,
                    &settings,
                    &catalogs,
                );
                if now == digest {
                    // Still as shipped: the upgrade rewrites the definition and the digest.
                    let decl = serde_json::to_value(set.settings).unwrap_or(Json::Array(vec![]));
                    let messages = set.catalog_json();
                    sqlx::query!(
                        "update rule_sets set title = $2, settings_decl = $3, messages = $4,
                                            shipped_digest = $5
                         where id = $1",
                        row.id,
                        set.title,
                        decl,
                        messages,
                        digest
                    )
                    .execute(&mut *conn)
                    .await?;
                }
                row.id
            }
            None => insert_builtin(conn, set, &digest).await?,
        };
        // Modules: brand-new ones arrive with their shipped text even in a modified set; the
        // shipped text of an existing module is rewritten only where no override stands. The
        // start-disabled flag follows the shipped definition either way: no one edits it, and
        // only new attaches read it.
        for module in set.modules {
            sqlx::query!(
                "insert into rule_modules
                     (rule_set_id, name, kind, text, override_text, start_disabled, updated_by)
                 values ($1, $2, $3, $4, null, $5,
                         (select id from users where builtin = 'automation' limit 1))
                 on conflict (rule_set_id, name) do update set
                    kind = excluded.kind,
                    text = case when rule_modules.override_text is null
                                then excluded.text else rule_modules.text end,
                    start_disabled = excluded.start_disabled",
                id,
                module.name,
                module.kind.key(),
                module.text,
                module.start_disabled
            )
            .execute(&mut *conn)
            .await?;
        }
    }
    Ok(())
}

async fn insert_builtin(
    conn: &mut PgConnection,
    set: &BuiltinSet,
    digest: &str,
) -> Result<i64, sqlx::Error> {
    let decl = serde_json::to_value(set.settings).unwrap_or(Json::Array(vec![]));
    let messages = set.catalog_json();
    let id = sqlx::query_scalar!(
        "insert into rule_sets (machine_name, title, built_in, auto_attach, settings_decl,
                                messages, created_by, updated_by, shipped_digest)
         values ($1, $2, true, $3, $4, $5,
                 (select id from users where builtin = 'automation' limit 1),
                 (select id from users where builtin = 'automation' limit 1), $6)
         returning id",
        set.machine_name,
        set.title,
        set.auto_attach,
        decl,
        messages,
        digest
    )
    .fetch_one(&mut *conn)
    .await?;
    for module in set.modules {
        sqlx::query!(
            "insert into rule_modules
                 (rule_set_id, name, kind, text, override_text, start_disabled, updated_by)
             values ($1, $2, $3, $4, null, $5,
                     (select id from users where builtin = 'automation' limit 1))
             on conflict (rule_set_id, name) do nothing",
            id,
            module.name,
            module.kind.key(),
            module.text,
            module.start_disabled
        )
        .execute(&mut *conn)
        .await?;
    }
    // Every module in every project the set is attached to, in its shipped start state: an
    // import may arrive attached.
    sqlx::query!(
        "insert into rule_module_projects (project_id, module_id, enabled)
         select p.project_id, m.id, not m.start_disabled
         from rule_set_projects p cross join rule_modules m
         where p.rule_set_id = $1 and m.rule_set_id = $1
         on conflict do nothing",
        id
    )
    .execute(&mut *conn)
    .await?;
    Ok(id)
}

// --- scheduled runs (AUT-005, step 2.3 §7.2) ---

/// One attached, enabled scheduled module of a project, as the scheduler runs it (§7.2).
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledModule {
    pub set_id: i64,
    pub set_machine_name: String,
    pub module_id: i64,
    pub module_name: String,
}

/// The states of a scheduled run's row: never ran, its job is queued or running, the last run
/// ended well or badly, was stopped, or the schedule itself does not work.
pub mod scheduled_state {
    pub const IDLE: &str = "idle";
    pub const RUNNING: &str = "running";
    pub const OK: &str = "ok";
    pub const FAILED: &str = "failed";
    pub const STOPPED: &str = "stopped";
    pub const INVALID: &str = "invalid";
}

/// The scheduled module of this project, when it is still attached and enabled there.
pub async fn scheduled_module(
    db: impl PgExecutor<'_>,
    module: i64,
    project: ProjectId,
) -> Result<Option<ScheduledModule>, sqlx::Error> {
    sqlx::query_as!(
        ScheduledModule,
        r#"select s.id as set_id, s.machine_name as set_machine_name,
                  m.id as module_id, m.name as module_name
           from rule_module_projects mp
           join rule_modules m on m.id = mp.module_id
           join rule_sets s on s.id = m.rule_set_id
           where mp.module_id = $1 and mp.project_id = $2 and mp.enabled
             and m.kind = 'on-schedule'"#,
        module,
        project
    )
    .fetch_optional(db)
    .await
}

/// A scheduled run's row: when the next run is due and how the last one ended.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledRun {
    pub module_id: i64,
    pub project_id: ProjectId,
    pub next_run_at: OffsetDateTime,
    pub last_run_at: Option<OffsetDateTime>,
    pub last_state: String,
}

pub async fn scheduled_run(
    db: impl PgExecutor<'_>,
    module: i64,
    project: ProjectId,
) -> Result<Option<ScheduledRun>, sqlx::Error> {
    sqlx::query_as!(
        ScheduledRun,
        "select module_id, project_id, next_run_at, last_run_at, last_state from scheduled_runs \
         where module_id = $1 and project_id = $2",
        module,
        project
    )
    .fetch_optional(db)
    .await
}

/// A pair of module and project with what the scheduler needs to read its schedule.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledPair {
    pub set_id: i64,
    pub set_machine_name: String,
    pub module_id: i64,
    pub module_name: String,
    pub project_id: ProjectId,
}

/// The attached, enabled scheduled modules of active projects that have no row yet.
pub async fn unscheduled(db: impl PgExecutor<'_>) -> Result<Vec<ScheduledPair>, sqlx::Error> {
    sqlx::query_as!(
        ScheduledPair,
        r#"select s.id as set_id, s.machine_name as set_machine_name,
                  m.id as module_id, m.name as module_name, mp.project_id
           from rule_module_projects mp
           join rule_modules m on m.id = mp.module_id
           join rule_sets s on s.id = m.rule_set_id
           join projects p on p.id = mp.project_id
           where mp.enabled and m.kind = 'on-schedule' and p.archived_at is null
             and not exists (
                 select 1 from scheduled_runs r
                 where r.module_id = m.id and r.project_id = mp.project_id)"#,
    )
    .fetch_all(db)
    .await
}

/// A row whose time has come.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledDue {
    pub pair: ScheduledPair,
    pub next_run_at: OffsetDateTime,
    pub last_state: String,
}

/// The rows whose time has come, oldest first, locked for the step that reads them — another
/// node's step skips a locked row. Call it after [`prune_scheduled`], in the same transaction.
pub async fn scheduled_due(
    conn: &mut PgConnection,
    now: OffsetDateTime,
    limit: i64,
) -> Result<Vec<ScheduledDue>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"select m.rule_set_id as set_id, s.machine_name as set_machine_name,
                  r.module_id, m.name as module_name, r.project_id,
                  r.next_run_at, r.last_state
           from scheduled_runs r
           join rule_modules m on m.id = r.module_id
           join rule_sets s on s.id = m.rule_set_id
           where r.next_run_at <= $1
           order by r.next_run_at
           limit $2
           for update of r skip locked"#,
        now,
        limit
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| ScheduledDue {
            pair: ScheduledPair {
                set_id: row.set_id,
                set_machine_name: row.set_machine_name,
                module_id: row.module_id,
                module_name: row.module_name,
                project_id: row.project_id,
            },
            next_run_at: row.next_run_at,
            last_state: row.last_state,
        })
        .collect())
}

/// Drops the rows of pairs that are no longer attached, enabled, scheduled or in an active
/// project. Answers how many went.
pub async fn prune_scheduled(conn: &mut PgConnection) -> Result<u64, sqlx::Error> {
    let gone = sqlx::query!(
        r#"delete from scheduled_runs r
           where not exists (
               select 1 from rule_module_projects mp
               join rule_modules m on m.id = mp.module_id
               join projects p on p.id = mp.project_id
               where mp.module_id = r.module_id and mp.project_id = r.project_id
                 and mp.enabled and m.kind = 'on-schedule' and p.archived_at is null)"#,
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok(gone)
}

/// Starts the row of a pair at its next time.
pub async fn insert_scheduled(
    conn: &mut PgConnection,
    module: i64,
    project: ProjectId,
    next_run_at: OffsetDateTime,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "insert into scheduled_runs (module_id, project_id, next_run_at) values ($1, $2, $3) \
         on conflict do nothing",
        module,
        project,
        next_run_at
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Moves a row on to its next time, only while it still holds the time the step read.
pub async fn advance_scheduled(
    conn: &mut PgConnection,
    module: i64,
    project: ProjectId,
    was: OffsetDateTime,
    next_run_at: OffsetDateTime,
) -> Result<bool, sqlx::Error> {
    let moved = sqlx::query!(
        "update scheduled_runs set next_run_at = $4 \
         where module_id = $1 and project_id = $2 and next_run_at = $3",
        module,
        project,
        was,
        next_run_at
    )
    .execute(conn)
    .await?
    .rows_affected();
    Ok(moved > 0)
}

/// Notes the state of a pair's run: queued or running, stopped, or a schedule that does not work.
pub async fn set_scheduled_state(
    db: impl PgExecutor<'_>,
    module: i64,
    project: ProjectId,
    state: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "update scheduled_runs set last_state = $3 where module_id = $1 and project_id = $2",
        module,
        project,
        state
    )
    .execute(db)
    .await?;
    Ok(())
}

/// The end of a run: when it ended and how.
pub async fn finish_scheduled(
    db: impl PgExecutor<'_>,
    module: i64,
    project: ProjectId,
    state: &str,
    at: OffsetDateTime,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "update scheduled_runs set last_run_at = $4, last_state = $3 \
         where module_id = $1 and project_id = $2",
        module,
        project,
        state,
        at
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Drops the row of a pair whose job found nothing to run.
pub async fn forget_scheduled(
    conn: &mut PgConnection,
    module: i64,
    project: ProjectId,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "delete from scheduled_runs where module_id = $1 and project_id = $2",
        module,
        project
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// One attached, enabled state-machine module of a project, as the write path governs fields
/// with it (§7.3).
#[derive(Debug, Clone)]
pub struct MachineModule {
    pub set_id: i64,
    pub set_machine_name: String,
    pub module_id: i64,
    pub module_name: String,
}

/// The project's attached, enabled state-machine modules: the machines whose declared field
/// names the values write path governs. One indexed read, the same shape as
/// [`on_change_modules`].
pub async fn machine_modules(
    db: impl PgExecutor<'_>,
    project: ProjectId,
) -> Result<Vec<MachineModule>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"select s.id as set_id, s.machine_name as set_machine_name,
                  m.id as module_id, m.name as module_name
           from rule_module_projects mp
           join rule_modules m on m.id = mp.module_id
           join rule_sets s on s.id = m.rule_set_id
           where mp.project_id = $1 and mp.enabled and m.kind = 'state-machine'
           order by s.title, s.machine_name, m.name"#,
        project
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| MachineModule {
            set_id: row.set_id,
            set_machine_name: row.set_machine_name,
            module_id: row.module_id,
            module_name: row.module_name,
        })
        .collect())
}

/// One due timer with the module and set it belongs to (§7.3, AUT-011).
#[derive(Debug, Clone)]
pub struct TimerDue {
    pub id: i64,
    pub set_id: i64,
    pub set_machine_name: String,
    pub module_id: i64,
    pub module_name: String,
    pub project_id: ProjectId,
    pub issue_id: i64,
    pub transition: String,
    pub fire_at: OffsetDateTime,
}

/// The timers whose time has come, with their machines still attached and enabled. Locked with
/// `skip locked`, so several nodes divide them.
pub async fn timers_due(
    conn: &mut PgConnection,
    now: OffsetDateTime,
    limit: i64,
) -> Result<Vec<TimerDue>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"select t.id, m.rule_set_id as set_id, s.machine_name as set_machine_name,
                  t.module_id, m.name as module_name, t.project_id, t.issue_id,
                  t.transition, t.fire_at
           from rule_timers t
           join rule_modules m on m.id = t.module_id
           join rule_sets s on s.id = m.rule_set_id
           where t.fire_at <= $1
           order by t.fire_at
           limit $2
           for update of t skip locked"#,
        now,
        limit
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| TimerDue {
            id: row.id,
            set_id: row.set_id,
            set_machine_name: row.set_machine_name,
            module_id: row.module_id,
            module_name: row.module_name,
            project_id: row.project_id,
            issue_id: row.issue_id,
            transition: row.transition,
            fire_at: row.fire_at,
        })
        .collect())
}

/// Drops the timers of machines no longer attached and enabled in their project. The ticker's
/// sweep, the same rule [`prune_scheduled`] keeps.
pub async fn prune_timers(conn: &mut PgConnection) -> Result<u64, sqlx::Error> {
    let gone = sqlx::query!(
        r#"delete from rule_timers t
           where not exists (
               select 1 from rule_module_projects mp
               join rule_modules m on m.id = mp.module_id
               where mp.module_id = t.module_id and mp.project_id = t.project_id
                 and mp.enabled and m.kind = 'state-machine')"#,
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok(gone)
}

/// Starts or restarts a timer (AUT-011: entering the source state restarts it — the row is the
/// transition's, one per module, issue and transition).
pub async fn arm_timer(
    conn: impl PgExecutor<'_>,
    module: i64,
    project: ProjectId,
    issue: i64,
    transition: &str,
    fire_at: OffsetDateTime,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "insert into rule_timers (module_id, project_id, issue_id, transition, fire_at) \
         values ($1, $2, $3, $4, $5) \
         on conflict (module_id, issue_id, transition) do update set fire_at = $5, \
         project_id = $2",
        module,
        project,
        issue,
        transition,
        fire_at
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Cancels the named timers of one issue and module — the transitions that waited in the state
/// the issue just left.
pub async fn cancel_timers(
    conn: impl PgExecutor<'_>,
    module: i64,
    issue: i64,
    transitions: &[String],
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "delete from rule_timers where module_id = $1 and issue_id = $2 and transition = any($3)",
        module,
        issue,
        transitions
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// One timer by id, with its module and set.
pub async fn timer_of(conn: impl PgExecutor<'_>, id: i64) -> Result<Option<TimerDue>, sqlx::Error> {
    let found = sqlx::query!(
        r#"select t.id, m.rule_set_id as set_id, s.machine_name as set_machine_name,
                  t.module_id, m.name as module_name, t.project_id, t.issue_id,
                  t.transition, t.fire_at
           from rule_timers t
           join rule_modules m on m.id = t.module_id
           join rule_sets s on s.id = m.rule_set_id
           where t.id = $1"#,
        id
    )
    .fetch_optional(conn)
    .await?;
    Ok(found.map(|row| TimerDue {
        id: row.id,
        set_id: row.set_id,
        set_machine_name: row.set_machine_name,
        module_id: row.module_id,
        module_name: row.module_name,
        project_id: row.project_id,
        issue_id: row.issue_id,
        transition: row.transition,
        fire_at: row.fire_at,
    }))
}

/// Drops one timer — the job owns the firing from here on.
pub async fn delete_timer(conn: impl PgExecutor<'_>, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query!("delete from rule_timers where id = $1", id)
        .execute(conn)
        .await?;
    Ok(())
}
