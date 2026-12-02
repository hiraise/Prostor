//! Automation packages (step 2.3 §5.1): the rule-set CRUD, modules, attach state, settings and
//! the rule log over HTTP, with the ACC-043 rights: read in any active attached project, update
//! in every active attached project (`system.write` for a set attached nowhere), attach/detach/
//! toggle/order on `project.update`, the auto-attach flag on `system.write`. Import and export
//! move one zip = one set (AUT-030). The engine that runs the rules arrives in 2.3a-3; edits take
//! effect at once because nothing is cached yet. The engine that runs the rules (2.3a-3) lives
//! beside this file: [`engine`] over the [`journal`] the transaction's finish points feed.

pub mod action;
mod engine;
pub mod http;
mod journal;
pub(crate) mod machines;
mod needs;
mod schedule;
mod timers;
mod traces;
pub mod webhooks;

pub use engine::{MAX_EXECUTIONS, MAX_PASSES, run};
pub use journal::Journal;
pub use schedule::run as run_scheduled;
pub use schedule::{ScheduleRun, TICK, next_after, tick, ticker};
pub use timers::TimerFire;
pub use timers::run as run_timer;
pub use traces::Traces;
pub use webhooks::{TOKEN_HEADER, WebhookDelivery, WebhookQueued, WebhookToken, deliver};

/// Where the rule-added files live (§4.3): the same store the uploads write to, registered once
/// at startup so the engine's apply step can put bytes without threading the store through every
/// writer's signature. Reads of file content answer `None` where it is not registered.
static FILE_STORE: std::sync::OnceLock<prostor_files::FileStore> = std::sync::OnceLock::new();

/// The instance's secret key, registered at startup so rule executions can open sealed secret
/// settings (AUT-054). Without one, a secret setting answers nothing at run time.
static SECRET_KEY: std::sync::OnceLock<prostor_domain::secret::Key> = std::sync::OnceLock::new();

/// Registers the instance's secret key for rule executions (AUT-054).
pub fn set_secret_key(key: prostor_domain::secret::Key) {
    let _ = SECRET_KEY.set(key);
}

/// The registered secret key, when the instance keeps one.
pub(super) fn secret_key() -> Option<&'static prostor_domain::secret::Key> {
    SECRET_KEY.get()
}

/// The name a setting's secret is sealed under (AUT-054): the same at seal and open time.
pub(super) fn setting_name(set: i64, project: Option<ProjectId>, key: &str) -> String {
    match project {
        Some(project) => format!("rule_setting:{set}:{project}:{key}"),
        None => format!("rule_setting:{set}:{key}"),
    }
}

/// Registers the file store for automation. The first registration stands: the server sets it
/// before it serves, tests before they attach.
pub fn set_file_store(store: prostor_files::FileStore) {
    let _ = FILE_STORE.set(store);
}

/// The engine's view of the file store, when one is registered.
pub(super) fn file_store() -> Option<&'static prostor_files::FileStore> {
    FILE_STORE.get()
}

use prostor_domain::Actor;
use prostor_domain::ProjectId;
use prostor_domain::UserId;
use prostor_domain::access::Access;
use prostor_domain::access::Scope;
use prostor_domain::access::permission::Permission;
use prostor_domain::access::role::PredefinedRole;
use prostor_domain::automation::{
    self, MAX_ARCHIVE, MAX_MODULES, ModuleKind, SettingDecl, machine_name, module_text,
    title as title_of,
};
use prostor_domain::secret::Key as SecretKey;
use prostor_script::{self as script, Host as ScriptHost, Level as LogLevel};
use prostor_store::PgPool;
use prostor_store::access::{self as assignments, Holder};
use prostor_store::audit;
use prostor_store::automation as store;
use prostor_store::projects;
use prostor_store::projects::Project;
use prostor_store::roles;
use prostor_store::users;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};
use sqlx::PgConnection;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use prostor_domain::automation::requirements::{FieldReq, Requirements, Unmet as Need};
use prostor_domain::links as domain_links;
use prostor_domain::rank;
use prostor_store::fields as store_fields;
use prostor_store::links as store_links;
use prostor_store::value_sets;

use crate::Error;
use crate::fields::{NewFieldInput, SetSource};
use crate::projects::{require_active, visible};

/// A page of the rule log holds at most this many lines.
pub const LOG_PAGE: i64 = 100;

/// How long a save-time compilation may run: far under the engine's per-execution limit, since
/// it happens inside the save's transaction (§4's 3 minutes is the rule execution's line).
const COMPILE_EXECUTION: Duration = Duration::from_secs(10);

/// One compiled set version (§4: compiled modules are cached per set version; saving anything
/// of the set changes the digest and recompiles, so importers see a helper's new text at once,
/// AUT-013). The command words for the instance-wide uniqueness check (AUT-014) are read from
/// the cached outcome's declarations.
struct CompiledVersion {
    digest: u64,
    outcome: Arc<script::Outcome>,
}

/// The compile cache: set id → its current version. Sets are few and their texts change rarely,
/// so every read and every uniqueness check reuses the snapshot until the set is saved again.
static COMPILED: OnceLock<Mutex<HashMap<i64, CompiledVersion>>> = OnceLock::new();

fn compiled_cache() -> &'static Mutex<HashMap<i64, CompiledVersion>> {
    COMPILED.get_or_init(|| Mutex::new(HashMap::new()))
}

/// What a set's modules are as one package: the effective texts (an override stands over the
/// shipped one, AUT-029).
fn package_of(modules: &[store::ModuleRow]) -> script::Package {
    script::Package {
        modules: modules
            .iter()
            .map(|module| script::SourceModule {
                name: module.name.clone(),
                kind: module.kind().unwrap_or(ModuleKind::Helper),
                text: module.effective_text().to_owned(),
            })
            .collect(),
    }
}

/// The version stamp of a set: its modules' names, kinds and effective texts. Any save changes
/// it, so a cached snapshot can never stand over changed texts.
fn digest_of(modules: &[store::ModuleRow]) -> u64 {
    use std::hash::Hash;
    use std::hash::Hasher;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut sorted: Vec<&store::ModuleRow> = modules.iter().collect();
    sorted.sort_by(|one, other| one.name.cmp(&other.name));
    for module in sorted {
        module.name.hash(&mut hasher);
        module.kind.hash(&mut hasher);
        module.effective_text().hash(&mut hasher);
    }
    hasher.finish()
}

/// The command words a compiled set declares (word → module), whatever else is wrong with it.
fn commands_of(outcome: &script::Outcome) -> BTreeMap<String, String> {
    outcome
        .declarations
        .iter()
        .filter_map(|(module, declaration)| {
            declaration
                .command
                .clone()
                .map(|word| (word, module.clone()))
        })
        .collect()
}

/// The set's current compile, from the cache when the version stands, freshly compiled
/// otherwise. Console lines of a read-side compile go nowhere (a save's compile is the one a
/// script's author sees, through [`compile_saving`]).
fn compile_of(set: i64, modules: &[store::ModuleRow]) -> Arc<script::Outcome> {
    let digest = digest_of(modules);
    if let Ok(cache) = compiled_cache().lock()
        && let Some(hit) = cache.get(&set)
        && hit.digest == digest
    {
        return Arc::clone(&hit.outcome);
    }
    let outcome = Arc::new(script::compile_package(
        std::rc::Rc::new(script::DiscardHost::new()),
        &package_of(modules),
        script::Limits::default().with_execution(COMPILE_EXECUTION),
    ));
    remember(set, digest, Arc::clone(&outcome));
    outcome
}

/// Keeps a fresh compile (the save path hands in the one whose console lines were captured).
fn remember(set: i64, digest: u64, outcome: Arc<script::Outcome>) {
    if let Ok(mut cache) = compiled_cache().lock() {
        cache.insert(set, CompiledVersion { digest, outcome });
    }
}

