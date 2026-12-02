//! `/rule-sets`: the automation packages of the admin area and the project «Правила» tab
//! (AUT-001, AUT-020, AUT-021, AUT-028, AUT-030, step 2.3 §5.1). The rights are ACC-043, in
//! `prostor_service::automation`; the log is AUT-115's console.

use std::collections::HashMap;

use axum::extract::{Multipart, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use prostor_api::accounts::UserRef;
use prostor_api::automation::{
    ActionAnswer, ActionInput, ActionItem, ActionList, ActionRun, ActionTargetKind as ApiTarget,
    FixInput, FixView, ModuleKind as ApiKind, ModulePut, NewRuleSet, ProjectModuleView,
    ProjectRuleSetView, ProjectRuleSetsView, RuleLogEntry, RuleLogView, RuleModuleView,
    RuleNeedView, RuleProblem, RuleSetList, RuleSetNeed, RuleSetPatch, RuleSetProjectPatch,
    RuleSetView, SettingDecl, SettingInput, SettingScope as ApiScope, SettingValue, SettingsPut,
    SettingsView,
};
use prostor_api::error::ErrorBody;
use prostor_domain::UserId;
use prostor_domain::auth::Scope;
use prostor_domain::automation::{ModuleKind, SettingScope};
use prostor_service::automation::action::Target;
use prostor_service::automation::{self as service, SettingInput as ServiceSetting};
use prostor_store::automation::{ModuleRow, ModuleState};
use prostor_store::users as store_users;

use crate::AppState;
use crate::access::Viewer;
use crate::auth::require_scope;
use crate::error::{ApiError, JsonBody, json};
use crate::issues::placeholder;
use crate::present::{rule_messages, user_ref};

fn kind(kind: ModuleKind) -> ApiKind {
    match kind {
        ModuleKind::OnChange => ApiKind::OnChange,
        ModuleKind::OnSchedule => ApiKind::OnSchedule,
        ModuleKind::Action => ApiKind::Action,
        ModuleKind::StateMachine => ApiKind::StateMachine,
        ModuleKind::Helper => ApiKind::Helper,
    }
}

fn kind_of(row: &ModuleRow) -> ApiKind {
    row.kind().map_or(ApiKind::Helper, kind)
}

/// One unmet requirement as the endpoints say it (AUT-018).
fn need_view(unmet: &prostor_domain::automation::requirements::Unmet) -> RuleNeedView {
    use prostor_domain::automation::requirements::Unmet as Need;
    // The time-tracking need names nothing: an empty alias, as the other kinds lend one.
    let empty = String::new();
    let (kind, alias, name, field, field_kind, multi, id, inward) = match unmet {
        Need::Field {
            alias,
            name,
            kind,
            multi,
        } => (
            "field",
            alias,
            name.clone(),
            None,
            Some(kind.key().to_owned()),
            Some(*multi),
            None,
            None,
        ),
        Need::Value { alias, field, name } => (
            "value",
            alias,
            name.clone(),
            Some(field.clone()),
            None,
            None,
            None,
            None,
        ),
        Need::User { alias, login } => (
            "user",
            alias,
            Some(login.clone()),
            None,
            None,
            None,
            None,
            None,
        ),
        Need::Group { alias, name } => (
            "group",
            alias,
            Some(name.clone()),
            None,
            None,
            None,
            None,
            None,
        ),
        Need::Project { alias, name } => (
            "project",
            alias,
            Some(name.clone()),
            None,
            None,
            None,
            None,
            None,
        ),
        Need::Issue { alias, id } => ("issue", alias, None, None, None, None, Some(*id), None),
        Need::Tag { alias, name } => (
            "tag",
            alias,
            Some(name.clone()),
            None,
            None,
            None,
            None,
            None,
        ),
        Need::Search { alias, name } => (
            "search",
            alias,
            Some(name.clone()),
            None,
            None,
            None,
            None,
            None,
        ),
        Need::TimeTracking => ("time-tracking", &empty, None, None, None, None, None, None),
        Need::Link {
            alias,
            outward,
            inward,
        } => (
            "link",
            alias,
            Some(outward.clone()),
            None,
            None,
            None,
            None,
            inward.clone(),
        ),
    };
    RuleNeedView {
        kind: kind.to_owned(),
        alias: alias.to_owned(),
        name,
        field,
        field_kind,
        multi,
        id,
        inward,
        fixable: unmet.fixable(),
    }
}

fn setting_decl(decl: &prostor_domain::automation::SettingDecl) -> SettingDecl {
    SettingDecl {
        key: decl.key.clone(),
        scope: match decl.scope {
            SettingScope::Global => ApiScope::Global,
            SettingScope::Project => ApiScope::Project,
        },
        kind: decl.kind.clone(),
        secret: decl.secret,
    }
}

/// The authors of these sets' modules as the caller sees them (AUT-112): one query, not one
/// per module; an account that is gone stands in as deleted.
async fn module_authors(
    state: &AppState,
    viewer: &Viewer,
    sets: &[service::SetView],
) -> Result<HashMap<UserId, UserRef>, ApiError> {
    let mut ids: Vec<UserId> = sets
        .iter()
        .flat_map(|view| view.modules.iter().map(|module| module.updated_by))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    let names = state.names();
    let mut authors = HashMap::new();
    if !ids.is_empty() {
        for user in store_users::get_many(&state.db, &ids).await? {
            authors.insert(user.id, user_ref(&names, &viewer.access, &user));
        }
    }
    for id in ids {
        authors.entry(id).or_insert_with(|| placeholder(id));
    }
    Ok(authors)
}

/// One set's answer, with the authors of its modules.
async fn set_answer(
    state: &AppState,
    viewer: &Viewer,
    view: &service::SetView,
) -> Result<RuleSetView, ApiError> {
    let authors = module_authors(state, viewer, std::slice::from_ref(view)).await?;
    Ok(set_view(view, &authors))
}

/// One set as the endpoints answer it: modules inlined with their authors, attachments and
/// the caller's edit right.
fn set_view(view: &service::SetView, authors: &HashMap<UserId, UserRef>) -> RuleSetView {
    let row = &view.row;
    RuleSetView {
        id: row.id,
        machine_name: row.machine_name.clone(),
        title: row.title.clone(),
        built_in: row.built_in,
        modified: view.modified,
        auto_attach: row.auto_attach,
        settings: serde_json::from_value::<Vec<prostor_domain::automation::SettingDecl>>(
            row.settings_decl.clone(),
        )
        .unwrap_or_default()
        .iter()
        .map(setting_decl)
        .collect(),
        modules: view
            .modules
            .iter()
            .map(|module| RuleModuleView {
                id: module.id,
                name: module.name.clone(),
                kind: kind_of(module),
                text: module.effective_text().to_owned(),
                overridden: module.override_text.is_some(),
                problems: view
                    .outcome
                    .problems
                    .iter()
                    .filter(|problem| problem.module == module.name)
                    .map(|problem| RuleProblem {
                        line: problem.line,
                        message: problem.message.clone(),
                    })
                    .collect(),
                updated_at: module.updated_at,
                updated_by: authors
                    .get(&module.updated_by)
                    .cloned()
                    .unwrap_or_else(|| placeholder(module.updated_by)),
            })
            .collect(),
        attached: view.attached.iter().map(|(project, _)| *project).collect(),
        needs: view
            .needs
            .iter()
            .map(|need| RuleSetNeed {
                project: need.project,
                module: need.module.clone(),
                unmet: need.unmet.iter().map(need_view).collect(),
            })
            .collect(),
        can_update: view.can_update,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

/// The set list of the admin area (AUT-024): every set the caller may read.
#[utoipa::path(
    get,
    path = "/rule-sets",
    operation_id = "list_rule_sets",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    responses(
        (status = OK, description = "The rule sets the caller may read", body = RuleSetList),
        (status = FORBIDDEN, description = "No tracker access", body = ErrorBody),
    ),
)]
pub async fn list(State(state): State<AppState>, viewer: Viewer) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let sets = service::list(&state.db, &viewer.access).await?;
    let authors = module_authors(&state, &viewer, &sets).await?;
    Ok(json(
        StatusCode::OK,
        RuleSetList {
            items: sets.iter().map(|set| set_view(set, &authors)).collect(),
        },
    ))
}

