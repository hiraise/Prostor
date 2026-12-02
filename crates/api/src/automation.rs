//! Rule sets, automation packages (AUT-001, step 2.3 §5.1): what the admin area and the project
//! «Правила» tab read and change. Import and export move one zip = one set (AUT-030).

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;

use crate::accounts::UserRef;

/// What a module is: one rule of this kind, or a helper (AUT-013).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ModuleKind {
    OnChange,
    OnSchedule,
    Action,
    StateMachine,
    Helper,
}

/// One declared setting of a set (AUT-054).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SettingDecl {
    pub key: String,
    /// Whether the value lives once for the whole instance or once per attached project.
    pub scope: SettingScope,
    /// `string`, `number` or `boolean`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Write-only: never read back, injected by the host into the scripts' calls.
    pub secret: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SettingScope {
    Global,
    Project,
}

/// One module of a set: exactly one rule, or a helper other modules import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RuleModuleView {
    pub id: i64,
    pub name: String,
    pub kind: ModuleKind,
    /// The text that runs: the local override of a built-in module when there is one.
    pub text: String,
    /// A built-in module with a local text standing over the shipped one (AUT-029).
    pub overridden: bool,
    /// What the last compile of the set found in this module (AUT-014): empty when it
    /// compiles; until it is empty the module cannot be enabled or the set attached.
    #[serde(default)]
    pub problems: Vec<RuleProblem>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    /// Who saved the text that runs, the last to change the module (AUT-112).
    pub updated_by: UserRef,
}

/// One compile problem of a module (AUT-014): the line where the sandbox could tell, and the
/// message the editor underlines and the admin list shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RuleProblem {
    /// The line of the author's text; absent where the check has no position.
    #[schema(required = true)]
    pub line: Option<u32>,
    pub message: String,
}

/// One unmet requirement of a rule in a project (AUT-018): the rule is enabled but inactive
/// there until this stands. `kind` is one of `field`, `value`, `user`, `group`, `project`,
/// `issue`, `tag`, `search`, `link`, `time-tracking` (nothing to name: an empty alias); the
/// fields carry what each kind looks up. `fixable` marks
/// what auto-fix can create (AUT-019) — fields, values and link types; the rest is manual.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RuleNeedView {
    pub kind: String,
    /// The alias the script declared.
    pub alias: String,
    /// The real name looked up — a login for users; absent when only the alias was given.
    #[schema(required = true)]
    pub name: Option<String>,
    /// For a `value`: the alias of the field it belongs to.
    #[schema(required = true)]
    pub field: Option<String>,
    /// For a `field`: the field kind key, and whether it holds many values.
    #[schema(required = true)]
    pub field_kind: Option<String>,
    #[schema(required = true)]
    pub multi: Option<bool>,
    /// For an `issue`: the id looked up.
    #[schema(required = true)]
    pub id: Option<i64>,
    /// For a `link`: the inward name, when the type is directed.
    #[schema(required = true)]
    pub inward: Option<String>,
    pub fixable: bool,
}

/// One project's needs-setup rows for one set: which rules lack what there (AUT-018).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RuleSetNeed {
    pub project: i64,
    pub module: String,
    pub unmet: Vec<RuleNeedView>,
}

/// A rule set with its modules inlined (§5.1).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct RuleSetView {
    pub id: i64,
    pub machine_name: String,
    pub title: String,
    /// A shipped set, defined in code and seeded at startup (AUT-029).
    pub built_in: bool,
    /// A built-in set locally modified: its effective definition no longer matches the shipped
    /// one, so an upgrade will not rewrite it.
    pub modified: bool,
    /// Attaches the set to every new project automatically (AUT-021).
    pub auto_attach: bool,
    pub settings: Vec<SettingDecl>,
    pub modules: Vec<RuleModuleView>,
    /// The projects the set is attached to.
    pub attached: Vec<i64>,
    /// What the set's rules still lack per attached project (AUT-018): the badge and its
    /// reasons.
    pub needs: Vec<RuleSetNeed>,
    /// The caller may edit, delete and upload over this set (ACC-043).
    pub can_update: bool,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct RuleSetList {
    pub items: Vec<RuleSetView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
pub struct NewRuleSet {
    pub machine_name: String,
    pub title: String,
}

/// Changes of a set; absent fields stay. The auto-attach flag takes the low-level admin right
/// (AUT-021), the title the edit right of ACC-043.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
pub struct RuleSetPatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub auto_attach: Option<bool>,
}