/// The save-time host: everything a script prints or breaks with while its set compiles is
/// kept and then written to the rule log (AUT-115's server half) — never printed, never shown
/// in any browser console. The lines travel behind a handle the caller keeps while the host
/// itself moves into the sandbox.
#[derive(Default, Clone)]
struct SavingHost {
    lines: std::rc::Rc<std::cell::RefCell<Vec<(String, LogLevel, String)>>>,
}

impl SavingHost {
    fn new() -> Self {
        Self::default()
    }
}

impl ScriptHost for SavingHost {
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_millis() as i64)
            .unwrap_or(0)
    }

    fn random(&self) -> f64 {
        self.now_ms() as f64 / 1e13
    }

    fn log(&self, module: &str, level: LogLevel, message: &str) {
        self.lines
            .borrow_mut()
            .push((module.to_owned(), level, message.to_owned()));
    }
}

/// Compiles the set as saving it does: console lines and problems are captured, then written to
/// the rule log on the save's own connection — a failing save rolls the lines back with it.
async fn compile_saving(
    conn: &mut PgConnection,
    set: i64,
    modules: &[store::ModuleRow],
) -> Result<Arc<script::Outcome>, Error> {
    // The sandbox host is single-threaded (`Rc`): it compiles synchronously and its handle is
    // gone before the first await, so the save's future stays `Send`.
    let (mut outcome, captured) = {
        let host = SavingHost::new();
        let handle = std::rc::Rc::clone(&host.lines);
        let outcome = script::compile_package(
            std::rc::Rc::new(host),
            &package_of(modules),
            script::Limits::default().with_execution(COMPILE_EXECUTION),
        );
        (outcome, handle.borrow().clone())
    };
    collect_command_conflicts(conn, set, &mut outcome).await?;
    let outcome = Arc::new(outcome);
    for (module, level, message) in &captured {
        if let Some(row) = modules.iter().find(|row| &row.name == module) {
            // The log's own levels are error/warn/info (migration 0025): console.log lands as
            // info — the console keeps the distinction, the log does not need it.
            let level = match level {
                LogLevel::Log => "info",
                other => other.key(),
            };
            store::append_log(conn, set, row.id, None, level, message).await?;
        }
    }
    for problem in &outcome.problems {
        if let Some(row) = modules.iter().find(|row| row.name == problem.module) {
            store::append_log(conn, set, row.id, None, "error", &problem.message).await?;
        }
    }
    remember(set, digest_of(modules), Arc::clone(&outcome));
    Ok(outcome)
}

/// The instance-wide half of command-word uniqueness (AUT-014): a word declared by this set
/// that another set already uses is a problem of this set's module, not of the other's.
async fn collect_command_conflicts(
    conn: &mut PgConnection,
    own_set: i64,
    outcome: &mut script::Outcome,
) -> Result<(), Error> {
    let own: BTreeMap<String, String> = commands_of(outcome);
    if own.is_empty() {
        return Ok(());
    }
    let sets = store::list(&mut *conn).await?;
    for set in &sets {
        if set.id == own_set {
            continue;
        }
        let modules = store::modules(&mut *conn, set.id).await?;
        let other = compile_of(set.id, &modules);
        for (word, module) in commands_of(&other) {
            if let Some(own_module) = own.get(&word) {
                outcome.problems.push(script::Problem {
                    module: own_module.clone(),
                    line: None,
                    message: format!(
                        "the command word '{word}' is already used by the module {module} of the \
                         set {}",
                        set.machine_name
                    ),
                });
            }
        }
    }
    Ok(())
}

/// One set with everything the endpoints answer: its row, its modules and where it runs.
#[derive(Debug, Clone)]
pub struct SetView {
    pub row: store::RuleSetRow,
    pub modules: Vec<store::ModuleRow>,
    /// The projects the set is attached to, with whether each is archived.
    pub attached: Vec<(ProjectId, bool)>,
    /// A built-in set whose effective definition no longer matches its shipped digest (AUT-029).
    pub modified: bool,
    /// The set's current compile (AUT-014): problems ride the modules, and the engine of
    /// 2.3a-3 runs the snapshot's sources. Cached per set version.
    pub outcome: Arc<script::Outcome>,
    /// The caller may edit or delete the set (ACC-043).
    pub can_update: bool,
    /// What the set's rules still lack, per attached active project (AUT-018): the badge on
    /// the set and its rules in the admin area, and the reasons behind it.
    pub needs: Vec<SetNeed>,
}

/// One project's needs-setup rows for one set (AUT-018): which rules are enabled but inactive
/// there, and why. Empty `unmet` rows never appear.
#[derive(Debug, Clone)]
pub struct SetNeed {
    pub project: ProjectId,
    pub module: String,
    pub unmet: Vec<prostor_domain::automation::requirements::Unmet>,
}

/// The zip's manifest: our own shape, one zip = one set (AUT-030).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u8,
    pub machine_name: String,
    pub title: String,
    #[serde(default)]
    pub auto_attach: bool,
    #[serde(default)]
    pub settings: Vec<SettingDecl>,
    /// The message catalogs (AUT-057's mechanism): language → key → text.
    #[serde(default)]
    pub messages: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    pub modules: Vec<ManifestModule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestModule {
    pub name: String,
    pub kind: String,
    /// The archive path of the module's text.
    pub file: String,
}

/// The set list for the admin area (AUT-024): every set the caller may read — a system writer
/// sees all, anyone else the sets attached to a project they hold `automation.read` in.
pub async fn list(pool: &PgPool, viewer: &Access) -> Result<Vec<SetView>, Error> {
    let mut conn = pool.acquire().await?;
    let all = store::list(&mut *conn).await?;
    let readable = readable_ids(&mut conn, viewer, &all).await?;
    views(
        &mut conn,
        viewer,
        all.into_iter().filter(|row| readable.contains(&row.id)),
    )
    .await
}

/// One set for its details panel, or "not found" for a set the caller may not read.
pub async fn get(pool: &PgPool, viewer: &Access, id: i64) -> Result<SetView, Error> {
    let mut conn = pool.acquire().await?;
    let row = store::by_id(&mut *conn, id)
        .await?
        .ok_or(Error::NotFound("no such rule set"))?;
    let readable = readable_ids(&mut conn, viewer, std::slice::from_ref(&row)).await?;
    if !readable.contains(&row.id) {
        return Err(Error::NotFound("no such rule set"));
    }
    views(&mut conn, viewer, std::iter::once(row))
        .await?
        .pop()
        .ok_or(Error::NotFound("no such rule set"))
}

/// Creates a set (AUT-001): a machine name and a title, no modules yet. A new set is attached
/// nowhere, so only `system.write` may make one (ACC-043).
pub async fn create(
    pool: &PgPool,
    actor: UserId,
    viewer: &Access,
    machine_name_raw: &str,
    title_raw: &str,
) -> Result<SetView, Error> {
    viewer.require(Permission::SystemWrite)?;
    let machine_name = machine_name(machine_name_raw, "machine name").map_err(invalid)?;
    let title = title_of(title_raw).map_err(invalid)?;
    let mut tx = pool.begin().await?;
    let id = store::insert(
        &mut tx,
        &store::NewRuleSet {
            machine_name: &machine_name,
            title: &title,
            settings_decl: &[],
            messages: Json::Object(Default::default()),
            created_by: actor,
        },
    )
    .await
    .map_err(taken(machine_name.clone()))?;
    audit(
        &mut tx,
        actor,
        "automation.rule_set_created",
        json!({ "id": id, "machine_name": machine_name }),
    )
    .await?;
    tx.commit().await?;
    get(pool, viewer, id).await
}