/// Creates a set (AUT-001): a machine name and a title. A set is attached nowhere at first, so
/// this takes the low-level admin right (ACC-043).
#[utoipa::path(
    post,
    path = "/rule-sets",
    operation_id = "create_rule_set",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    request_body = NewRuleSet,
    responses(
        (status = CREATED, description = "The new set", body = RuleSetView),
        (status = BAD_REQUEST, description = "Invalid values", body = ErrorBody),
        (status = FORBIDDEN, description = "No `system.write`", body = ErrorBody),
        (status = CONFLICT, description = "The machine name is taken", body = ErrorBody),
    ),
)]
pub async fn create(
    State(state): State<AppState>,
    viewer: Viewer,
    JsonBody(input): JsonBody<NewRuleSet>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let actor = viewer.access.user();
    let created = service::create(
        &state.db,
        actor,
        &viewer.access,
        &input.machine_name,
        &input.title,
    )
    .await?;
    Ok(json(
        StatusCode::CREATED,
        set_answer(&state, &viewer, &created).await?,
    ))
}

/// One set with its modules (§5.1).
#[utoipa::path(
    get,
    path = "/rule-sets/{id}",
    operation_id = "get_rule_set",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Set ID")),
    responses(
        (status = OK, description = "The set", body = RuleSetView),
        (status = NOT_FOUND, description = "No such set, or not readable", body = ErrorBody),
    ),
)]
pub async fn get(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let found = service::get(&state.db, &viewer.access, id).await?;
    Ok(json(
        StatusCode::OK,
        set_answer(&state, &viewer, &found).await?,
    ))
}