/// Writes one module: exactly one rule of this kind, or a helper. Saving is compilation-checked
/// (AUT-014); a module of a built-in set keeps its shipped text under a local override (AUT-029).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
pub struct ModulePut {
    pub kind: ModuleKind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
pub struct AttachInput {
    pub project: i64,
}

/// The local state of a set in one project: one module's toggle (AUT-020) or the stored order of
/// the on-change modules (AUT-026) — one change per request.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
pub struct RuleSetProjectPatch {
    /// The module to toggle.
    #[serde(default)]
    pub module: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Every on-change module of the set by name, in the new order.
    #[serde(default)]
    pub order: Option<Vec<String>>,
}

/// One setting as it answers: the value, or only the fact that a secret is set (AUT-054).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct SettingValue {
    pub key: String,
    /// Absent for a secret: a secret is write-only.
    #[serde(default)]
    pub value: Option<serde_json::Value>,
    pub secret_set: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct SettingsView {
    pub values: Vec<SettingValue>,
}

/// One setting to write: a plain value, or a secret to seal.
#[derive(Debug, Clone, PartialEq, Deserialize, ToSchema)]
pub struct SettingInput {
    pub key: String,
    #[serde(default)]
    pub value: Option<serde_json::Value>,
    #[serde(default)]
    pub secret: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, ToSchema)]
pub struct SettingsPut {
    pub values: Vec<SettingInput>,
}

/// The restore request (AUT-029): the sets to reset; an empty list names every modified
/// built-in — the «restore all» of the list.
#[derive(Debug, Clone, PartialEq, Deserialize, ToSchema)]
pub struct RestoreInput {
    #[serde(default)]
    pub sets: Vec<i64>,
}

/// What the restore answered (AUT-029): the ids that went back to their shipped definitions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RestoreAnswer {
    pub restored: Vec<i64>,
}

/// One line of the rule log (AUT-115).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RuleLogEntry {
    pub id: i64,
    /// The module the line came from, by name.
    pub module: String,
    /// The attached project the rule ran for; absent for a global run.
    #[schema(required = true)]
    pub project: Option<i64>,
    pub level: String,
    pub message: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RuleLogView {
    pub items: Vec<RuleLogEntry>,
    /// Set when older lines exist; pass as `cursor` for the next page.
    #[schema(required = true)]
    pub next_cursor: Option<i64>,
}

/// One module of a set as the project tab shows it (AUT-025).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ProjectModuleView {
    pub name: String,
    pub kind: ModuleKind,
    /// The project's own toggle; other projects are not affected (AUT-020).
    pub enabled: bool,
    /// The stored on-change order (AUT-026); null is the default order.
    #[schema(required = true)]
    pub position: Option<i32>,
    /// What the rule still lacks in this project (AUT-018): the needs-setup badge and its
    /// reason; empty for a rule that needs nothing.
    pub unmet: Vec<RuleNeedView>,
}

/// The request of the auto-fix dialog (AUT-019): the fixable keys to create (`field:stage`,
/// `value:stage:done`, `link:depends`); absent fixes everything fixable in the project.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
pub struct FixInput {
    #[serde(default)]
    pub fix: Option<Vec<String>>,
}

/// The auto-fix answer: what still stands per module after the fix (AUT-019).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FixView {
    pub needs: Vec<RuleSetNeed>,
}

/// One attached set of the project tab.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ProjectRuleSetView {
    pub id: i64,
    pub machine_name: String,
    pub title: String,
    pub built_in: bool,
    /// A built-in set locally modified (AUT-029): the badge.
    pub modified: bool,
    pub auto_attach: bool,
    pub modules: Vec<ProjectModuleView>,
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
}

/// The «Правила» tab's attached sets with the project's optimistic version.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ProjectRuleSetsView {
    pub items: Vec<ProjectRuleSetView>,
    pub version: i64,
}

/// The one value an action asks for (AUT-009): its kind, and what the rule calls it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ActionInput {
    /// One of `date`, `date-time`, `integer`, `float`, `period`, `string`, `build`,
    /// `enum-value`, `issue`, `tag`, `field-value`, `project`, `version`, `state`, `user`,
    /// `group`.
    pub kind: String,
    /// The dialog's label.
    #[schema(required = true)]
    pub label: Option<String>,
}

/// One action rule the caller may run over an issue and over its comments and attachments
/// (AUT-007, AUT-008): an item of the entity's «Ещё» menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ActionItem {
    /// The rule's command word, unique across the instance (CMD-022).
    pub word: String,
    /// The rule's title: the menu item's text.
    pub title: String,
    /// The value the action asks for; the menu item shows an ellipsis and opens a dialog.
    #[schema(required = true)]
    pub input: Option<ActionInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ActionList {
    pub items: Vec<ActionItem>,
}

/// The entity an action runs over: the issue of the path, or its comment or attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ActionTargetKind {
    Issue,
    Comment,
    Attachment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
pub struct ActionTarget {
    pub kind: ActionTargetKind,
    pub id: i64,
}

/// Runs one action of the issue's project by its word (AUT-007–AUT-009).
#[derive(Debug, Clone, PartialEq, Deserialize, ToSchema)]
pub struct ActionRun {
    pub word: String,
    /// Absent is the issue of the path.
    #[schema(required = true)]
    pub target: Option<ActionTarget>,
    /// The value the action asks for.
    pub input: Option<serde_json::Value>,
}

/// What the run answered: an action whose guard answered false did not apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ActionAnswer {
    pub applied: bool,
    /// What the project's rules said; the web turns each into a toast.
    pub messages: Vec<crate::rules::Message>,
}
