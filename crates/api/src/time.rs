//! Time tracking (TIME): the lists a time entry may carry (TIME-017…TIME-026) — global, and as
//! each project offers them — tracking as a project sets it (TIME-009…TIME-013), and the time
//! entries of issues (TIME-014, TIME-027…TIME-033, TIME-037, TIME-041).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use utoipa::IntoParams;

use crate::accounts::UserRef;
use crate::admin::{AdminJobState, JobProgress};
use crate::content::TextRefs;
use crate::issues::HistoryOrigin;
use crate::projects::ProjectRef;
use time::{Date, OffsetDateTime};

/// The lists that are built in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TimeAttributeBuiltin {
    /// The type of work (TIME-017): never archived or deleted.
    WorkType,
}

/// One list an entry may carry, as the list of all shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeAttributeSummary {
    pub id: i64,
    pub name: String,
    #[schema(required = true)]
    pub builtin: Option<TimeAttributeBuiltin>,
    /// An archived list is offered nowhere; entries keep their values.
    pub archived: bool,
    /// Values it has, archived ones included.
    pub values: i64,
    /// Projects that offer it.
    pub projects: i64,
    /// Changes with the list and with its values; a change sends the list back with its new one.
    pub version: i64,
}

/// A value of a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeValue {
    pub id: i64,
    pub name: String,
    /// A color of the value palette of FLD-044, 0–11.
    pub color: i16,
    /// An archived value is offered nowhere; entries keep it.
    pub archived: bool,
}

/// One list with its values and the projects that offer it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeAttribute {
    pub id: i64,
    pub name: String,
    #[schema(required = true)]
    pub builtin: Option<TimeAttributeBuiltin>,
    /// An archived list is offered nowhere; entries keep their values.
    pub archived: bool,
    /// Its values in their order, archived ones included.
    pub values: Vec<TimeValue>,
    /// The projects that offer it.
    pub projects: Vec<ProjectRef>,
    /// Changes with the list and with its values; a change sends the list back with its new one.
    pub version: i64,
}

/// A list to create (TIME-019). It is global: a project is offered it afterwards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NewTimeAttribute {
    /// 1–100 characters, one line, without `< > / :`; unique in the instance ignoring case.
    pub name: String,
    #[serde(default)]
    pub values: Vec<NewTimeValue>,
}

/// A value to add to a list (TIME-020).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NewTimeValue {
    /// 1–100 characters, one line; unique in the list ignoring case.
    pub name: String,
    pub color: i16,
    /// Right after this value; at the end when absent.
    pub after: Option<i64>,
}

/// A new name for a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeAttributePatch {
    pub name: String,
    /// The version the change was made on.
    pub version: i64,
}

/// Changes of a value; absent fields stay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeValuePatch {
    pub name: Option<String>,
    pub color: Option<i16>,
    /// The version of the list the change was made on: every change of a value is a change of
    /// the list.
    pub version: i64,
}

/// Where to move a value of a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeValueMove {
    pub value_id: i64,
    /// `null` moves it first.
    #[schema(required = true)]
    pub after: Option<i64>,
}

/// The projects that offer a list from now on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeAttributeProjects {
    pub ids: Vec<i64>,
}

/// What deleting a list, or one of its values, takes off the entries (TIME-021, TIME-025).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimePurgeImpact {
    /// Entries that lose a value, or their type.
    pub entries: i64,
    /// The projects these entries are in.
    pub projects: i64,
}

/// A list as an entry names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeAttributeRef {
    pub id: i64,
    pub name: String,
    #[schema(required = true)]
    pub builtin: Option<TimeAttributeBuiltin>,
}

/// A list the project offers, with the values a new entry may carry (TIME-018).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeOffered {
    pub attribute: TimeAttributeRef,
    /// The global values the project did not switch off, in their order, then its own.
    pub values: Vec<TimeValue>,
}

/// What the person may do with the time entries of a project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeAbilities {
    /// Log entries for oneself.
    pub log: bool,
    /// Log entries for other people.
    pub log_for_others: bool,
    /// Read the entries of other people; one's own need only `log`.
    pub read: bool,
    /// Edit and delete one's own entries.
    pub edit_own: bool,
    /// Edit and delete other people's entries.
    pub edit_any: bool,
}

/// Tracking as a project sets it (TIME-009…TIME-013).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeTracking {
    pub enabled: bool,
    /// What the spent time is compared with; `None`: tracking without estimates (TIME-013).
    #[schema(required = true)]
    pub estimation_field_id: Option<i64>,
    /// The field computed from the entries; `None`: logging pauses until one is chosen.
    #[schema(required = true)]
    pub spent_field_id: Option<i64>,
}

/// The job that converts a project for tracking while it has not finished (TIME-011).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeSetupJob {
    pub id: i64,
    pub state: AdminJobState,
    pub progress: JobProgress,
    /// Whether someone asked the running job to stop.
    pub cancel_requested: bool,
}