/// Changes a set's title or its auto-attach flag (AUT-021); edits take effect at once (AUT-028).
#[utoipa::path(
    patch,
    path = "/rule-sets/{id}",
    operation_id = "update_rule_set",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Set ID")),
    request_body = RuleSetPatch,
    responses(
        (status = OK, description = "The set", body = RuleSetView),
        (status = FORBIDDEN, description = "Missing rights (ACC-043)", body = ErrorBody),
        (status = NOT_FOUND, description = "No such set", body = ErrorBody),
    ),
)]
pub async fn update(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    JsonBody(input): JsonBody<RuleSetPatch>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let actor = viewer.access.user();
    let updated = service::update(
        &state.db,
        actor,
        &viewer.access,
        id,
        input.title,
        input.auto_attach,
    )
    .await?;
    Ok(json(
        StatusCode::OK,
        set_answer(&state, &viewer, &updated).await?,
    ))
}

/// Deletes a set with everything of it (AUT-028): the edit right in every active attached
/// project. Deleted rules are gone from all projects at once.
#[utoipa::path(
    delete,
    path = "/rule-sets/{id}",
    operation_id = "delete_rule_set",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Set ID")),
    responses(
        (status = NO_CONTENT, description = "The set is gone"),
        (status = FORBIDDEN, description = "Missing rights in an attached project", body = ErrorBody),
        (status = CONFLICT, description = "A built-in set is not deleted", body = ErrorBody),
        (status = NOT_FOUND, description = "No such set", body = ErrorBody),
    ),
)]
pub async fn delete(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let actor = viewer.access.user();
    service::delete(&state.db, actor, &viewer.access, id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Writes one module (AUT-028): a rule or a helper, by name. Saving is compilation-checked from
/// 2.3a-2 on (AUT-014); the change reaches every attached project at once.
#[utoipa::path(
    put,
    path = "/rule-sets/{id}/modules/{name}",
    operation_id = "put_rule_module",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "Set ID"),
        ("name" = String, Path, description = "Module name"),
    ),
    request_body = ModulePut,
    responses(
        (status = OK, description = "The set with the module", body = RuleSetView),
        (status = BAD_REQUEST, description = "Invalid name or text", body = ErrorBody),
        (status = FORBIDDEN, description = "Missing rights (ACC-043)", body = ErrorBody),
        (status = NOT_FOUND, description = "No such set", body = ErrorBody),
    ),
)]
pub async fn put_module(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, name)): Path<(i64, String)>,
    JsonBody(input): JsonBody<ModulePut>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let kind = match input.kind {
        ApiKind::OnChange => ModuleKind::OnChange,
        ApiKind::OnSchedule => ModuleKind::OnSchedule,
        ApiKind::Action => ModuleKind::Action,
        ApiKind::StateMachine => ModuleKind::StateMachine,
        ApiKind::Helper => ModuleKind::Helper,
    };
    let actor = viewer.access.user();
    let saved = service::put_module(
        &state.db,
        actor,
        &viewer.access,
        id,
        &name,
        kind,
        &input.text,
    )
    .await?;
    Ok(json(
        StatusCode::OK,
        set_answer(&state, &viewer, &saved).await?,
    ))
}

