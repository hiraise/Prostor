//! The lists a time entry may carry (TIME-017…TIME-026): `/time-attributes`, the global lists
//! with their values and the projects that offer them, and the side of one project — its
//! tracking settings (TIME-009…TIME-013) and the lists it offers. The entries arrive with part
//! 2.4a-4.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use prostor_api::admin::{AdminJobState, JobProgress};
use prostor_api::error::ErrorBody;
use prostor_api::fields::UsedIn;
use prostor_api::page::{Page, PageQuery};
use prostor_api::projects::ProjectRef;
use prostor_api::time::{
    NewProjectTimeAttribute, NewProjectTimeValue, NewTimeAttribute, NewTimeValue,
    ProjectTimeValuePatch, TimeAbilities, TimeAttribute, TimeAttributeBuiltin, TimeAttributePatch,
    TimeAttributeProjects, TimeAttributeRef, TimeAttributeSummary, TimeAttributesPatch,
    TimeBalance, TimeImpactQuery, TimeOffered, TimePurgeImpact, TimeSetupJob, TimeTracking,
    TimeTrackingPatch, TimeTrackingView, TimeValue, TimeValueMove, TimeValuePatch,
    TimeValuesSwitch,
};
use prostor_domain::auth::Scope;
use prostor_domain::time::rights::Abilities;
use prostor_service::projects::can_see;
use prostor_service::time::attributes::{self, Row, Summary, ValueInput, ValuePatch};
use prostor_service::time::{project, tracking};
use prostor_store::jobs::JobState;
use prostor_store::time::{Attribute, Value};

use crate::AppState;
use crate::access::Viewer;
use crate::auth::require_scope;
use crate::error::{ApiError, JsonBody, QueryParams, json};
use crate::present::project_ref;

const ATTRIBUTES_MAX_LIMIT: u32 = 200;

fn builtin(key: Option<&str>) -> Option<TimeAttributeBuiltin> {
    match key {
        Some("work_type") => Some(TimeAttributeBuiltin::WorkType),
        _ => None,
    }
}

fn value_ref(value: &Value) -> TimeValue {
    TimeValue {
        id: value.id,
        name: value.name.clone(),
        color: value.color,
        archived: value.is_archived(),
    }
}

fn summary(row: &Summary) -> TimeAttributeSummary {
    TimeAttributeSummary {
        id: row.attribute.id,
        name: row.attribute.name.clone(),
        builtin: builtin(row.attribute.builtin.as_deref()),
        archived: row.attribute.is_archived(),
        values: row.values,
        projects: row.projects,
        version: i64::from(row.attribute.version),
    }
}

fn attribute(row: &Row, viewer: &prostor_domain::access::Access) -> TimeAttribute {
    TimeAttribute {
        id: row.attribute.id,
        name: row.attribute.name.clone(),
        builtin: builtin(row.attribute.builtin.as_deref()),
        archived: row.attribute.is_archived(),
        values: row.values.iter().map(value_ref).collect(),
        projects: row
            .projects
            .iter()
            .filter(|project| can_see(viewer, project))
            .map(project_ref)
            .collect(),
        version: i64::from(row.attribute.version),
    }
}

/// A page of attributes by name.
#[utoipa::path(
    get,
    path = "/time-attributes",
    operation_id = "list_time_attributes",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(PageQuery),
    responses(
        (status = OK, description = "A page of lists, archived ones included", body = Page<TimeAttributeSummary>),
        (status = FORBIDDEN, description = "No `system.read`", body = ErrorBody),
    ),
)]
pub async fn list_attributes(
    State(state): State<AppState>,
    viewer: Viewer,
    QueryParams(query): QueryParams<PageQuery>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminRead)?;
    let page = query
        .resolve::<(String, i64)>(ATTRIBUTES_MAX_LIMIT)
        .map_err(ApiError::invalid)?;
    let rows = attributes::list(
        &state.db,
        &viewer.access,
        page.after.clone(),
        page.fetch_limit(),
    )
    .await?;
    let summaries: Vec<TimeAttributeSummary> = rows.iter().map(summary).collect();
    Ok(json(
        StatusCode::OK,
        Page::from_rows(summaries, page.limit, |row: &TimeAttributeSummary| {
            (row.name.to_lowercase(), row.id)
        }),
    ))
}

/// Creates a list with its first values (TIME-019).
#[utoipa::path(
    post,
    path = "/time-attributes",
    operation_id = "create_time_attribute",
    tag = "time",
    security(("session" = []), ("token" = [])),
    request_body = NewTimeAttribute,
    responses(
        (status = CREATED, description = "The list", body = TimeAttribute),
        (status = BAD_REQUEST, description = "Invalid or taken names, an unknown `after`", body = ErrorBody),
        (status = FORBIDDEN, description = "No `system.write`", body = ErrorBody),
    ),
)]
pub async fn create_attribute(
    State(state): State<AppState>,
    viewer: Viewer,
    JsonBody(request): JsonBody<NewTimeAttribute>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let row = attributes::create(
        &state.db,
        &viewer.access,
        &request.name,
        request
            .values
            .into_iter()
            .map(|value| ValueInput {
                name: value.name,
                color: value.color,
            })
            .collect(),
    )
    .await?;
    Ok(json(StatusCode::CREATED, attribute(&row, &viewer.access)))
}

/// One list with its values and projects.
#[utoipa::path(
    get,
    path = "/time-attributes/{id}",
    operation_id = "get_time_attribute",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "List ID")),
    responses(
        (status = OK, description = "The list", body = TimeAttribute),
        (status = FORBIDDEN, description = "No `system.read`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list", body = ErrorBody),
    ),
)]
pub async fn get_attribute(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminRead)?;
    let row = attributes::get(&state.db, &viewer.access, id).await?;
    Ok(json(StatusCode::OK, attribute(&row, &viewer.access)))
}