/// What the project tab and the log dialog load: the settings, the lists the project offers and
/// the caller's abilities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeTrackingView {
    pub tracking: TimeTracking,
    #[schema(required = true)]
    pub setup_job: Option<TimeSetupJob>,
    /// The lists the project offers, each with the values a new entry may carry.
    pub attributes: Vec<TimeOffered>,
    /// The lists of the instance the project does not offer yet, by name (TIME-023).
    pub available: Vec<TimeAttributeRef>,
    pub can: TimeAbilities,
    /// The project's version, which a change sends back.
    pub version: i64,
}

/// Changes of the settings (TIME-009…TIME-013); an absent field stays as it is, `null` clears
/// a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeTrackingPatch {
    #[schema(required = true)]
    pub enabled: Option<bool>,
    #[serde(default, deserialize_with = "crate::patch::nullable")]
    #[schema(value_type = Option<i64>)]
    pub estimation_field_id: Option<Option<i64>>,
    #[serde(default, deserialize_with = "crate::patch::nullable")]
    #[schema(value_type = Option<i64>)]
    pub spent_field_id: Option<Option<i64>>,
    /// The version of the project the change was made on.
    pub version: i64,
}

/// Which spent field's held values the tab asks about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, IntoParams)]
pub struct TimeImpactQuery {
    pub spent_field: i64,
}

/// What a spent field holds in a project before it becomes computed (TIME-011).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeBalance {
    /// Issues that hold a value.
    pub issues: i64,
    /// Their minutes together.
    pub minutes: i64,
}

/// The lists to offer to a project, and to stop offering it (TIME-023, TIME-024).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeAttributesPatch {
    #[serde(default)]
    pub add: Vec<i64>,
    #[serde(default)]
    pub remove: Vec<i64>,
}

/// The global values of a list the project switches on and off (TIME-018).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeValuesSwitch {
    #[serde(default)]
    pub on: Vec<i64>,
    #[serde(default)]
    pub off: Vec<i64>,
}

/// A value of the project's own, added to a list it offers (TIME-018).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NewProjectTimeValue {
    /// 1–100 characters, one line; unique among the project's own values of the list.
    pub name: String,
    /// A color of the value palette of FLD-044, 0–11.
    pub color: i16,
}

/// Changes of a value of the project's own; absent fields stay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ProjectTimeValuePatch {
    #[schema(required = true)]
    pub name: Option<String>,
    #[schema(required = true)]
    pub color: Option<i16>,
}

/// A list created from a project (TIME-022): global from birth, offered to the project at once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NewProjectTimeAttribute {
    /// 1–100 characters, one line, without `< > / :`; unique in the instance ignoring case.
    pub name: String,
    #[serde(default)]
    pub values: Vec<NewTimeValue>,
}

/// Why an entry is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TimeEntryKind {
    /// Time that was logged.
    Work,
    /// A value moved from the spent field when the project began tracking (TIME-011).
    Balance,
}

/// The issue an entry belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct IssueRef {
    pub id: i64,
    /// `KEY-12`.
    pub readable_id: String,
    pub summary: String,
    pub project: ProjectRef,
}

/// A value of a list as an entry carries it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeValueRef {
    pub id: i64,
    pub name: String,
    /// A color of the value palette of FLD-044, 0–11.
    pub color: i16,
    /// An archived value is offered nowhere; the entry keeps it.
    pub archived: bool,
}

/// A list an entry carries, with its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeAttributeValue {
    pub attribute: TimeAttributeRef,
    pub value: TimeValueRef,
}

/// The deletion of an entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeEntryDeletion {
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    #[schema(required = true)]
    pub by: Option<UserRef>,
}

/// A time entry (TIME-014, TIME-027). A deleted one is a placeholder (TIME-033): its author,
/// its time and `deleted`; the description is `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeEntry {
    pub id: i64,
    pub issue: IssueRef,
    /// Whose time it is.
    pub author: UserRef,
    /// Who logged it.
    pub creator: UserRef,
    /// The author's calendar day, `YYYY-MM-DD`.
    pub date: Date,
    pub minutes: i32,
    pub kind: TimeEntryKind,
    /// The type of work; `null` without one.
    #[schema(required = true)]
    #[serde(rename = "type")]
    pub entry_type: Option<TimeValueRef>,
    #[serde(default)]
    pub attributes: Vec<TimeAttributeValue>,
    /// Markdown; `null` without a description and on a deleted entry.
    #[schema(required = true)]
    pub description: Option<String>,
    /// The description rendered; empty on a deleted entry.
    pub html: String,
    /// What the description refers to; `null` on a deleted entry.
    #[schema(required = true)]
    pub refs: Option<TextRefs>,
    pub origin: HistoryOrigin,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// `null` until the first edit.
    #[schema(required = true)]
    #[serde(with = "time::serde::rfc3339::option")]
    pub updated_at: Option<OffsetDateTime>,
    #[schema(required = true)]
    pub deleted: Option<TimeEntryDeletion>,
    /// Send it with edits.
    pub version: i64,
}