/// Deletes one module from every attached project with it (AUT-028).
#[utoipa::path(
    delete,
    path = "/rule-sets/{id}/modules/{name}",
    operation_id = "delete_rule_module",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "Set ID"),
        ("name" = String, Path, description = "Module name"),
    ),
    responses(
        (status = NO_CONTENT, description = "The module is gone"),
        (status = FORBIDDEN, description = "Missing rights (ACC-043)", body = ErrorBody),
        (status = CONFLICT, description = "A built-in module is not deleted", body = ErrorBody),
        (status = NOT_FOUND, description = "No such set or module", body = ErrorBody),
    ),
)]
pub async fn delete_module(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, name)): Path<(i64, String)>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let actor = viewer.access.user();
    service::delete_module(&state.db, actor, &viewer.access, id, &name).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Attaches a set to a project (AUT-020): all its rules come enabled; per-rule toggles are local.
#[utoipa::path(
    post,
    path = "/rule-sets/{id}/projects",
    operation_id = "attach_rule_set",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Set ID")),
    request_body = prostor_api::automation::AttachInput,
    responses(
        (status = NO_CONTENT, description = "The set is attached"),
        (status = FORBIDDEN, description = "No `project.update` there", body = ErrorBody),
        (status = CONFLICT, description = "No rule module to attach", body = ErrorBody),
        (status = NOT_FOUND, description = "No such set or project", body = ErrorBody),
    ),
)]
pub async fn attach(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    JsonBody(input): JsonBody<prostor_api::automation::AttachInput>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let actor = viewer.access.user();
    service::attach(&state.db, actor, &viewer.access, id, input.project).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Detaches a set from a project (AUT-020): the project's per-rule state goes with it.
#[utoipa::path(
    delete,
    path = "/rule-sets/{id}/projects/{project_id}",
    operation_id = "detach_rule_set",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "Set ID"),
        ("project_id" = i64, Path, description = "Project ID"),
    ),
    responses(
        (status = NO_CONTENT, description = "The set is detached"),
        (status = FORBIDDEN, description = "No `project.update` there", body = ErrorBody),
        (status = NOT_FOUND, description = "No such set or project", body = ErrorBody),
    ),
)]
pub async fn detach(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, project)): Path<(i64, i64)>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let actor = viewer.access.user();
    service::detach(&state.db, actor, &viewer.access, id, project).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// One module's toggle or the on-change order in one project (AUT-020, AUT-026).