/// Renames a list (TIME-020). The built-in one may be renamed too.
#[utoipa::path(
    patch,
    path = "/time-attributes/{id}",
    operation_id = "update_time_attribute",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "List ID")),
    request_body = TimeAttributePatch,
    responses(
        (status = OK, description = "The list now", body = TimeAttribute),
        (status = BAD_REQUEST, description = "Invalid or taken name", body = ErrorBody),
        (status = FORBIDDEN, description = "No `system.write`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list", body = ErrorBody),
        (status = CONFLICT, description = "Changed meanwhile", body = ErrorBody),
    ),
)]
pub async fn update_attribute(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    JsonBody(request): JsonBody<TimeAttributePatch>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let row = attributes::rename(
        &state.db,
        &viewer.access,
        id,
        &request.name,
        request.version,
    )
    .await?;
    Ok(json(StatusCode::OK, attribute(&row, &viewer.access)))
}

/// What deleting the list takes off the entries (TIME-021).
#[utoipa::path(
    get,
    path = "/time-attributes/{id}/impact",
    operation_id = "get_time_attribute_impact",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "List ID")),
    responses(
        (status = OK, description = "What would be removed", body = TimePurgeImpact),
        (status = FORBIDDEN, description = "No `system.read`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list", body = ErrorBody),
    ),
)]
pub async fn attribute_impact(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminRead)?;
    let usage = attributes::impact(&state.db, &viewer.access, id).await?;
    Ok(json(
        StatusCode::OK,
        TimePurgeImpact {
            entries: usage.entries,
            projects: usage.projects,
        },
    ))
}

/// Deletes a list everywhere (TIME-021): a job takes its values off the entries in batches.
#[utoipa::path(
    delete,
    path = "/time-attributes/{id}",
    operation_id = "delete_time_attribute",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "List ID")),
    responses(
        (status = ACCEPTED, description = "The purge started"),
        (status = FORBIDDEN, description = "No `system.write`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list", body = ErrorBody),
        (status = CONFLICT, description = "The built-in work type is never deleted", body = ErrorBody),
    ),
)]
pub async fn delete_attribute(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    attributes::delete(&state.db, &viewer.access, id).await?;
    Ok(StatusCode::ACCEPTED.into_response())
}

/// Puts a list into the archive: offered nowhere from now on, entries keep their values.
#[utoipa::path(
    post,
    path = "/time-attributes/{id}/archive",
    operation_id = "archive_time_attribute",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "List ID")),
    responses(
        (status = OK, description = "The list now", body = TimeAttribute),
        (status = FORBIDDEN, description = "No `system.write`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list", body = ErrorBody),
        (status = CONFLICT, description = "The built-in work type is never archived", body = ErrorBody),
    ),
)]
pub async fn archive_attribute(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let row = attributes::archive(&state.db, &viewer.access, id, true).await?;
    Ok(json(StatusCode::OK, attribute(&row, &viewer.access)))
}

/// Takes a list out of the archive.
#[utoipa::path(
    post,
    path = "/time-attributes/{id}/restore",
    operation_id = "restore_time_attribute",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "List ID")),
    responses(
        (status = OK, description = "The list now", body = TimeAttribute),
        (status = FORBIDDEN, description = "No `system.write`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list", body = ErrorBody),
    ),
)]
pub async fn restore_attribute(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let row = attributes::archive(&state.db, &viewer.access, id, false).await?;
    Ok(json(StatusCode::OK, attribute(&row, &viewer.access)))
}

/// Adds a value to a list (TIME-020); every project that has the list offers it at once.
#[utoipa::path(
    post,
    path = "/time-attributes/{id}/values",
    operation_id = "add_time_value",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "List ID")),
    request_body = NewTimeValue,
    responses(
        (status = OK, description = "The list now", body = TimeAttribute),
        (status = BAD_REQUEST, description = "Invalid or taken name, an unknown `after`", body = ErrorBody),
        (status = FORBIDDEN, description = "No `system.write`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list", body = ErrorBody),
    ),
)]
pub async fn add_value(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    JsonBody(request): JsonBody<NewTimeValue>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let row = attributes::add_value(
        &state.db,
        &viewer.access,
        id,
        ValueInput {
            name: request.name,
            color: request.color,
        },
        request.after,
    )
    .await?;
    Ok(json(StatusCode::OK, attribute(&row, &viewer.access)))
}

/// Changes the name or the color of a value (TIME-020).
#[utoipa::path(
    patch,
    path = "/time-attributes/{id}/values/{value_id}",
    operation_id = "update_time_value",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "List ID"),
        ("value_id" = i64, Path, description = "Value ID"),
    ),
    request_body = TimeValuePatch,
    responses(
        (status = OK, description = "The list now", body = TimeAttribute),
        (status = BAD_REQUEST, description = "Invalid or taken name, a color out of the palette", body = ErrorBody),
        (status = FORBIDDEN, description = "No `system.write`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list or value", body = ErrorBody),
        (status = CONFLICT, description = "Changed meanwhile", body = ErrorBody),
    ),
)]
pub async fn update_value(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, value_id)): Path<(i64, i64)>,
    JsonBody(request): JsonBody<TimeValuePatch>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let row = attributes::update_value(
        &state.db,
        &viewer.access,
        id,
        value_id,
        ValuePatch {
            name: request.name,
            color: request.color,
        },
        request.version,
    )
    .await?;
    Ok(json(StatusCode::OK, attribute(&row, &viewer.access)))
}

/// Moves a value right after another one, or first (TIME-020).
#[utoipa::path(
    post,
    path = "/time-attributes/{id}/values/order",
    operation_id = "move_time_value",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "List ID")),
    request_body = TimeValueMove,
    responses(
        (status = OK, description = "The list now", body = TimeAttribute),
        (status = BAD_REQUEST, description = "A value after itself, or an unknown `after`", body = ErrorBody),
        (status = FORBIDDEN, description = "No `system.write`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list or value", body = ErrorBody),
    ),
)]
pub async fn move_value(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    JsonBody(request): JsonBody<TimeValueMove>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let row = attributes::move_value(
        &state.db,
        &viewer.access,
        id,
        request.value_id,
        request.after,
    )
    .await?;
    Ok(json(StatusCode::OK, attribute(&row, &viewer.access)))
}