/// What an issue and its visible subtasks hold together, in minutes (TIME-041).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Totals {
    /// `null` when neither the issue nor a visible subtask holds an estimation.
    #[schema(required = true)]
    pub estimation: Option<i64>,
    pub spent: i64,
    /// The estimation minus the spent time of unresolved issues, never below zero.
    pub remaining: i64,
    /// The spent time beyond the estimation, never below zero.
    pub underestimation: i64,
}

/// The time of one issue in full: filled in answers about one issue, `null` in lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct IssueTime {
    pub tracking: TimeTracking,
    pub can: TimeAbilities,
    /// Any entry, a deleted one included.
    pub has_entries: bool,
    /// `null` without a subtask the caller may see.
    #[schema(required = true)]
    pub subtasks: Option<Totals>,
}

/// A value a record of the log-time form carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeAttributeValueInput {
    pub attribute_id: i64,
    pub value_id: i64,
}

/// A record to log (TIME-027, TIME-029).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NewTimeEntry {
    /// The author's calendar day, `YYYY-MM-DD`, of years 1–9999.
    pub date: Date,
    /// 1…1000000000.
    pub minutes: i32,
    /// A value of the work type the project offers; `null` without one.
    #[schema(required = true)]
    pub type_id: Option<i64>,
    /// One value per list the project offers.
    #[serde(default)]
    pub attributes: Vec<TimeAttributeValueInput>,
    /// Whose time it is: an active account; `null` is the caller. For another person the caller
    /// needs `time.create.other`.
    #[schema(required = true)]
    pub author_id: Option<i64>,
    /// Markdown, at most 64 KiB.
    #[schema(required = true)]
    pub description: Option<String>,
}

/// The records of one request: all of them or none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NewTimeEntries {
    /// 1–100 records.
    pub records: Vec<NewTimeEntry>,
}

/// Changes of an entry (TIME-029, TIME-032); an absent field stays, `null` clears the type or
/// the description.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeEntryPatch {
    /// Another issue the entry moves to; the entry takes its project's lists.
    #[schema(required = true)]
    pub issue_id: Option<i64>,
    #[schema(required = true)]
    pub author_id: Option<i64>,
    #[schema(required = true)]
    #[serde(default)]
    pub date: Option<Date>,
    #[schema(required = true)]
    pub minutes: Option<i32>,
    #[serde(default, deserialize_with = "crate::patch::nullable")]
    #[schema(value_type = Option<i64>)]
    pub type_id: Option<Option<i64>>,
    #[serde(default)]
    #[schema(required = true)]
    pub attributes: Option<Vec<TimeAttributeValueInput>>,
    #[serde(default, deserialize_with = "crate::patch::nullable")]
    #[schema(value_type = Option<String>)]
    pub description: Option<Option<String>>,
    /// The version the edit started from: a stale one is refused.
    pub version: i64,
}

/// The entries a `batch` reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeEntryIds {
    /// 1–100 ids.
    pub ids: Vec<i64>,
}

/// The parameters of the listing across issues (TIME-038): `authors`, `types` and `attributes`
/// are comma-separated.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct TimeEntriesQuery {
    /// Only this project's entries; the issue query's names resolve within it.
    pub project: Option<i64>,
    /// An issue query: only entries on the issues it matches, as the caller sees them. Empty
    /// is every issue.
    pub q: Option<String>,
    /// IANA name; the instance's `default_time_zone` when `null`.
    pub time_zone: Option<String>,
    /// From this day, `YYYY-MM-DD`.
    pub from: Option<Date>,
    /// To this day, `YYYY-MM-DD`.
    pub to: Option<Date>,
    /// Authors: comma-separated account IDs, as `3,7`.
    pub authors: Option<String>,
    /// Types of work: comma-separated value IDs, with `none` for the entries without a type,
    /// as `12,none`.
    pub types: Option<String>,
    /// Values of lists: comma-separated `attribute:value` pairs, as `5:10,5:11,7:20`. An entry
    /// matches when each list named carries one of its values named.
    pub attributes: Option<String>,
}

/// One record of the log-time form as a draft keeps it: any field may be missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeEntryDraftRecord {
    #[serde(default)]
    #[schema(required = true)]
    pub date: Option<Date>,
    #[serde(default)]
    #[schema(required = true)]
    pub minutes: Option<i32>,
    #[serde(default)]
    #[schema(required = true)]
    pub type_id: Option<i64>,
    #[serde(default)]
    pub attributes: Vec<TimeAttributeValueInput>,
    #[serde(default)]
    #[schema(required = true)]
    pub author_id: Option<i64>,
    #[serde(default)]
    #[schema(required = true)]
    pub description: Option<String>,
}

/// The records of a draft of the log-time form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeEntryDraftInput {
    /// At most 100.
    pub records: Vec<TimeEntryDraftRecord>,
}

/// The caller's draft of the log-time form on an issue: one per person and issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeEntryDraft {
    pub id: i64,
    pub issue: i64,
    pub records: Vec<TimeEntryDraftRecord>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// The entries a `batch` found, in the order of their ids; an unknown or unseen one is left out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TimeEntryBatch {
    pub items: Vec<TimeEntry>,
}