#[utoipa::path(
    patch,
    path = "/rule-sets/{id}/projects/{project_id}",
    operation_id = "patch_rule_set_project",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "Set ID"),
        ("project_id" = i64, Path, description = "Project ID"),
    ),
    request_body = RuleSetProjectPatch,
    responses(
        (status = NO_CONTENT, description = "The change is stored"),
        (status = BAD_REQUEST, description = "A module is named twice", body = ErrorBody),
        (status = FORBIDDEN, description = "No `project.update` there", body = ErrorBody),
        (status = CONFLICT, description = "The order is not every on-change module", body = ErrorBody),
        (status = NOT_FOUND, description = "No such set, project or module", body = ErrorBody),
    ),
)]
pub async fn patch_project(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, project)): Path<(i64, i64)>,
    JsonBody(input): JsonBody<RuleSetProjectPatch>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let module = match (&input.module, input.enabled) {
        (Some(name), Some(enabled)) => Some((name.as_str(), enabled)),
        (Some(_), None) => {
            return Err(ApiError::invalid(vec![
                prostor_api::error::FieldError::new(
                    "enabled",
                    "required",
                    "Say which state the module takes: enabled is required with module",
                ),
            ]));
        }
        (None, _) => None,
    };
    let order = input.order.as_deref();
    if module.is_some() && order.is_some() {
        return Err(ApiError::invalid(vec![
            prostor_api::error::FieldError::new(
                "order",
                "unknown",
                "One change per request: module with enabled, or order",
            ),
        ]));
    }
    if module.is_none() && order.is_none() {
        return Err(ApiError::invalid(vec![
            prostor_api::error::FieldError::new(
                "module",
                "required",
                "Nothing to change: module with enabled, or order",
            ),
        ]));
    }
    let actor = viewer.access.user();
    service::patch_project(&state.db, actor, &viewer.access, id, project, module, order).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Auto-fix in one project (AUT-019): creates the missing fields, values and link types the
/// set's rules lack there; what stays manual answers in the remaining needs.
#[utoipa::path(
    post,
    path = "/rule-sets/{id}/projects/{project_id}/fix",
    operation_id = "fix_rule_set_project",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "Set ID"),
        ("project_id" = i64, Path, description = "Project ID"),
    ),
    request_body = FixInput,
    responses(
        (status = OK, description = "The fix ran; what still stands", body = FixView),
        (status = BAD_REQUEST, description = "A fix key names nothing", body = ErrorBody),
        (status = FORBIDDEN, description = "No `project.update` there", body = ErrorBody),
        (status = CONFLICT, description = "A value's field is not in the project", body = ErrorBody),
        (status = NOT_FOUND, description = "No such set or project", body = ErrorBody),
    ),
)]
pub async fn fix(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, project)): Path<(i64, i64)>,
    JsonBody(input): JsonBody<FixInput>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let fix = input.fix;
    let actor = viewer.access.user();
    let remaining = service::fix(
        &state.db,
        actor,
        &viewer.access,
        id,
        project,
        fix.as_deref(),
    )
    .await?;
    Ok(json(
        StatusCode::OK,
        FixView {
            needs: remaining
                .into_iter()
                .map(|need| RuleSetNeed {
                    project: need.project,
                    module: need.module,
                    unmet: need.unmet.iter().map(need_view).collect(),
                })
                .collect(),
        },
    ))
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ScopeParams {
    /// The project of a project-scoped setting; absent reads and writes the global scope.
    project: Option<i64>,
}

/// The console's page of the rule log (AUT-115): its filters and the page before.
#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct LogParams {
    /// Only this module's lines, by name; absent is every module's.
    module: Option<String>,
    /// Only the lines of one level — `error`, `warn` or `info`; absent is every level.
    level: Option<String>,
    /// `next_cursor` of the previous log page.
    cursor: Option<i64>,
}

/// The levels a log line has, as `rule_log.level` checks them.
const LOG_LEVELS: [&str; 3] = ["error", "warn", "info"];

/// A scope's settings (AUT-054): values and which keys hold a secret — never the secret.
#[utoipa::path(
    get,
    path = "/rule-sets/{id}/settings",
    operation_id = "get_rule_settings",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "Set ID"),
        ScopeParams,
    ),
    responses(
        (status = OK, description = "The settings", body = SettingsView),
        (status = NOT_FOUND, description = "No such set or project", body = ErrorBody),
    ),
)]
pub async fn settings(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    Query(scope): Query<ScopeParams>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let values = service::settings(&state.db, &viewer.access, id, scope.project).await?;
    Ok(json(
        StatusCode::OK,
        SettingsView {
            values: values
                .into_iter()
                .map(|row| SettingValue {
                    key: row.key,
                    value: (!row.has_secret).then_some(row.value),
                    secret_set: row.has_secret,
                })
                .collect(),
        },
    ))
}