/// Puts a value into the archive: offered nowhere from now on, entries keep it.
#[utoipa::path(
    post,
    path = "/time-attributes/{id}/values/{value_id}/archive",
    operation_id = "archive_time_value",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "List ID"),
        ("value_id" = i64, Path, description = "Value ID"),
    ),
    responses(
        (status = OK, description = "The list now", body = TimeAttribute),
        (status = FORBIDDEN, description = "No `system.write`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list or value", body = ErrorBody),
    ),
)]
pub async fn archive_value(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, value_id)): Path<(i64, i64)>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let row = attributes::archive_value(&state.db, &viewer.access, id, value_id, true).await?;
    Ok(json(StatusCode::OK, attribute(&row, &viewer.access)))
}

/// Takes a value out of the archive.
#[utoipa::path(
    post,
    path = "/time-attributes/{id}/values/{value_id}/restore",
    operation_id = "restore_time_value",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "List ID"),
        ("value_id" = i64, Path, description = "Value ID"),
    ),
    responses(
        (status = OK, description = "The list now", body = TimeAttribute),
        (status = FORBIDDEN, description = "No `system.write`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list or value", body = ErrorBody),
    ),
)]
pub async fn restore_value(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, value_id)): Path<(i64, i64)>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let row = attributes::archive_value(&state.db, &viewer.access, id, value_id, false).await?;
    Ok(json(StatusCode::OK, attribute(&row, &viewer.access)))
}

/// What deleting the value takes off the entries (TIME-025).
#[utoipa::path(
    get,
    path = "/time-attributes/{id}/values/{value_id}/impact",
    operation_id = "get_time_value_impact",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "List ID"),
        ("value_id" = i64, Path, description = "Value ID"),
    ),
    responses(
        (status = OK, description = "What would be removed", body = TimePurgeImpact),
        (status = FORBIDDEN, description = "No `system.read`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list or value", body = ErrorBody),
    ),
)]
pub async fn value_impact(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, value_id)): Path<(i64, i64)>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminRead)?;
    let usage = attributes::value_impact(&state.db, &viewer.access, id, value_id).await?;
    Ok(json(
        StatusCode::OK,
        TimePurgeImpact {
            entries: usage.entries,
            projects: usage.projects,
        },
    ))
}

/// Deletes a value everywhere (TIME-025): a job takes it off the entries in batches.
#[utoipa::path(
    delete,
    path = "/time-attributes/{id}/values/{value_id}",
    operation_id = "delete_time_value",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "List ID"),
        ("value_id" = i64, Path, description = "Value ID"),
    ),
    responses(
        (status = ACCEPTED, description = "The purge started"),
        (status = FORBIDDEN, description = "No `system.write`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list or value", body = ErrorBody),
    ),
)]
pub async fn delete_value(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, value_id)): Path<(i64, i64)>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    attributes::delete_value(&state.db, &viewer.access, id, value_id).await?;
    Ok(StatusCode::ACCEPTED.into_response())
}

/// The projects that offer a list.
#[utoipa::path(
    get,
    path = "/time-attributes/{id}/projects",
    operation_id = "list_time_attribute_projects",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "List ID")),
    responses(
        (status = OK, description = "Projects", body = UsedIn),
        (status = FORBIDDEN, description = "No `system.read`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list", body = ErrorBody),
    ),
)]
pub async fn attribute_projects(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminRead)?;
    let found = attributes::projects(&state.db, &viewer.access, id).await?;
    let total = found.len();
    let items: Vec<ProjectRef> = found
        .iter()
        .filter(|project| can_see(&viewer.access, project))
        .map(project_ref)
        .collect();
    let hidden = i64::try_from(total - items.len()).unwrap_or(i64::MAX);
    Ok(json(StatusCode::OK, UsedIn { items, hidden }))
}

/// Offers a list to these projects and to no others (TIME-019, TIME-024).
#[utoipa::path(
    put,
    path = "/time-attributes/{id}/projects",
    operation_id = "set_time_attribute_projects",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "List ID")),
    request_body = TimeAttributeProjects,
    responses(
        (status = OK, description = "The list now", body = TimeAttribute),
        (status = FORBIDDEN, description = "No `system.write`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such list, or a project that is gone or being deleted", body = ErrorBody),
        (status = CONFLICT, description = "The built-in work type stays in a project with tracking on", body = ErrorBody),
    ),
)]
pub async fn set_attribute_projects(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    JsonBody(request): JsonBody<TimeAttributeProjects>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let row = attributes::set_projects(&state.db, &viewer.access, id, request.ids).await?;
    Ok(json(StatusCode::OK, attribute(&row, &viewer.access)))
}

// --- The project side (part 2.4a-3): the tracking settings and the lists the project offers.

fn abilities(can: &Abilities) -> TimeAbilities {
    TimeAbilities {
        log: can.log,
        log_for_others: can.log_for_others,
        read: can.read,
        edit_own: can.edit_own,
        edit_any: can.edit_any,
    }
}

fn attribute_ref(attribute: &Attribute) -> TimeAttributeRef {
    TimeAttributeRef {
        id: attribute.id,
        name: attribute.name.clone(),
        builtin: builtin(attribute.builtin.as_deref()),
    }
}

/// The settings as the tab and the log dialog read them.
fn tracking_view(view: &tracking::View) -> TimeTrackingView {
    TimeTrackingView {
        tracking: TimeTracking {
            enabled: view.tracking.enabled,
            estimation_field_id: view.tracking.estimation_field_id,
            spent_field_id: view.tracking.spent_field_id,
        },
        setup_job: view.setup_job.as_ref().map(|job| TimeSetupJob {
            id: job.id,
            state: match job.state {
                JobState::Queued => AdminJobState::Queued,
                JobState::Running => AdminJobState::Running,
                JobState::Finished => AdminJobState::Finished,
                JobState::Failed => AdminJobState::Failed,
                JobState::Cancelled => AdminJobState::Cancelled,
            },
            progress: JobProgress {
                done: job.progress_done,
                total: job.progress_total,
            },
            cancel_requested: job.cancel_requested,
        }),
        attributes: view
            .lists
            .iter()
            .map(|list| TimeOffered {
                attribute: attribute_ref(&list.attribute),
                values: list.values.iter().map(value_ref).collect(),
            })
            .collect(),
        available: view.available.iter().map(attribute_ref).collect(),
        can: abilities(&view.can),
        version: view.version,
    }
}