/// Changes a set's title and, apart from it, the auto-attach flag (AUT-021), which always takes
/// `system.write`; the title takes the edit right of ACC-043.
pub async fn update(
    pool: &PgPool,
    actor: UserId,
    viewer: &Access,
    id: i64,
    title_raw: Option<String>,
    auto_attach: Option<bool>,
) -> Result<SetView, Error> {
    let mut tx = pool.begin().await?;
    let row = lock(&mut tx, id).await?;
    if auto_attach.is_some() {
        viewer.require(Permission::SystemWrite)?;
    }
    if title_raw.is_some() {
        require_edit(&mut tx, viewer, &row).await?;
    }
    let title = match &title_raw {
        Some(raw) => Some(title_of(raw).map_err(invalid)?),
        None => None,
    };
    store::update(
        &mut tx,
        row.id,
        title.as_deref(),
        auto_attach,
        None,
        None,
        actor,
    )
    .await?;
    audit(
        &mut tx,
        actor,
        "automation.rule_set_updated",
        json!({ "id": row.id, "title": title.is_some(), "auto_attach": auto_attach }),
    )
    .await?;
    tx.commit().await?;
    get(pool, viewer, id).await
}

/// Deletes a set with its modules, per-project state, settings and log (AUT-028): the edit right
/// in every active attached project. A built-in set is not deleted — it is restored to its
/// shipped definition instead (AUT-029, a later part).
pub async fn delete(pool: &PgPool, actor: UserId, viewer: &Access, id: i64) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    let row = lock(&mut tx, id).await?;
    if row.built_in {
        return Err(Error::Conflict(
            "a built-in set cannot be deleted; its rules can be turned off per project",
        ));
    }
    require_edit(&mut tx, viewer, &row).await?;
    store::delete(&mut tx, row.id).await?;
    audit(
        &mut tx,
        actor,
        "automation.rule_set_deleted",
        json!({ "id": row.id, "machine_name": row.machine_name }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Restores built-in sets to their shipped definitions (AUT-029): custom changes are lost.
/// An empty `ids` names every modified built-in — the list's «restore all»; the actions are
/// the owner's to disable when nothing is modified, and the service restores what it is
/// given. The edit right of each set; the answer names what went back.
pub async fn restore(
    pool: &PgPool,
    actor: UserId,
    viewer: &Access,
    ids: &[i64],
) -> Result<Vec<i64>, Error> {
    let mut tx = pool.begin().await?;
    let named: Vec<i64> = if ids.is_empty() {
        let mut found = Vec::new();
        for row in store::list(&mut *tx)
            .await?
            .into_iter()
            .filter(|row| row.built_in)
        {
            let modules = store::modules(&mut *tx, row.id).await?;
            if modified(&row, &modules) {
                found.push(row.id);
            }
        }
        found
    } else {
        ids.to_vec()
    };
    let mut restored: Vec<i64> = Vec::new();
    for id in named {
        let row = lock(&mut tx, id).await?;
        if !row.built_in {
            return Err(Error::Conflict(
                "only a built-in set is restored; delete a custom one",
            ));
        }
        let shipped = automation::builtin::ALL
            .iter()
            .find(|set| set.machine_name == row.machine_name)
            .ok_or_else(|| {
                Error::Internal(format!(
                    "the built-in set {} has no shipped definition",
                    row.machine_name
                ))
            })?;
        require_edit(&mut tx, viewer, &row).await?;
        let decl = serde_json::to_value(shipped.settings).unwrap_or(Json::Array(vec![]));
        store::restore(
            &mut tx,
            row.id,
            actor,
            shipped.title,
            shipped.auto_attach,
            &decl,
            &shipped.catalog_json(),
            &shipped.digest(),
            shipped.modules,
        )
        .await?;
        restored.push(row.id);
    }
    if !restored.is_empty() {
        audit(
            &mut tx,
            actor,
            "automation.rule_sets_restored",
            json!({ "ids": restored }),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(restored)
}

/// Writes one module (AUT-028): a new one, or the text of an existing one — into its override
/// for a built-in set. Saving is compilation-checked from 2.3a-2 on (AUT-014); the text shape is
/// checked here.
pub async fn put_module(
    pool: &PgPool,
    actor: UserId,
    viewer: &Access,
    id: i64,
    name_raw: &str,
    kind: ModuleKind,
    text_raw: &str,
) -> Result<SetView, Error> {
    let mut tx = pool.begin().await?;
    let row = lock(&mut tx, id).await?;
    require_edit(&mut tx, viewer, &row).await?;
    let name = machine_name(name_raw, "module name").map_err(invalid)?;
    let text = module_text(text_raw).map_err(invalid)?;
    store::put_module(&mut tx, row.id, row.built_in, &name, kind, &text, actor)
        .await
        .map_err(taken(name.clone()))?;
    // AUT-014: the saved set compiles at once — problems ride the answer and block activation;
    // whatever the modules print or break with lands in the rule log (AUT-115).
    let modules = store::modules(&mut *tx, row.id).await?;
    compile_saving(&mut tx, row.id, &modules).await?;
    audit(
        &mut tx,
        actor,
        "automation.rule_module_saved",
        json!({ "id": row.id, "module": name, "kind": kind.key() }),
    )
    .await?;
    tx.commit().await?;
    get(pool, viewer, id).await
}

/// Deletes one module from every attached project with it (AUT-028). A module of a built-in set
/// is not deleted; clearing its override is the restore of 2.3e.
pub async fn delete_module(
    pool: &PgPool,
    actor: UserId,
    viewer: &Access,
    id: i64,
    name: &str,
) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    let row = lock(&mut tx, id).await?;
    if row.built_in {
        return Err(Error::Conflict(
            "a module of a built-in set cannot be deleted; turn the rule off per project",
        ));
    }
    require_edit(&mut tx, viewer, &row).await?;
    let found = store::module_by_name(&mut *tx, row.id, name).await?;
    if found.is_none() {
        return Err(Error::NotFound("no such module"));
    }
    store::delete_module(&mut tx, row.id, name).await?;
    audit(
        &mut tx,
        actor,
        "automation.rule_module_deleted",
        json!({ "id": row.id, "module": name }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Attaches a set to a project (AUT-020): `project.update` there; attaching enables all modules
/// and is allowed with unmet requirements (they show as needs-setup from 2.3a-4). A set with no
/// rule module cannot attach (AUT-001).
pub async fn attach(
    pool: &PgPool,
    actor: UserId,
    viewer: &Access,
    id: i64,
    project: ProjectId,
) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    let row = lock(&mut tx, id).await?;
    let project_row = lock_project(&mut tx, viewer, project).await?;
    viewer.require_at(Permission::ProjectUpdate, Scope::Project(project))?;
    require_active(&project_row)?;
    // AUT-102 (§8.5): the webhooks set installs only with the low-level right — it carries
    // the instance's data off it; every other set stays a project admin's choice.
    if row.built_in && row.machine_name == automation::builtin::WEBHOOKS_SET {
        viewer.require(Permission::SystemWrite)?;
    }
    if !store::has_rule(&mut *tx, row.id).await? {
        return Err(Error::Conflict(
            "the set holds no rule yet: save a rule module before attaching it",
        ));
    }
    // AUT-014: validation errors block activation, so a set that does not compile cannot be
    // attached. Unmet requirements are a different thing and stay allowed (2.3a-4).
    let modules = store::modules(&mut *tx, row.id).await?;
    let outcome = compile_of(row.id, &modules);
    if let Some(problem) = outcome.problems.first() {
        return Err(Error::Refused(
            format!(
                "the module {} does not compile: {} — fix the errors before attaching the set",
                problem.module, problem.message
            )
            .into(),
        ));
    }
    store::attach(&mut tx, row.id, project, actor).await?;
    audit(
        &mut tx,
        actor,
        "automation.rule_set_attached",
        json!({ "id": row.id, "project": project }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Detaches a set from a project (AUT-020): `project.update` there; the per-rule state of that
/// project goes with it.
pub async fn detach(
    pool: &PgPool,
    actor: UserId,
    viewer: &Access,
    id: i64,
    project: ProjectId,
) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    let row = lock(&mut tx, id).await?;
    let project_row = lock_project(&mut tx, viewer, project).await?;
    viewer.require_at(Permission::ProjectUpdate, Scope::Project(project))?;
    require_active(&project_row)?;
    store::detach(&mut tx, row.id, project).await?;
    audit(
        &mut tx,
        actor,
        "automation.rule_set_detached",
        json!({ "id": row.id, "project": project }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// One module's local change (AUT-020) or the on-change order of the set's rule modules in a
/// project (AUT-026): `project.update` there. The order names every on-change module of the set
/// exactly once and becomes a dense rank over them; helpers take no order.
pub async fn patch_project(
    pool: &PgPool,
    actor: UserId,
    viewer: &Access,
    id: i64,
    project: ProjectId,
    module: Option<(&str, bool)>,
    order: Option<&[String]>,
) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    let row = lock(&mut tx, id).await?;
    let project_row = lock_project(&mut tx, viewer, project).await?;
    viewer.require_at(Permission::ProjectUpdate, Scope::Project(project))?;
    require_active(&project_row)?;
    let modules = store::modules(&mut *tx, row.id).await?;
    let outcome = compile_of(row.id, &modules);
    if let Some((name, enabled)) = module {
        let found = modules
            .iter()
            .find(|m| m.name == name)
            .ok_or(Error::NotFound("no such module"))?;
        // AUT-014: enabling needs the module to compile; the message says why it does not.
        if enabled
            && outcome
                .problems
                .iter()
                .any(|problem| problem.module == *name)
        {
            let why = outcome
                .problems
                .iter()
                .find(|problem| problem.module == *name)
                .map(|problem| problem.message.clone())
                .unwrap_or_default();
            return Err(Error::Refused(
                format!("the module {name} does not compile: {why}").into(),
            ));
        }
        if !store::set_enabled(&mut tx, project, found.id, enabled).await? {
            return Err(Error::Conflict("the module is already in that state"));
        }
    }
    if let Some(order) = order {
        let on_change: Vec<&store::ModuleRow> = modules
            .iter()
            .filter(|m| m.kind() == Some(ModuleKind::OnChange))
            .collect();
        let mut named: Vec<&store::ModuleRow> = Vec::with_capacity(order.len());
        for name in order {
            let found = on_change
                .iter()
                .find(|m| &m.name == name)
                .ok_or(Error::NotFound("no such module in this set"))?;
            if named.iter().any(|m| m.name == *name) {
                return Err(Error::Invalid(vec![
                    prostor_domain::validation::FieldProblem {
                        path: "order".to_owned(),
                        problem: prostor_domain::validation::Problem::Taken,
                        message: format!("the module {name} is named twice"),
                    },
                ]));
            }
            named.push(found);
        }
        if named.len() != on_change.len() {
            return Err(Error::Conflict(
                "the order must name every on-change module of the set exactly once",
            ));
        }
        let ordered: Vec<_> = named
            .iter()
            .enumerate()
            .map(|(position, module)| (module.id, position as i32))
            .collect();
        store::order_modules(&mut tx, project, &ordered).await?;
    }
    audit(
        &mut tx,
        actor,
        "automation.rule_set_project_changed",
        json!({ "id": row.id, "project": project, "module": module, "order": order.is_some() }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Auto-fix (AUT-019): creates the missing fields, values and link types the set's rules lack
/// in one project — `project.update` there (§3.4), trusted writes that name the actor. Missing
/// people, issues, tags and searches stay manual; they answer in the remaining needs. `fix`
/// names what to create (`"field:stage"`, `"value:stage:done"`, `"link:depends"`); `None`
/// creates everything fixable. The answer is the set's remaining needs in that project, so the
/// caller sees the badge clear rule by rule. A state machine's implied field and states are
/// created the same way (§7.3).
pub async fn fix(
    pool: &PgPool,
    actor: UserId,
    viewer: &Access,
    id: i64,
    project: ProjectId,
    fix: Option<&[String]>,
) -> Result<Vec<SetNeed>, Error> {
    let mut tx = pool.begin().await?;
    let row = lock(&mut tx, id).await?;
    let project_row = lock_project(&mut tx, viewer, project).await?;
    viewer.require_at(Permission::ProjectUpdate, Scope::Project(project))?;
    require_active(&project_row)?;
    let modules = store::modules(&mut *tx, row.id).await?;
    let outcome = compile_of(row.id, &modules);
    let wanted = fix.map(|keys| keys.to_vec());
    let mut fixed_fields = 0usize;
    let mut fixed_values = 0usize;
    let mut fixed_links = 0usize;
    for module in &modules {
        let Some(declaration) = outcome.declarations.get(&module.name) else {
            continue;
        };
        // A state machine declares nothing: its field and states are implied (§7.3), and the
        // fix creates them as any field and value.
        // A state machine's needs point at the one field it implies.
        let implied = declaration.machine.as_ref().map(needs::machine_field);
        let unmet = needs::declaration(&mut tx, declaration, project).await?;
        for unmet in &unmet {
            if !unmet.fixable() {
                continue;
            }
            let key = match unmet {
                Need::Field { alias, .. } => format!("field:{alias}"),
                Need::Value { alias, field, .. } => format!("value:{field}:{alias}"),
                Need::Link { alias, .. } => format!("link:{alias}"),
                _ => continue,
            };
            if let Some(wanted) = &wanted
                && !wanted.contains(&key)
            {
                continue;
            }
            match unmet {
                Need::Field { alias, .. } => {
                    if let Some(required) = implied
                        .as_ref()
                        .or_else(|| field_required(&declaration.requirements, alias))
                    {
                        fix_field(&mut tx, actor, project, required).await?;
                        fixed_fields += 1;
                    }
                }
                Need::Value { alias, field, .. } => {
                    if let Some(required) = implied
                        .as_ref()
                        .or_else(|| field_required(&declaration.requirements, field))
                    {
                        fix_value(&mut tx, project, required, alias).await?;
                        fixed_values += 1;
                    }
                }
                Need::Link {
                    alias,
                    outward,
                    inward,
                } => {
                    fix_link(&mut tx, alias, outward, inward.as_deref()).await?;
                    fixed_links += 1;
                }
                _ => unreachable!("the fixable kinds are matched above"),
            }
        }
    }
    if let Some(wanted) = &wanted {
        let known = known_keys(&outcome);
        for key in wanted {
            if !known.contains(key) {
                return Err(Error::Invalid(vec![
                    prostor_domain::validation::FieldProblem {
                        path: "fix".to_owned(),
                        problem: prostor_domain::validation::Problem::Invalid,
                        message: format!("nothing to fix is named {key}"),
                    },
                ]));
            }
        }
    }
    if fixed_fields > 0 {
        projects::touch(&mut tx, &[project]).await?;
    }
    audit(
        &mut tx,
        actor,
        "automation.rule_set_fixed",
        json!({
            "id": row.id,
            "project": project,
            "fields": fixed_fields,
            "values": fixed_values,
            "links": fixed_links
        }),
    )
    .await?;
    // The answer resolves against what the fix just created, inside the same transaction.
    let mut remaining = Vec::new();
    for module in &modules {
        let Some(declaration) = outcome.declarations.get(&module.name) else {
            continue;
        };
        let unmet = needs::declaration(&mut tx, declaration, project).await?;
        if !unmet.is_empty() {
            remaining.push(SetNeed {
                project,
                module: module.name.clone(),
                unmet,
            });
        }
    }
    tx.commit().await?;
    Ok(remaining)
}

/// The required field a declaration holds under an alias. `None` cannot happen — the unmet
/// list the alias came from was built from the declarations — but the caller says it plainly
/// instead of trusting it.
fn field_required<'a>(requirements: &'a Requirements, alias: &str) -> Option<&'a FieldReq> {
    requirements
        .fields
        .iter()
        .find(|field| field.alias == alias)
}

/// The instance's language — the `system_language` setting's code, `en` when it is missing.
async fn instance_language(conn: &mut PgConnection) -> String {
    prostor_store::settings::value(&mut *conn, "system_language")
        .await
        .ok()
        .flatten()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "en".to_owned())
}

/// Creates one required field and attaches it to the project, with the values it declares —
/// the names fall back to the aliases, and the field may stay empty (the rule is what needs it,
/// not every issue).
async fn fix_field(
    conn: &mut PgConnection,
    by: UserId,
    project: ProjectId,
    required: &FieldReq,
) -> Result<(), Error> {
    let name = required
        .name
        .clone()
        .unwrap_or_else(|| required.alias.clone());
    let language = instance_language(conn).await;
    // A field of this name and kind already in the instance is the one the project gets —
    // names are unique per kind (FLD-016) — with the values it lacks. A shipped name finds it
    // by either of its languages (D-076); a field or a value to create takes the instance's.
    let mut existing =
        store_fields::find(&mut *conn, &name, required.kind.key(), required.multi).await?;
    if existing.is_none() {
        existing = match prostor_domain::automation::names::other(&name) {
            Some(other) => {
                store_fields::find(&mut *conn, other, required.kind.key(), required.multi).await?
            }
            None => None,
        };
    }
    let name = prostor_domain::automation::names::in_language(&name, &language);
    let id = match &existing {
        Some(field) => field.id,
        None => {
            let input = NewFieldInput {
                name,
                kind: required.kind,
                multi: required.multi,
                aliases: Vec::new(),
                set: SetSource::New { name: None },
                can_be_empty: true,
                empty_label: String::new(),
                private: false,
                default_values: Vec::new(),
                auto_attach: false,
            };
            crate::fields::insert(conn, &input, false).await?
        }
    };
    let field = store_fields::get(&mut *conn, id)
        .await?
        .ok_or_else(|| Error::Internal("the new field is gone".to_owned()))?;
    if let Some(set) = field.set_id {
        let held = value_sets::values_of(&mut *conn, &[set]).await?;
        let mut previous = held.last().map(|value| value.rank.clone());
        for value in &required.values {
            let name = value.name.clone().unwrap_or_else(|| value.alias.clone());
            let name = prostor_domain::automation::names::in_language(&name, &language);
            // A value the set already has stays as it is: the field may be another project's.
            if held
                .iter()
                .any(|held| prostor_domain::automation::names::same(&held.name, &name))
            {
                continue;
            }
            // Appended after the set's last value (FLD-037's order is manual; the fix keeps it).
            let rank = rank::between(previous.as_deref(), None)
                .map_err(|error| Error::Internal(error.to_string()))?;
            value_sets::insert_value(
                &mut *conn,
                set,
                &value_sets::NewValue {
                    name: &name,
                    rank: &rank,
                    ..value_sets::NewValue::default()
                },
            )
            .await
            .map_err(value_taken(name.clone()))?;
            previous = Some(rank);
        }
    }
    let fields = crate::issues::values::of_project(&mut *conn, project).await?;
    if fields.get(id).is_none() {
        let attached = store_fields::last_attached_rank(&mut *conn, project).await?;
        let rank = rank::between(attached.as_deref(), None)
            .map_err(|error| Error::Internal(error.to_string()))?;
        store_fields::attach(
            &mut *conn,
            &store_fields::Attachment {
                project_id: project,
                field_id: id,
                set_id: field.set_id,
                rank: &rank,
                can_be_empty: true,
                empty_label: "",
                default_values: &[],
                private: false,
            },
        )
        .await?;
    }
    if required.kind == prostor_domain::fields::FieldKind::State {
        // Every state field must be resolved now (ISS-023), as any attach does.
        prostor_store::jobs::enqueue(
            &mut *conn,
            &crate::issues::jobs::FieldWork::ResolveProject { project, actor: by },
            prostor_store::jobs::Enqueue {
                initiator: Actor::User(by),
                ..prostor_store::jobs::Enqueue::default()
            },
        )
        .await?;
    }
    Ok(())
}

/// Adds one missing value to a required field's set: the field exists in the project already.
async fn fix_value(
    conn: &mut PgConnection,
    project: ProjectId,
    required: &FieldReq,
    value_alias: &str,
) -> Result<(), Error> {
    let needle = required.name.as_deref().unwrap_or(&required.alias);
    let fields = crate::issues::values::of_project(&mut *conn, project).await?;
    let found = fields
        .0
        .iter()
        .find(|field| {
            prostor_domain::automation::names::same(&field.field.name, needle)
                || field.field.builtin.as_deref() == Some(needle)
        })
        .ok_or_else(|| {
            Error::Conflict(
                "the field the value belongs to is not in the project: fix the field first",
            )
        })?;
    let set = found
        .attached
        .set_id
        .ok_or_else(|| Error::Conflict("the field holds no value set"))?;
    let Some(declared) = required
        .values
        .iter()
        .find(|value| value.alias == value_alias)
    else {
        return Err(Error::Internal(
            "an unmet value names a declared alias".to_owned(),
        ));
    };
    let name = declared
        .name
        .clone()
        .unwrap_or_else(|| declared.alias.clone());
    let name =
        prostor_domain::automation::names::in_language(&name, &instance_language(conn).await);
    let name = prostor_domain::fields::value_name(&name).map_err(invalid)?;
    let last = value_sets::values_of(&mut *conn, &[set])
        .await?
        .into_iter()
        .next_back()
        .map(|value| value.rank);
    let rank =
        rank::between(last.as_deref(), None).map_err(|error| Error::Internal(error.to_string()))?;
    value_sets::insert_value(
        &mut *conn,
        set,
        &value_sets::NewValue {
            name: &name,
            rank: &rank,
            ..value_sets::NewValue::default()
        },
    )
    .await
    .map_err(value_taken(name.clone()))?;
    Ok(())
}

/// Creates one required link type by its direction names: directed when both sides are named,
/// undirected with the single name otherwise.
async fn fix_link(
    conn: &mut PgConnection,
    alias: &str,
    outward: &str,
    inward: Option<&str>,
) -> Result<(), Error> {
    let outward = domain_links::name(outward).map_err(invalid)?;
    let inward = match inward {
        Some(raw) => Some(domain_links::name(raw).map_err(invalid)?),
        None => None,
    };
    let names = domain_links::TypeNames {
        name: outward.clone(),
        source: outward.clone(),
        target: inward.clone(),
    };
    let others = store_links::all_types(&mut *conn).await?;
    let taken: Vec<domain_links::TypeNames> = others
        .iter()
        .map(|found| domain_links::TypeNames {
            name: found.name.clone(),
            source: found.source_name.clone(),
            target: found.target_name.clone(),
        })
        .collect();
    let problems = domain_links::check_unique(&names, &taken);
    if !problems.is_empty() {
        return Err(Error::Invalid(
            problems
                .into_vec()
                .into_iter()
                .map(|mut problem| {
                    problem.path = format!("link:{alias}");
                    problem
                })
                .collect(),
        ));
    }
    let direction = if inward.is_some() {
        "directed"
    } else {
        "undirected"
    };
    store_links::insert_type(
        &mut *conn,
        &store_links::NewLinkType {
            name: &outward,
            source_name: &outward,
            target_name: inward.as_deref(),
            direction,
            builtin: None,
            locked: false,
        },
    )
    .await?;
    Ok(())
}

/// Every fixable key an outcome's unmet requirements can be named by.
fn known_keys(outcome: &script::Outcome) -> Vec<String> {
    let mut keys = Vec::new();
    for declaration in outcome.declarations.values() {
        for field in &declaration.requirements.fields {
            keys.push(format!("field:{}", field.alias));
            for value in &field.values {
                keys.push(format!("value:{}:{}", field.alias, value.alias));
            }
        }
        for link in &declaration.requirements.links {
            keys.push(format!("link:{}", link.alias));
        }
        if let Some(declared) = declaration.machine.as_ref().map(needs::machine_field) {
            keys.push(format!("field:{}", declared.alias));
            for value in &declared.values {
                keys.push(format!("value:{}:{}", declared.alias, value.alias));
            }
        }
    }
    keys
}

/// Maps a value-name unique violation to a `taken` field problem.
fn value_taken(name: String) -> impl Fn(sqlx::Error) -> Error {
    move |error: sqlx::Error| {
        if prostor_store::unique_violation(&error).is_some() {
            Error::Invalid(vec![prostor_domain::validation::FieldProblem {
                path: "fix".to_owned(),
                problem: prostor_domain::validation::Problem::Taken,
                message: format!("a value named {name} is already in the set"),
            }])
        } else {
            error.into()
        }
    }
}

/// Auto-attach on project creation (AUT-021, §6.4): every set flagged `auto_attach` joins the
/// new project, its rules enabled, unless it is already attached — a template's attach rows win
/// (`on conflict do nothing` keeps their enable state) — and unless it does not compile, which
/// skips the set rather than the project: its needs show wherever it is attached.
pub async fn attach_new_project(
    conn: &mut PgConnection,
    by: UserId,
    project: ProjectId,
) -> Result<(), Error> {
    for (row, modules) in store::auto_attach_sets(&mut *conn).await? {
        let outcome = compile_of(row.id, &modules);
        if outcome.compiled.is_none() {
            continue;
        }
        store::attach(conn, row.id, project, by).await?;
    }
    Ok(())
}

/// The project tab's answer (AUT-025): the attached sets, each with its modules and their state
/// in this project. Anyone who sees the project may read, as with the rules tab; only the changes
/// take the settings right.
#[derive(Debug, Clone)]
pub struct ProjectSet {
    pub row: store::RuleSetRow,
    pub modules: Vec<store::ModuleRow>,
    pub states: Vec<store::ModuleState>,
    /// The set's current compile, for the problems and the requirements of the tab (AUT-018).
    pub outcome: Arc<script::Outcome>,
    /// What each module still lacks in this project (AUT-018): the needs-setup badge and its
    /// reason; empty rows never appear.
    pub unmet: Vec<needs::ModuleNeeds>,
}

pub async fn project_sets(
    pool: &PgPool,
    viewer: &Access,
    project: ProjectId,
) -> Result<(Vec<ProjectSet>, i64), Error> {
    let mut conn = pool.acquire().await?;
    let project_row = visible(&mut conn, viewer, project).await?;
    let rows = store::of_project(&mut *conn, project).await?;
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let modules = store::modules_of_sets(&mut *conn, &ids).await?;
    let states = store::module_states(&mut *conn, project, &ids).await?;
    let mut sets: Vec<ProjectSet> = rows
        .into_iter()
        .map(|row| {
            let modules: Vec<store::ModuleRow> = modules
                .iter()
                .filter(|m| m.rule_set_id == row.id)
                .cloned()
                .collect();
            let outcome = compile_of(row.id, &modules);
            ProjectSet {
                outcome,
                modules,
                states: states.clone(),
                row,
                unmet: Vec::new(),
            }
        })
        .collect();
    if !needs::none(sets.iter().map(|set| set.outcome.as_ref()))
        || needs::machines(sets.iter().map(|set| set.outcome.as_ref()))
    {
        let all = sets
            .iter()
            .flat_map(|set| set.outcome.declarations.values().map(|d| &d.requirements))
            .collect::<Vec<_>>();
        let mut resolver = needs::Resolver::new(&mut conn, all.into_iter()).await?;
        for set in &mut sets {
            set.unmet = resolver
                .set(&mut conn, &set.outcome, &set.modules, project)
                .await?;
        }
    }
    Ok((sets, project_row.version))
}

/// A scope's settings (AUT-054): values, and which keys hold a secret — never the secret.
pub async fn settings(
    pool: &PgPool,
    viewer: &Access,
    id: i64,
    project: Option<ProjectId>,
) -> Result<Vec<store::SettingRow>, Error> {
    let mut conn = pool.acquire().await?;
    let row = load_readable(&mut conn, viewer, id).await?;
    if let Some(project) = project {
        visible(&mut conn, viewer, project).await?;
    }
    Ok(store::settings(&mut *conn, row.id, project).await?)
}

/// Writes one scope's settings (AUT-054): the edit right of the set; a secret is sealed with the
/// instance key before it is stored and never comes back. From 2.3b-3 the host injects secrets
/// into the scripts' calls.
pub async fn put_settings(
    pool: &PgPool,
    actor: UserId,
    viewer: &Access,
    id: i64,
    project: Option<ProjectId>,
    values: &[(String, SettingInput)],
    secret_key: Option<&SecretKey>,
) -> Result<Vec<store::SettingRow>, Error> {
    let mut tx = pool.begin().await?;
    let row = lock(&mut tx, id).await?;
    require_edit(&mut tx, viewer, &row).await?;
    for (key, value) in values {
        machine_name(key, "settings key").map_err(invalid)?;
        let stored = match value {
            SettingInput::Plain(value) => store::SettingValue::Plain(value.clone()),
            SettingInput::Secret(secret) => {
                let instance_key = secret_key.ok_or_else(|| {
                    Error::Conflict(
                        "this instance has no secret key: set one to store secret settings",
                    )
                })?;
                let sealed = instance_key.seal(&key_str(row.id, project, key), secret);
                if sealed.is_empty() {
                    return Err(Error::Internal("the secret could not be sealed".to_owned()));
                }
                store::SettingValue::Secret(sealed)
            }
        };
        store::put_setting(&mut tx, row.id, project, key, &stored).await?;
    }
    audit(
        &mut tx,
        actor,
        "automation.rule_settings_saved",
        json!({ "id": row.id, "project": project, "keys": values.iter().map(|(k, _)| k).collect::<Vec<_>>() }),
    )
    .await?;
    tx.commit().await?;
    settings(pool, viewer, id, project).await
}

/// One setting as it arrives: a plain value, or a secret to seal.
#[derive(Debug, Clone)]
pub enum SettingInput {
    Plain(Json),
    Secret(String),
}

/// The rule log of a set, newest first (AUT-115); the read right of the set.
pub async fn log(
    pool: &PgPool,
    viewer: &Access,
    id: i64,
    cursor: Option<i64>,
    limit: i64,
) -> Result<Vec<store::LogRow>, Error> {
    let mut conn = pool.acquire().await?;
    let row = load_readable(&mut conn, viewer, id).await?;
    Ok(store::log(&mut *conn, row.id, cursor, limit.clamp(1, LOG_PAGE)).await?)
}

/// A page of the set's rule log for the console (AUT-115): every line, only one module's
/// (`module`, by name) or only one level's; `cursor` is the `next_cursor` of the page before.
pub async fn log_of(
    pool: &PgPool,
    viewer: &Access,
    id: i64,
    module: Option<&str>,
    level: Option<&str>,
    cursor: Option<i64>,
) -> Result<Vec<store::LogRow>, Error> {
    let mut conn = pool.acquire().await?;
    let row = load_readable(&mut conn, viewer, id).await?;
    Ok(store::log_where(&mut *conn, row.id, module, level, cursor, LOG_PAGE).await?)
}

/// Clears a set's rule log; the edit right of the set.
pub async fn clear_log(
    pool: &PgPool,
    actor: UserId,
    viewer: &Access,
    id: i64,
) -> Result<(), Error> {
    let mut tx = pool.begin().await?;
    let row = lock(&mut tx, id).await?;
    require_edit(&mut tx, viewer, &row).await?;
    store::clear_log(&mut tx, row.id).await?;
    audit(
        &mut tx,
        actor,
        "automation.rule_log_cleared",
        json!({ "id": row.id }),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// The export of one set (AUT-030): a zip of a manifest and one file per module. The read right
/// of the set; secrets never travel.
pub async fn export(pool: &PgPool, viewer: &Access, id: i64) -> Result<(String, Vec<u8>), Error> {
    let mut conn = pool.acquire().await?;
    let view = {
        let row = load_readable(&mut conn, viewer, id).await?;
        let modules = store::modules(&mut *conn, row.id).await?;
        let attached = store::attachments(&mut *conn, row.id).await?;
        let outcome = compile_of(row.id, &modules);
        SetView {
            can_update: false,
            modified: modified(&row, &modules),
            attached,
            row,
            modules,
            outcome,
            needs: Vec::new(),
        }
    };
    let manifest = Manifest {
        format: 1,
        machine_name: view.row.machine_name.clone(),
        title: view.row.title.clone(),
        auto_attach: view.row.auto_attach,
        settings: serde_json::from_value(view.row.settings_decl.clone()).unwrap_or_default(),
        messages: serde_json::from_value(view.row.messages.clone()).unwrap_or_default(),
        modules: view
            .modules
            .iter()
            .map(|module| ManifestModule {
                name: module.name.clone(),
                kind: module.kind.clone(),
                file: format!("modules/{}.{}", module.name, module.kind),
            })
            .collect(),
    };
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("manifest.json", options)
        .map_err(|e| Error::Internal(format!("the archive cannot be written: {e}")))?;
    zip.write_all(
        serde_json::to_string_pretty(&manifest)
            .unwrap_or_default()
            .as_bytes(),
    )
    .map_err(|e| Error::Internal(format!("the archive cannot be written: {e}")))?;
    for module in &view.modules {
        zip.start_file(format!("modules/{}.{}", module.name, module.kind), options)
            .map_err(|e| Error::Internal(format!("the archive cannot be written: {e}")))?;
        zip.write_all(module.effective_text().as_bytes())
            .map_err(|e| Error::Internal(format!("the archive cannot be written: {e}")))?;
    }
    let bytes = zip
        .finish()
        .map_err(|e| Error::Internal(format!("the archive cannot be written: {e}")))?
        .into_inner();
    Ok((view.row.machine_name.clone(), bytes))
}

/// A problem with an imported archive; `aut_package_too_large` for a cap, the message for the
/// rest.
#[derive(Debug)]
pub enum ImportError {
    TooLarge,
    Invalid(String),
    Database(Error),
}

impl ImportError {
    fn invalid(message: impl Into<String>) -> Self {
        ImportError::Invalid(message.into())
    }
}

/// The import of one set (AUT-030): a zip of a manifest and one file per module replaces the set
/// of the same machine name — its attachments and per-project state stay. Caps: the archive, the
/// entry count and one module's size. Rights: the edit right of the set being replaced, or
/// `system.write` when it is attached nowhere (ACC-043).
pub async fn import(
    pool: &PgPool,
    actor: UserId,
    viewer: &Access,
    archive: &[u8],
) -> Result<SetView, ImportError> {
    if archive.len() as u64 > MAX_ARCHIVE {
        return Err(ImportError::TooLarge);
    }
    let cursor = std::io::Cursor::new(archive);
    let mut zip = zip::ZipArchive::new(cursor)
        .map_err(|e| ImportError::invalid(format!("not a zip archive: {e}")))?;
    if zip.len() > MAX_MODULES + 1 {
        return Err(ImportError::TooLarge);
    }
    let manifest_bytes = read_entry(&mut zip, "manifest.json")?;
    let manifest: Manifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| ImportError::invalid(format!("the manifest is not readable: {e}")))?;
    if manifest.format != 1 {
        return Err(ImportError::invalid(
            "the manifest format is not one this server speaks",
        ));
    }
    let machine_name = automation::machine_name(&manifest.machine_name, "machine name")
        .map_err(|e| ImportError::invalid(e.message))?;
    let title = title_of(&manifest.title).map_err(|e| ImportError::invalid(e.message))?;
    for setting in &manifest.settings {
        setting
            .validate()
            .map_err(|e| ImportError::invalid(e.message))?;
    }
    if manifest.modules.len() > MAX_MODULES {
        return Err(ImportError::TooLarge);
    }
    let mut modules: Vec<(String, ModuleKind, String)> = Vec::with_capacity(manifest.modules.len());
    for entry in &manifest.modules {
        let name = automation::machine_name(&entry.name, "module name")
            .map_err(|e| ImportError::invalid(e.message))?;
        let kind = ModuleKind::parse(&entry.kind)
            .ok_or_else(|| ImportError::invalid(format!("unknown module kind: {}", entry.kind)))?;
        let text_bytes = read_entry(&mut zip, &entry.file)?;
        if text_bytes.len() > automation::MAX_MODULE_TEXT {
            return Err(ImportError::TooLarge);
        }
        let text = String::from_utf8(text_bytes)
            .map_err(|_| ImportError::invalid(format!("the module {name} is not UTF-8 text")))?;
        let text = module_text(&text).map_err(|e| ImportError::invalid(e.message))?;
        modules.push((name, kind, text));
    }
    import_stored(pool, actor, viewer, machine_name, title, manifest, modules)
        .await
        .map_err(ImportError::Database)
}

/// What an import leaves in the database: one transaction around the whole replacement.
#[allow(clippy::too_many_arguments)]
async fn import_stored(
    pool: &PgPool,
    actor: UserId,
    viewer: &Access,
    machine_name: String,
    title: String,
    manifest: Manifest,
    modules: Vec<(String, ModuleKind, String)>,
) -> Result<SetView, Error> {
    let mut tx = pool.begin().await?;
    let existing = store::by_machine_name(&mut *tx, &machine_name).await?;
    let id = match existing {
        Some(row) => {
            if row.built_in {
                return Err(Error::Conflict(
                    "a built-in set cannot be replaced by an import; edit or restore it",
                ));
            }
            require_edit(&mut tx, viewer, &row).await?;
            store::update(
                &mut tx,
                row.id,
                Some(&title),
                if viewer.has(Permission::SystemWrite) {
                    manifest.auto_attach.into()
                } else {
                    None
                },
                Some(&manifest.settings),
                Some(
                    &serde_json::to_value(&manifest.messages)
                        .unwrap_or(Json::Object(Default::default())),
                ),
                actor,
            )
            .await?;
            // Modules the archive no longer names go; the rest are written anew.
            for module in store::modules(&mut *tx, row.id).await? {
                if !modules.iter().any(|(name, _, _)| *name == module.name) {
                    store::delete_module(&mut tx, row.id, &module.name).await?;
                }
            }
            row.id
        }
        None => {
            viewer.require(Permission::SystemWrite)?;
            store::insert(
                &mut tx,
                &store::NewRuleSet {
                    machine_name: &machine_name,
                    title: &title,
                    settings_decl: &manifest.settings,
                    messages: serde_json::to_value(&manifest.messages)
                        .unwrap_or(Json::Object(Default::default())),
                    created_by: actor,
                },
            )
            .await
            .map_err(taken(machine_name.clone()))?
        }
    };
    for (name, kind, text) in &modules {
        store::put_module(&mut tx, id, false, name, *kind, text, actor)
            .await
            .map_err(taken(name.clone()))?;
    }
    // The imported texts compile like a save: problems ride the answer (the attach that may
    // follow still refuses a set that does not compile, AUT-014).
    let stored = store::modules(&mut *tx, id).await?;
    compile_saving(&mut tx, id, &stored).await?;
    audit(
        &mut tx,
        actor,
        "automation.rule_set_imported",
        json!({ "id": id, "machine_name": machine_name, "modules": modules.len() }),
    )
    .await?;
    tx.commit().await?;
    get(pool, viewer, id).await
}

/// Ensures the system automation user (AUT-016) and the shipped sets (AUT-029) exist: called at
/// startup, and by the setup wizard's completion. `true` when the account was created.
/// The login of the automation account (AUT-016): hidden from pickers and lists, full
/// permissions, the actor of every scheduled run.
pub const SYSTEM_LOGIN: &str = "automation";

pub async fn ensure_system(db: &PgPool) -> Result<bool, Error> {
    let mut tx = db.begin().await?;
    let created = match users::lock_builtin(&mut tx, users::Builtin::Automation).await? {
        Some(_) => false,
        None => {
            let id = users::insert(
                &mut tx,
                &users::NewUser {
                    username: SYSTEM_LOGIN,
                    full_name: "Automation",
                    email: None,
                    builtin: Some(users::Builtin::Automation),
                    disabled: false,
                    invited: false,
                },
            )
            .await?;
            let role = roles::builtin_id(&mut *tx, PredefinedRole::SystemAdmin.key())
                .await?
                .ok_or(Error::Internal(
                    "the system administrator role is missing".to_owned(),
                ))?;
            assignments::insert(&mut tx, role, Holder::User(id), None, None).await?;
            true
        }
    };
    store::seed_builtins(&mut tx).await?;
    tx.commit().await?;
    Ok(created)
}

// --- the rights of ACC-043 ---

/// A set the caller may read, or "not found".
async fn load_readable(
    conn: &mut PgConnection,
    viewer: &Access,
    id: i64,
) -> Result<store::RuleSetRow, Error> {
    let row = store::by_id(&mut *conn, id)
        .await?
        .ok_or(Error::NotFound("no such rule set"))?;
    let readable = readable_ids(conn, viewer, std::slice::from_ref(&row)).await?;
    if readable.contains(&row.id) {
        Ok(row)
    } else {
        Err(Error::NotFound("no such rule set"))
    }
}

/// Which of these sets the caller may read: `automation.read` in any active project a set is
/// attached to; a system writer reads all, unattached sets included.
async fn readable_ids(
    conn: &mut PgConnection,
    viewer: &Access,
    rows: &[store::RuleSetRow],
) -> Result<Vec<i64>, Error> {
    if viewer.has(Permission::SystemWrite) {
        return Ok(rows.iter().map(|row| row.id).collect());
    }
    let attached = match viewer.projects_with(Permission::AutomationRead) {
        prostor_domain::access::Projects::All => store::attached_sets(&mut *conn).await?,
        prostor_domain::access::Projects::Only(projects) => {
            store::attached_to_any(&mut *conn, &projects).await?
        }
    };
    Ok(rows
        .iter()
        .map(|row| row.id)
        .filter(|id| attached.contains(id))
        .collect())
}

/// The edit right of ACC-043: `automation.update` in every active attached project; a system
/// writer may always edit; a set attached nowhere needs the global right.
async fn require_edit(
    conn: &mut PgConnection,
    viewer: &Access,
    row: &store::RuleSetRow,
) -> Result<(), Error> {
    if viewer.has(Permission::SystemWrite) {
        return Ok(());
    }
    let attached = store::attachments(&mut *conn, row.id).await?;
    let active: Vec<ProjectId> = attached
        .into_iter()
        .filter(|(_, archived)| !archived)
        .map(|(project, _)| project)
        .collect();
    if active.is_empty() {
        viewer.require(Permission::SystemWrite)?;
    }
    for project in active {
        viewer.require_at(Permission::AutomationUpdate, Scope::Project(project))?;
    }
    Ok(())
}

// --- small helpers ---

async fn lock(conn: &mut PgConnection, id: i64) -> Result<store::RuleSetRow, Error> {
    let row = sqlx::query_as!(
        store::RuleSetRow,
        "select id, machine_name, title, built_in, auto_attach, settings_decl, messages,
                created_by, created_at, updated_by, updated_at, shipped_digest
         from rule_sets where id = $1 for update",
        id
    )
    .fetch_optional(conn)
    .await?
    .ok_or(Error::NotFound("no such rule set"))?;
    Ok(row)
}

async fn lock_project(
    conn: &mut PgConnection,
    viewer: &Access,
    project: ProjectId,
) -> Result<Project, Error> {
    let project = projects::lock(conn, project)
        .await?
        .ok_or(Error::NotFound("no such project"))?;
    if !crate::projects::can_see(viewer, &project) {
        return Err(Error::NotFound("no such project"));
    }
    Ok(project)
}

/// Whether a built-in set's effective definition still matches its shipped digest (AUT-029).
pub fn modified(row: &store::RuleSetRow, modules: &[store::ModuleRow]) -> bool {
    if !row.built_in {
        return false;
    }
    let effective: Vec<_> = modules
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
    let messages: Vec<(String, Vec<(String, String)>)> =
        automation::builtin::catalogs_from_json(&row.messages);
    let digest = prostor_domain::automation::builtin::effective_digest(
        &row.machine_name,
        &row.title,
        row.auto_attach,
        &effective,
        &settings,
        &messages,
    );
    row.shipped_digest.as_deref() != Some(digest.as_str())
}

/// Builds the answer views: modules inlined, attachments and the caller's edit right.
async fn views(
    conn: &mut PgConnection,
    viewer: &Access,
    rows: impl Iterator<Item = store::RuleSetRow>,
) -> Result<Vec<SetView>, Error> {
    let mut result: Vec<SetView> = Vec::new();
    for row in rows {
        let modules = store::modules(&mut *conn, row.id).await?;
        let attached = store::attachments(&mut *conn, row.id).await?;
        let can_update = can_update(viewer, &attached);
        let outcome = compile_of(row.id, &modules);
        result.push(SetView {
            modified: modified(&row, &modules),
            row,
            modules,
            attached,
            outcome,
            can_update,
            needs: Vec::new(),
        });
    }
    // AUT-018: the needs-setup badge, per attached active project. One resolver serves every
    // set and project of the answer; sets without requirements resolve nothing.
    if !needs::none(result.iter().map(|view| view.outcome.as_ref()))
        || needs::machines(result.iter().map(|view| view.outcome.as_ref()))
    {
        let all = result
            .iter()
            .flat_map(|view| view.outcome.declarations.values().map(|d| &d.requirements))
            .collect::<Vec<_>>();
        let mut resolver = needs::Resolver::new(conn, all.into_iter()).await?;
        for view in &mut result {
            let active: Vec<ProjectId> = view
                .attached
                .iter()
                .filter(|(_, archived)| !archived)
                .map(|(project, _)| *project)
                .collect();
            for project in active {
                for need in resolver
                    .set(conn, &view.outcome, &view.modules, project)
                    .await?
                {
                    view.needs.push(SetNeed {
                        project,
                        module: need.module,
                        unmet: need.unmet,
                    });
                }
            }
        }
    }
    Ok(result)
}

/// The edit right without another database round: a system writer always, otherwise
/// `automation.update` in every active attached project.
fn can_update(viewer: &Access, attached: &[(ProjectId, bool)]) -> bool {
    if viewer.has(Permission::SystemWrite) {
        return true;
    }
    let active: Vec<ProjectId> = attached
        .iter()
        .filter(|(_, archived)| !archived)
        .map(|(project, _)| *project)
        .collect();
    !active.is_empty()
        && active
            .iter()
            .all(|project| viewer.has_in(Permission::AutomationUpdate, *project))
}

fn read_entry(
    zip: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>,
    name: &str,
) -> Result<Vec<u8>, ImportError> {
    use std::io::Read;
    let mut entry = zip
        .by_name(name)
        .map_err(|_| ImportError::invalid(format!("the archive holds no {name}")))?;
    let mut bytes = Vec::with_capacity(entry.size() as usize);
    entry
        .read_to_end(&mut bytes)
        .map_err(|e| ImportError::invalid(format!("the entry {name} cannot be read: {e}")))?;
    Ok(bytes)
}

fn invalid(rejection: prostor_domain::validation::Rejection) -> Error {
    Error::Invalid(vec![prostor_domain::validation::FieldProblem {
        path: "value".to_owned(),
        problem: rejection.problem,
        message: rejection.message,
    }])
}

/// Maps a unique-constraint violation to a `taken` field problem.
fn taken(name: String) -> impl Fn(sqlx::Error) -> Error {
    move |error: sqlx::Error| {
        let constraint = prostor_store::unique_violation(&error);
        if matches!(
            constraint,
            Some(store::MACHINE_NAME_KEY) | Some(store::MODULE_NAME_KEY)
        ) {
            Error::Invalid(vec![prostor_domain::validation::FieldProblem {
                path: "machine_name".to_owned(),
                problem: prostor_domain::validation::Problem::Taken,
                message: format!("another set or module already uses the name {name}"),
            }])
        } else {
            error.into()
        }
    }
}

async fn audit(
    conn: &mut PgConnection,
    actor: UserId,
    action: &str,
    details: Json,
) -> Result<(), Error> {
    audit::record(conn, Actor::User(actor), action, "automation", details).await?;
    Ok(())
}

fn key_str(set: i64, project: Option<ProjectId>, key: &str) -> String {
    match project {
        Some(project) => format!("rule_setting:{set}:{project}:{key}"),
        None => format!("rule_setting:{set}:{key}"),
    }
}