/// Writes a scope's settings (AUT-054); a secret is sealed and never read back.
#[utoipa::path(
    put,
    path = "/rule-sets/{id}/settings",
    operation_id = "put_rule_settings",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "Set ID"),
        ScopeParams,
    ),
    request_body = SettingsPut,
    responses(
        (status = OK, description = "The settings after the change", body = SettingsView),
        (status = FORBIDDEN, description = "Missing rights (ACC-043)", body = ErrorBody),
        (status = NOT_FOUND, description = "No such set or project", body = ErrorBody),
    ),
)]
pub async fn put_settings(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    Query(scope): Query<ScopeParams>,
    JsonBody(input): JsonBody<SettingsPut>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let values: Vec<(String, ServiceSetting)> = input
        .values
        .into_iter()
        .map(|value: SettingInput| {
            let stored = match (value.secret, value.value) {
                (Some(secret), _) => ServiceSetting::Secret(secret),
                (None, Some(value)) => ServiceSetting::Plain(value),
                (None, None) => ServiceSetting::Plain(serde_json::Value::Null),
            };
            (value.key, stored)
        })
        .collect();
    let actor = viewer.access.user();
    let answer = service::put_settings(
        &state.db,
        actor,
        &viewer.access,
        id,
        scope.project,
        &values,
        state.settings.secret_key(),
    )
    .await?;
    Ok(json(
        StatusCode::OK,
        SettingsView {
            values: answer
                .into_iter()
                .map(|row| SettingValue {
                    key: row.key,
                    value: (!row.has_secret).then_some(row.value),
                    secret_set: row.has_secret,
                })
                .collect(),
        },
    ))
}

/// The rule log of a set, newest first (AUT-115).
#[utoipa::path(
    get,
    path = "/rule-sets/{id}/log",
    operation_id = "get_rule_log",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "Set ID"),
        LogParams,
    ),
    responses(
        (status = OK, description = "The log lines", body = RuleLogView),
        (status = NOT_FOUND, description = "No such set", body = ErrorBody),
    ),
)]
pub async fn log(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    Query(query): Query<LogParams>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    if query
        .level
        .as_deref()
        .is_some_and(|level| !LOG_LEVELS.contains(&level))
    {
        return Err(ApiError::invalid(vec![
            prostor_api::error::FieldError::new(
                "level",
                "invalid",
                format!("level must be one of {}", LOG_LEVELS.join(", ")),
            ),
        ]));
    }
    let limit = service::LOG_PAGE;
    let lines = service::log_of(
        &state.db,
        &viewer.access,
        id,
        query.module.as_deref(),
        query.level.as_deref(),
        query.cursor,
    )
    .await?;
    let next = (lines.len() as i64 == limit)
        .then(|| lines.last().map(|line| line.id))
        .flatten();
    let items: Vec<RuleLogEntry> = lines
        .into_iter()
        .map(|line| RuleLogEntry {
            id: line.id,
            module: line.module,
            project: line.project_id,
            level: line.level,
            message: line.message,
            created_at: line.created_at,
        })
        .collect();
    Ok(json(
        StatusCode::OK,
        RuleLogView {
            items,
            next_cursor: next,
        },
    ))
}

/// Clears a set's rule log (AUT-115).
#[utoipa::path(
    delete,
    path = "/rule-sets/{id}/log",
    operation_id = "clear_rule_log",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Set ID")),
    responses(
        (status = NO_CONTENT, description = "The log is empty"),
        (status = FORBIDDEN, description = "Missing rights (ACC-043)", body = ErrorBody),
        (status = NOT_FOUND, description = "No such set", body = ErrorBody),
    ),
)]
pub async fn clear_log(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let actor = viewer.access.user();
    service::clear_log(&state.db, actor, &viewer.access, id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Restores built-in sets to their shipped definitions (AUT-029): custom changes are lost.
/// An empty list restores every modified built-in.
#[utoipa::path(
    post,
    path = "/rule-sets/restore",
    operation_id = "restore_rule_sets",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    request_body = prostor_api::automation::RestoreInput,
    responses(
        (status = OK, description = "The sets are as shipped again", body = prostor_api::automation::RestoreAnswer),
        (status = FORBIDDEN, description = "Missing rights (ACC-043)", body = ErrorBody),
        (status = NOT_FOUND, description = "No such set", body = ErrorBody),
        (status = CONFLICT, description = "A named set is not built in", body = ErrorBody),
    ),
)]
pub async fn restore(
    State(state): State<AppState>,
    viewer: Viewer,
    JsonBody(input): JsonBody<prostor_api::automation::RestoreInput>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let actor = viewer.access.user();
    let restored = service::restore(&state.db, actor, &viewer.access, &input.sets).await?;
    Ok(json(
        StatusCode::OK,
        prostor_api::automation::RestoreAnswer { restored },
    ))
}