/// The tracking settings of a project (TIME-009): the switch, the two fields, the job while it
/// converts the project, the lists the project offers with the values a new entry may carry,
/// and what the caller may do. Anyone who sees the project reads (TIME-045).
#[utoipa::path(
    get,
    path = "/projects/{id}/time-tracking",
    operation_id = "project_time_tracking",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Project ID")),
    responses(
        (status = OK, description = "The settings, the lists and the caller's abilities", body = TimeTrackingView),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ),
)]
pub async fn project_tracking(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let view = tracking::get(&state.db, &viewer.access, id).await?;
    Ok(json(StatusCode::OK, tracking_view(&view)))
}

/// Changes the settings (TIME-009…TIME-013): the switch and the two fields. Needs
/// `project.update`, an active project and its version; a change answers the new view. Turning
/// the switch on, or choosing another spent field, queues the conversion of the project.
#[utoipa::path(
    put,
    path = "/projects/{id}/time-tracking",
    operation_id = "update_project_time_tracking",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Project ID")),
    request_body = TimeTrackingPatch,
    responses(
        (status = OK, description = "The settings after the change", body = TimeTrackingView),
        (status = BAD_REQUEST, description = "A field is not a duration field of the project, no spent field to switch on with", body = ErrorBody),
        (status = FORBIDDEN, description = "No `project.update`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
        (status = CONFLICT, description = "Archived, or a stale version", body = ErrorBody),
    ),
)]
pub async fn update_tracking(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    JsonBody(request): JsonBody<TimeTrackingPatch>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let view = tracking::set(
        &state.db,
        &viewer.access,
        id,
        tracking::Change {
            enabled: request.enabled,
            estimation_field_id: request.estimation_field_id,
            spent_field_id: request.spent_field_id,
        },
        request.version,
    )
    .await?;
    Ok(json(StatusCode::OK, tracking_view(&view)))
}

/// What a spent field holds in the project before it becomes computed (TIME-011): the answer
/// the tab shows before it turns the switch on. Anyone who sees the project reads.
#[utoipa::path(
    get,
    path = "/projects/{id}/time-tracking/impact",
    operation_id = "project_time_tracking_impact",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Project ID"), TimeImpactQuery),
    responses(
        (status = OK, description = "The issues with a value and their minutes", body = TimeBalance),
        (status = BAD_REQUEST, description = "Not a duration field of the project", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ),
)]
pub async fn tracking_impact(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    QueryParams(query): QueryParams<TimeImpactQuery>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let balance = tracking::impact(&state.db, &viewer.access, id, query.spent_field).await?;
    Ok(json(
        StatusCode::OK,
        TimeBalance {
            issues: balance.issues,
            minutes: balance.minutes,
        },
    ))
}

/// Offers lists to the project and stops offering others (TIME-023, TIME-024). Needs
/// `project.update`.
#[utoipa::path(
    put,
    path = "/projects/{id}/time-attributes",
    operation_id = "set_project_time_attributes",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Project ID")),
    request_body = TimeAttributesPatch,
    responses(
        (status = OK, description = "The settings with the lists after the change", body = TimeTrackingView),
        (status = FORBIDDEN, description = "No `project.update`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or list", body = ErrorBody),
        (status = CONFLICT, description = "Archived project, an archived list, or the built-in work type leaves a project with tracking on", body = ErrorBody),
    ),
)]
pub async fn set_project_attributes(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    JsonBody(request): JsonBody<TimeAttributesPatch>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let view =
        project::set_attributes(&state.db, &viewer.access, id, request.add, request.remove).await?;
    Ok(json(StatusCode::OK, tracking_view(&view)))
}

/// Creates a list from the project (TIME-022): global from birth and offered to the project at
/// once. A project administrator does this with `project.update`.
#[utoipa::path(
    post,
    path = "/projects/{id}/time-attributes",
    operation_id = "create_project_time_attribute",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Project ID")),
    request_body = NewProjectTimeAttribute,
    responses(
        (status = CREATED, description = "The settings with the new list offered", body = TimeTrackingView),
        (status = BAD_REQUEST, description = "Invalid or taken names, a color out of the palette", body = ErrorBody),
        (status = FORBIDDEN, description = "No `project.update`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project", body = ErrorBody),
    ),
)]
pub async fn create_project_attribute(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    JsonBody(request): JsonBody<NewProjectTimeAttribute>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let view = project::create(
        &state.db,
        &viewer.access,
        id,
        &request.name,
        request
            .values
            .into_iter()
            .map(|value| ValueInput {
                name: value.name,
                color: value.color,
            })
            .collect(),
    )
    .await?;
    Ok(json(StatusCode::CREATED, tracking_view(&view)))
}

/// Switches global values of a list the project offers on and off (TIME-018). Needs
/// `project.update`.
#[utoipa::path(
    put,
    path = "/projects/{id}/time-attributes/{attribute_id}/values",
    operation_id = "set_project_time_values",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "Project ID"),
        ("attribute_id" = i64, Path, description = "List ID"),
    ),
    request_body = TimeValuesSwitch,
    responses(
        (status = OK, description = "The settings after the change", body = TimeTrackingView),
        (status = FORBIDDEN, description = "No `project.update`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project, list or value", body = ErrorBody),
        (status = CONFLICT, description = "Archived project", body = ErrorBody),
    ),
)]
pub async fn set_project_values(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, attribute_id)): Path<(i64, i64)>,
    JsonBody(request): JsonBody<TimeValuesSwitch>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let view = project::set_values(
        &state.db,
        &viewer.access,
        id,
        attribute_id,
        request.on,
        request.off,
    )
    .await?;
    Ok(json(StatusCode::OK, tracking_view(&view)))
}

/// Adds a value of the project's own to a list it offers (TIME-018). Needs `project.update`.
#[utoipa::path(
    post,
    path = "/projects/{id}/time-attributes/{attribute_id}/values",
    operation_id = "add_project_time_value",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "Project ID"),
        ("attribute_id" = i64, Path, description = "List ID"),
    ),
    request_body = NewProjectTimeValue,
    responses(
        (status = CREATED, description = "The settings with the new value", body = TimeTrackingView),
        (status = BAD_REQUEST, description = "An invalid or taken name, a color out of the palette", body = ErrorBody),
        (status = FORBIDDEN, description = "No `project.update`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project or list", body = ErrorBody),
    ),
)]
pub async fn add_project_value(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, attribute_id)): Path<(i64, i64)>,
    JsonBody(request): JsonBody<NewProjectTimeValue>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let view = project::add_value(
        &state.db,
        &viewer.access,
        id,
        attribute_id,
        ValueInput {
            name: request.name,
            color: request.color,
        },
    )
    .await?;
    Ok(json(StatusCode::CREATED, tracking_view(&view)))
}

/// Changes a value of the project's own — its name or its color (TIME-018). Needs
/// `project.update`.
#[utoipa::path(
    patch,
    path = "/projects/{id}/time-values/{value_id}",
    operation_id = "update_project_time_value",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "Project ID"),
        ("value_id" = i64, Path, description = "Value ID"),
    ),
    request_body = ProjectTimeValuePatch,
    responses(
        (status = OK, description = "The settings after the change", body = TimeTrackingView),
        (status = BAD_REQUEST, description = "An invalid or taken name, a color out of the palette", body = ErrorBody),
        (status = FORBIDDEN, description = "No `project.update`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project, or not a value of this project", body = ErrorBody),
    ),
)]
pub async fn update_project_value(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, value_id)): Path<(i64, i64)>,
    JsonBody(request): JsonBody<ProjectTimeValuePatch>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    let view = project::update_value(
        &state.db,
        &viewer.access,
        id,
        value_id,
        ValuePatch {
            name: request.name,
            color: request.color,
        },
    )
    .await?;
    Ok(json(StatusCode::OK, tracking_view(&view)))
}

/// What deleting a value of the project's own takes off the entries (TIME-025). Anyone who sees
/// the project reads.
#[utoipa::path(
    get,
    path = "/projects/{id}/time-values/{value_id}/impact",
    operation_id = "project_time_value_impact",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "Project ID"),
        ("value_id" = i64, Path, description = "Value ID"),
    ),
    responses(
        (status = OK, description = "Entries that lose the value, and their projects", body = TimePurgeImpact),
        (status = NOT_FOUND, description = "No such project, or not a value of this project", body = ErrorBody),
    ),
)]
pub async fn project_value_impact(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, value_id)): Path<(i64, i64)>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let usage = project::value_impact(&state.db, &viewer.access, id, value_id).await?;
    Ok(json(
        StatusCode::OK,
        TimePurgeImpact {
            entries: usage.entries,
            projects: usage.projects,
        },
    ))
}

/// Deletes a value of the project's own (TIME-025): the job `time.purge` takes it off the
/// entries. Needs `project.update`.
#[utoipa::path(
    delete,
    path = "/projects/{id}/time-values/{value_id}",
    operation_id = "delete_project_time_value",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(
        ("id" = i64, Path, description = "Project ID"),
        ("value_id" = i64, Path, description = "Value ID"),
    ),
    responses(
        (status = ACCEPTED, description = "The purge is queued"),
        (status = FORBIDDEN, description = "No `project.update`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such project, or not a value of this project", body = ErrorBody),
    ),
)]
pub async fn delete_project_value(
    State(state): State<AppState>,
    viewer: Viewer,
    Path((id, value_id)): Path<(i64, i64)>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::AdminWrite)?;
    project::delete_value(&state.db, &viewer.access, id, value_id).await?;
    Ok(StatusCode::ACCEPTED.into_response())
}

// ---- Time entries (TIME-014, TIME-027…TIME-033, TIME-037, TIME-041), and the drafts of the
// log-time form

use prostor_api::issues::HistoryOrigin;
use prostor_api::time::{
    IssueRef, IssueTime, NewTimeEntries, NewTimeEntry, TimeAttributeValue, TimeEntriesQuery,
    TimeEntry, TimeEntryBatch, TimeEntryDeletion, TimeEntryDraft, TimeEntryDraftInput,
    TimeEntryDraftRecord, TimeEntryIds, TimeEntryKind, TimeEntryPatch, TimeValueRef, Totals,
};
use prostor_domain::IssueId;
use prostor_domain::issues::readable_id;
use prostor_service::time::entries::{self, Many};
use prostor_service::time::rollup;
use prostor_store::time::entries::{Draft, Entry, EntryValue};
use time::OffsetDateTime;

use crate::issues::origin;
use crate::present::{text_refs, user_ref};

const ENTRIES_MAX_LIMIT: u32 = entries::PAGE_MAX;

/// The time of one issue in full, as the issue page reads it.
pub(crate) fn issue_time(time: &rollup::Time) -> IssueTime {
    IssueTime {
        tracking: TimeTracking {
            enabled: time.tracking.enabled,
            estimation_field_id: time.tracking.estimation_field_id,
            spent_field_id: time.tracking.spent_field_id,
        },
        can: abilities(&time.can),
        has_entries: time.has_entries,
        subtasks: time.subtasks.map(|sums| Totals {
            estimation: sums.estimation,
            spent: sums.spent,
            remaining: sums.remaining,
            underestimation: sums.underestimation,
        }),
    }
}

fn origin_kind(origin: &str) -> HistoryOrigin {
    match origin {
        "api" => HistoryOrigin::Api,
        "system" => HistoryOrigin::System,
        "rule" => HistoryOrigin::Rule,
        _ => HistoryOrigin::Web,
    }
}