/// The export of one set (AUT-030): a zip of a manifest and one file per module. Secrets stay.
#[utoipa::path(
    get,
    path = "/rule-sets/{id}/export",
    operation_id = "export_rule_set",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Set ID")),
    responses(
        (status = OK, description = "The set as a zip archive", content_type = "application/zip"),
        (status = NOT_FOUND, description = "No such set", body = ErrorBody),
    ),
)]
pub async fn export(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let (name, bytes) = service::export(&state.db, &viewer.access, id).await?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=\"{name}.zip\"")
            .parse()
            .unwrap_or_else(|_| header::HeaderValue::from_static("attachment")),
    );
    headers.insert(header::CONTENT_LENGTH, bytes.len().into());
    Ok(([(header::CONTENT_TYPE, "application/zip")], headers, bytes).into_response())
}

/// The import of one set (AUT-030): one zip = one set, replacing the set of the same machine
/// name. Caps: the archive size, the entry count and one module's size.
#[utoipa::path(
    post,
    path = "/rule-sets/import",
    operation_id = "import_rule_set",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    request_body(content_type = "multipart/form-data", content = Vec<u8>),
    responses(
        (status = CREATED, description = "The imported set", body = RuleSetView),
        (status = BAD_REQUEST, description = "The archive is not a readable set", body = ErrorBody),
        (status = FORBIDDEN, description = "Missing rights (ACC-043)", body = ErrorBody),
        (status = PAYLOAD_TOO_LARGE, description = "A cap is exceeded", body = ErrorBody),
        (status = CONFLICT, description = "The set is built in", body = ErrorBody),
    ),
)]
pub async fn import(
    State(state): State<AppState>,
    viewer: Viewer,
    mut multipart: Multipart,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let mut archive: Option<Vec<u8>> = None;
    while let Some(field) = multipart.next_field().await.map_err(|error| {
        ApiError::invalid(vec![prostor_api::error::FieldError::new(
            "archive",
            "invalid",
            error.to_string(),
        )])
    })? {
        let bytes = field.bytes().await.map_err(|error| {
            ApiError::new(
                prostor_api::error::ErrorCode::PayloadTooLarge,
                error.to_string(),
            )
        })?;
        if archive.is_none() && !bytes.is_empty() {
            archive = Some(bytes.to_vec());
        }
    }
    let archive = archive.ok_or_else(|| {
        ApiError::invalid(vec![prostor_api::error::FieldError::new(
            "archive",
            "required",
            "The archive file of the set is missing",
        )])
    })?;
    let actor = viewer.access.user();
    match service::import(&state.db, actor, &viewer.access, &archive).await {
        Ok(imported) => Ok(json(
            StatusCode::CREATED,
            set_answer(&state, &viewer, &imported).await?,
        )),
        Err(service::ImportError::TooLarge) => Err(ApiError::new(
            prostor_api::error::ErrorCode::AutPackageTooLarge,
            "The package is over a cap: 64 MB archive, 256 entries, 512 KB per module",
        )),
        Err(service::ImportError::Invalid(message)) => Err(ApiError::invalid(vec![
            prostor_api::error::FieldError::new("archive", "invalid", message),
        ])),
        Err(service::ImportError::Database(error)) => Err(error.into()),
    }
}