fn attribute_value(value: &EntryValue) -> TimeAttributeValue {
    TimeAttributeValue {
        attribute: TimeAttributeRef {
            id: value.attribute_id,
            name: value.attribute_name.clone(),
            builtin: builtin(value.attribute_builtin.as_deref()),
        },
        value: TimeValueRef {
            id: value.value_id,
            name: value.value_name.clone(),
            color: value.color,
            archived: value.archived_at.is_some(),
        },
    }
}

/// One entry with what its answer names; `None` for an entry whose issue went missing.
pub(crate) fn entry(
    state: &AppState,
    viewer: &prostor_domain::access::Access,
    many: &Many,
    e: &Entry,
) -> Option<TimeEntry> {
    let d = &many.described;
    let (issue, project) = d.issue(e.issue_id)?;
    let person = |id| {
        d.user(id)
            .map(|user| user_ref(&state.names(), viewer, user))
            .unwrap_or_else(|| crate::issues::placeholder(id))
    };
    let deleted = e.is_deleted();
    Some(TimeEntry {
        id: e.id,
        issue: IssueRef {
            id: e.issue_id,
            // An entry never sits on a draft, which has no readable ID.
            readable_id: issue
                .number
                .map(|number| readable_id(&project.key, number))
                .unwrap_or_default(),
            summary: issue.summary.clone(),
            project: project_ref(project),
        },
        author: person(e.author_id),
        creator: person(e.creator_id),
        date: e.date,
        minutes: e.minutes,
        kind: if e.is_balance() {
            TimeEntryKind::Balance
        } else {
            TimeEntryKind::Work
        },
        entry_type: e
            .type_id
            .and_then(|id| d.types.iter().find(|value| value.id == id))
            .map(|value| TimeValueRef {
                id: value.id,
                name: value.name.clone(),
                color: value.color,
                archived: value.is_archived(),
            }),
        attributes: d.values_of(e.id).map(attribute_value).collect(),
        description: (!deleted).then(|| e.description.clone()).flatten(),
        html: if deleted {
            String::new()
        } else {
            e.html.clone()
        },
        refs: (!deleted).then(|| {
            text_refs(
                &state.names(),
                viewer,
                &state.signer(),
                &d.refs,
                &e.mentioned_users,
                &e.issue_tokens,
                &[],
            )
        }),
        origin: origin_kind(&e.origin),
        created_at: e.created_at,
        updated_at: e.updated_at,
        deleted: e.deleted_at.map(|at| TimeEntryDeletion {
            at,
            by: e.deleted_by.map(person),
        }),
        version: e.version,
    })
}

fn entries_of(
    state: &AppState,
    viewer: &prostor_domain::access::Access,
    many: &Many,
) -> Vec<TimeEntry> {
    many.entries
        .iter()
        .filter_map(|e| entry(state, viewer, many, e))
        .collect()
}

fn new_entry(record: NewTimeEntry, caller: i64) -> entries::NewEntry {
    entries::NewEntry {
        date: record.date,
        minutes: record.minutes,
        r#type: record.type_id,
        attributes: record
            .attributes
            .iter()
            .map(|value| (value.attribute_id, value.value_id))
            .collect(),
        author: record.author_id.unwrap_or(caller),
        description: record.description,
    }
}

fn draft_record(record: TimeEntryDraftRecord) -> entries::DraftRecord {
    entries::DraftRecord {
        date: record.date,
        minutes: record.minutes,
        r#type: record.type_id,
        attributes: record
            .attributes
            .into_iter()
            .map(|value| entries::DraftValue {
                attribute_id: value.attribute_id,
                value_id: value.value_id,
            })
            .collect(),
        author_id: record.author_id,
        description: record.description,
    }
}

fn draft_view(draft: &Draft) -> TimeEntryDraft {
    TimeEntryDraft {
        id: draft.id,
        issue: draft.issue_id,
        // The records were checked as they came in; a value that no longer reads as a record
        // is shown as no record.
        records: serde_json::from_value(draft.records.clone()).unwrap_or_default(),
        updated_at: draft.updated_at,
    }
}

/// A page of an issue's entries, newest first (TIME-030); deleted ones are placeholders.
#[utoipa::path(
    get,
    path = "/issues/{id}/time-entries",
    operation_id = "list_time_entries",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Issue ID"), PageQuery),
    responses(
        (status = OK, description = "A page of the entries", body = Page<TimeEntry>),
        (status = BAD_REQUEST, description = "A malformed cursor", body = ErrorBody),
        (status = NOT_FOUND, description = "No such issue, or the caller may not see it", body = ErrorBody),
    ),
)]
pub async fn list_entries(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(issue): Path<IssueId>,
    QueryParams(query): QueryParams<PageQuery>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let page = query
        .resolve::<(OffsetDateTime, i64)>(ENTRIES_MAX_LIMIT)
        .map_err(ApiError::invalid)?;
    let many = entries::list(&state.db, &viewer.access, issue, page.after, page.limit).await?;
    let items = entries_of(&state, &viewer.access, &many);
    Ok(json(
        StatusCode::OK,
        Page::from_rows(items, page.limit, |entry: &TimeEntry| {
            (entry.created_at, entry.id)
        }),
    ))
}

/// Logs one or more records on an issue (TIME-027, TIME-029): all of them or none. Needs
/// `time.create` in the project — not `issue.update` — and for another author
/// `time.create.other`; the issue must be visible.
#[utoipa::path(
    post,
    path = "/issues/{id}/time-entries",
    operation_id = "log_time_entries",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Issue ID")),
    request_body = NewTimeEntries,
    responses(
        (status = CREATED, description = "The entries", body = Vec<TimeEntry>),
        (status = BAD_REQUEST, description = "A bad record, named at `records.N.<field>`", body = ErrorBody),
        (status = FORBIDDEN, description = "No `time.create`, or no `time.create.other` for another author", body = ErrorBody),
        (status = NOT_FOUND, description = "No such issue, or the caller may not see it", body = ErrorBody),
        (status = CONFLICT, description = "A draft, an archived project, or the project does not track time (`time_tracking_off`)", body = ErrorBody),
    ),
)]
pub async fn add_entries(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(issue): Path<IssueId>,
    JsonBody(request): JsonBody<NewTimeEntries>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerWrite)?;
    let caller = viewer.access.user();
    let records: Vec<entries::NewEntry> = request
        .records
        .into_iter()
        .map(|record| new_entry(record, caller))
        .collect();
    let many = entries::add(
        &state.db,
        &viewer.access,
        origin(&viewer.principal),
        issue,
        records,
    )
    .await?;
    Ok(json(
        StatusCode::CREATED,
        entries_of(&state, &viewer.access, &many),
    ))
}

/// One entry; a placeholder when deleted (TIME-033).
#[utoipa::path(
    get,
    path = "/time-entries/{id}",
    operation_id = "get_time_entry",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Entry ID")),
    responses(
        (status = OK, description = "The entry", body = TimeEntry),
        (status = NOT_FOUND, description = "No such entry, or the caller may not read it", body = ErrorBody),
    ),
)]
pub async fn get_entry(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let found = entries::get(&state.db, &viewer.access, id).await?;
    let many = Many {
        entries: vec![found.entry.clone()],
        described: found.described,
    };
    let entry = entry(&state, &viewer.access, &many, &found.entry)
        .ok_or_else(|| ApiError::internal("the entry's issue is missing"))?;
    Ok(json(StatusCode::OK, entry))
}

/// Changes an entry (TIME-029, TIME-032): own entries with `time.update.own`, others' with
/// `time.update.any`.
#[utoipa::path(
    patch,
    path = "/time-entries/{id}",
    operation_id = "update_time_entry",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Entry ID")),
    request_body = TimeEntryPatch,
    responses(
        (status = OK, description = "The entry after the change", body = TimeEntry),
        (status = BAD_REQUEST, description = "A bad field; a type or a value the project does not offer", body = ErrorBody),
        (status = FORBIDDEN, description = "No `time.update.own` or `time.update.any`; for a new author or issue no `time.create`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such entry", body = ErrorBody),
        (status = CONFLICT, description = "Deleted, changed by someone else, or the project is archived", body = ErrorBody),
    ),
)]
pub async fn update_entry(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    JsonBody(request): JsonBody<TimeEntryPatch>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerWrite)?;
    let found = entries::update(
        &state.db,
        &viewer.access,
        origin(&viewer.principal),
        id,
        entries::EntryPatch {
            issue: request.issue_id,
            author: request.author_id,
            date: request.date,
            minutes: request.minutes,
            r#type: request.type_id,
            attributes: request.attributes.map(|values| {
                values
                    .iter()
                    .map(|value| (value.attribute_id, value.value_id))
                    .collect()
            }),
            description: request.description,
            version: request.version,
        },
    )
    .await?;
    let many = Many {
        entries: vec![found.entry.clone()],
        described: found.described,
    };
    let entry = entry(&state, &viewer.access, &many, &found.entry)
        .ok_or_else(|| ApiError::internal("the entry's issue is missing"))?;
    Ok(json(StatusCode::OK, entry))
}

/// Deletes an entry to a placeholder (TIME-033): its minutes leave the sums.
#[utoipa::path(
    delete,
    path = "/time-entries/{id}",
    operation_id = "delete_time_entry",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Entry ID")),
    responses(
        (status = NO_CONTENT, description = "Deleted"),
        (status = FORBIDDEN, description = "No `time.update.own` or `time.update.any`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such entry", body = ErrorBody),
        (status = CONFLICT, description = "The project is archived", body = ErrorBody),
    ),
)]
pub async fn delete_entry(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerWrite)?;
    entries::delete(&state.db, &viewer.access, origin(&viewer.principal), id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Restores a deleted entry (TIME-033): whoever could delete it.
#[utoipa::path(
    post,
    path = "/time-entries/{id}/restore",
    operation_id = "restore_time_entry",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Entry ID")),
    responses(
        (status = OK, description = "The entry", body = TimeEntry),
        (status = FORBIDDEN, description = "No `time.update.own` or `time.update.any`", body = ErrorBody),
        (status = NOT_FOUND, description = "No such entry", body = ErrorBody),
        (status = CONFLICT, description = "The project is archived", body = ErrorBody),
    ),
)]
pub async fn restore_entry(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerWrite)?;
    let found = entries::restore(&state.db, &viewer.access, origin(&viewer.principal), id).await?;
    let many = Many {
        entries: vec![found.entry.clone()],
        described: found.described,
    };
    let entry = entry(&state, &viewer.access, &many, &found.entry)
        .ok_or_else(|| ApiError::internal("the entry's issue is missing"))?;
    Ok(json(StatusCode::OK, entry))
}

/// Several entries by id (the cards of the stream); the unreadable and the unknown are left out.
#[utoipa::path(
    post,
    path = "/time-entries/batch",
    operation_id = "batch_time_entries",
    tag = "time",
    security(("session" = []), ("token" = [])),
    request_body = TimeEntryIds,
    responses(
        (status = OK, description = "The entries", body = TimeEntryBatch),
        (status = BAD_REQUEST, description = "More than 100 ids", body = ErrorBody),
    ),
)]
pub async fn batch_entries(
    State(state): State<AppState>,
    viewer: Viewer,
    JsonBody(request): JsonBody<TimeEntryIds>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let many = entries::batch(&state.db, &viewer.access, &request.ids).await?;
    Ok(json(
        StatusCode::OK,
        TimeEntryBatch {
            items: entries_of(&state, &viewer.access, &many),
        },
    ))
}