/// The attached sets of the project «Правила» tab (AUT-025), with the per-module state.
#[utoipa::path(
    get,
    path = "/projects/{id}/rule-sets",
    operation_id = "list_project_rule_sets",
    tag = "projects",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Project ID")),
    responses(
        (status = OK, description = "The attached sets", body = ProjectRuleSetsView),
        (status = FORBIDDEN, description = "No tracker access", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ),
)]
pub async fn project_sets(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let (sets, version) = service::project_sets(&state.db, &viewer.access, id).await?;
    let items: Vec<ProjectRuleSetView> = sets
        .into_iter()
        .map(|set| {
            let states: Vec<&ModuleState> = set.states.iter().collect();
            ProjectRuleSetView {
                id: set.row.id,
                machine_name: set.row.machine_name.clone(),
                title: set.row.title.clone(),
                built_in: set.row.built_in,
                modified: service::modified(&set.row, &set.modules),
                auto_attach: set.row.auto_attach,
                updated_at: set.row.updated_at,
                modules: set
                    .modules
                    .iter()
                    .map(|module| {
                        let state = states.iter().find(|s| s.module_id == module.id);
                        ProjectModuleView {
                            unmet: set
                                .unmet
                                .iter()
                                .find(|need| need.module_id == module.id)
                                .map(|need| need.unmet.iter().map(need_view).collect())
                                .unwrap_or_default(),
                            name: module.name.clone(),
                            kind: kind_of(module),
                            enabled: state.is_none_or(|state| state.enabled),
                            position: state.and_then(|state| state.position),
                        }
                    })
                    .collect(),
            }
        })
        .collect();
    Ok(json(StatusCode::OK, ProjectRuleSetsView { items, version }))
}

/// The action rules the caller may run over an issue, its comments and attachments (AUT-007,
/// AUT-008): the items of the entity's «Ещё» menu.
#[utoipa::path(
    get,
    path = "/issues/{id}/actions",
    operation_id = "issue_actions",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Issue ID")),
    responses(
        (status = OK, description = "The actions", body = ActionList),
        (status = NOT_FOUND, description = "No such issue", body = ErrorBody),
    ),
)]
pub async fn actions(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let items = service::action::listed(&state.db, &viewer.access, id)
        .await?
        .into_iter()
        .map(|item| ActionItem {
            word: item.word,
            title: item.title,
            input: item.input.map(|asked| ActionInput {
                kind: asked.kind,
                label: asked.label,
            }),
        })
        .collect();
    Ok(json(StatusCode::OK, ActionList { items }))
}

/// Runs one action over the issue, one of its comments or one of its attachments (AUT-007–
/// AUT-009): the entity menus' call. What the rules said rides the answer as every mutating
/// answer does (D-048).
#[utoipa::path(
    post,
    path = "/issues/{id}/actions",
    operation_id = "run_action",
    tag = "automation",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Issue ID")),
    request_body = ActionRun,
    responses(
        (status = OK, description = "Whether the action applied, and what the rules said",
            body = ActionAnswer),
        (status = BAD_REQUEST, description = "Malformed call", body = ErrorBody),
        (status = FORBIDDEN, description = "No right to change the issue; or the action asks
            for a value, or got one of the wrong shape", body = ErrorBody),
        (status = NOT_FOUND, description = "No such issue, comment or attachment",
            body = ErrorBody),
    ),
)]
pub async fn run_action(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    JsonBody(input): JsonBody<ActionRun>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerWrite)?;
    let target = match input.target {
        None => Target::Issue(id),
        Some(target) => match target.kind {
            ApiTarget::Issue => Target::Issue(target.id),
            ApiTarget::Comment => Target::Comment(target.id),
            ApiTarget::Attachment => Target::Attachment(target.id),
        },
    };
    let answer = service::action::run_within_issue(
        &state.db,
        &viewer.access,
        id,
        target,
        &input.word,
        input.input,
    )
    .await?;
    Ok(json(
        StatusCode::OK,
        ActionAnswer {
            applied: answer.applied,
            messages: rule_messages(&answer.messages),
        },
    ))
}