/// The live entries across issues (TIME-038): on the issues the query matches, as the caller
/// sees them, newest first by their day. Reading an entry needs `time.read` in its project;
/// without it the caller sees only their own entries. Nothing shows the listing in 2.4:
/// timesheets and exports read it.
#[utoipa::path(
    get,
    path = "/time-entries",
    operation_id = "list_time_entries_across",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(TimeEntriesQuery, PageQuery),
    responses(
        (status = OK, description = "A page of the entries", body = Page<TimeEntry>),
        (status = BAD_REQUEST, description = "A malformed cursor or parameter, or a query that does not parse", body = ErrorBody),
    ),
)]
pub async fn across_entries(
    State(state): State<AppState>,
    viewer: Viewer,
    QueryParams(query): QueryParams<TimeEntriesQuery>,
    QueryParams(paging): QueryParams<PageQuery>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let page = paging
        .resolve::<(time::Date, i64)>(ENTRIES_MAX_LIMIT)
        .map_err(ApiError::invalid)?;
    let invalid = |path: &str, message: &str| {
        ApiError::invalid(vec![prostor_api::error::FieldError::new(
            path, "invalid", message,
        )])
    };
    let ids = |text: Option<&str>, path: &str| -> Result<Vec<i64>, ApiError> {
        let Some(text) = text.filter(|text| !text.trim().is_empty()) else {
            return Ok(Vec::new());
        };
        text.split(',')
            .map(|part| {
                part.trim()
                    .parse::<i64>()
                    .map_err(|_| invalid(path, "comma-separated ids"))
            })
            .collect()
    };
    let mut types = Vec::new();
    let mut none = false;
    for part in query.types.iter().flat_map(|text| text.split(',')) {
        let part = part.trim();
        if part == "none" {
            none = true;
        } else if !part.is_empty() {
            types.push(part.parse::<i64>().map_err(|_| {
                invalid(
                    "types",
                    "comma-separated value ids, with `none` for the entries without a type",
                )
            })?);
        }
    }
    let pairs = "comma-separated `attribute:value` pairs";
    let mut attributes = Vec::new();
    for part in query.attributes.iter().flat_map(|text| text.split(',')) {
        let Some((attribute, value)) = part.trim().split_once(':') else {
            return Err(invalid("attributes", pairs));
        };
        attributes.push((
            attribute
                .trim()
                .parse::<i64>()
                .map_err(|_| invalid("attributes", pairs))?,
            value
                .trim()
                .parse::<i64>()
                .map_err(|_| invalid("attributes", pairs))?,
        ));
    }
    let many = entries::across(
        &state.db,
        &viewer.access,
        &entries::Across {
            project: query.project,
            query: query.q,
            time_zone: query.time_zone,
            from: query.from,
            to: query.to,
            authors: ids(query.authors.as_deref(), "authors")?,
            types: entries::Types { none, ids: types },
            attributes,
        },
        page.after,
        page.limit,
    )
    .await?;
    let items = entries_of(&state, &viewer.access, &many);
    Ok(json(
        StatusCode::OK,
        Page::from_rows(items, page.limit, |entry: &TimeEntry| {
            (entry.date, entry.id)
        }),
    ))
}

/// The caller's draft of the log-time form on an issue; `null` when there is none.
#[utoipa::path(
    get,
    path = "/issues/{id}/time-entry-draft",
    operation_id = "get_time_entry_draft",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Issue ID")),
    responses(
        (status = OK, description = "The draft", body = Option<TimeEntryDraft>),
        (status = NOT_FOUND, description = "No such issue, or the caller may not see it", body = ErrorBody),
    ),
)]
pub async fn entry_draft(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(issue): Path<IssueId>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerRead)?;
    let draft = entries::draft(&state.db, &viewer.access, issue).await?;
    Ok(json(StatusCode::OK, draft.as_ref().map(draft_view)))
}

/// Saves the caller's draft of the log-time form, replacing the one there was.
#[utoipa::path(
    post,
    path = "/issues/{id}/time-entry-draft",
    operation_id = "save_time_entry_draft",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Issue ID")),
    request_body = TimeEntryDraftInput,
    responses(
        (status = CREATED, description = "The draft", body = TimeEntryDraft),
        (status = BAD_REQUEST, description = "More than 100 records", body = ErrorBody),
        (status = NOT_FOUND, description = "No such issue, or the caller may not see it", body = ErrorBody),
    ),
)]
pub async fn save_entry_draft(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(issue): Path<IssueId>,
    JsonBody(request): JsonBody<TimeEntryDraftInput>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerWrite)?;
    let records: Vec<entries::DraftRecord> =
        request.records.into_iter().map(draft_record).collect();
    let saved = entries::save_draft(&state.db, &viewer.access, issue, records).await?;
    Ok(json(StatusCode::CREATED, draft_view(&saved)))
}

/// Replaces the records of the caller's draft.
#[utoipa::path(
    put,
    path = "/time-entry-drafts/{id}",
    operation_id = "replace_time_entry_draft",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Draft ID")),
    request_body = TimeEntryDraftInput,
    responses(
        (status = OK, description = "The draft", body = TimeEntryDraft),
        (status = BAD_REQUEST, description = "More than 100 records", body = ErrorBody),
        (status = NOT_FOUND, description = "No such draft of the caller", body = ErrorBody),
    ),
)]
pub async fn replace_entry_draft(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
    JsonBody(request): JsonBody<TimeEntryDraftInput>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerWrite)?;
    let records: Vec<entries::DraftRecord> =
        request.records.into_iter().map(draft_record).collect();
    let saved = entries::replace_draft(&state.db, &viewer.access, id, records).await?;
    Ok(json(StatusCode::OK, draft_view(&saved)))
}

/// Deletes the caller's draft.
#[utoipa::path(
    delete,
    path = "/time-entry-drafts/{id}",
    operation_id = "delete_time_entry_draft",
    tag = "time",
    security(("session" = []), ("token" = [])),
    params(("id" = i64, Path, description = "Draft ID")),
    responses(
        (status = NO_CONTENT, description = "Deleted"),
        (status = NOT_FOUND, description = "No such draft of the caller", body = ErrorBody),
    ),
)]
pub async fn delete_entry_draft(
    State(state): State<AppState>,
    viewer: Viewer,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    require_scope(&viewer.principal, Scope::TrackerWrite)?;
    entries::delete_draft(&state.db, &viewer.access, id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
