//! Automation packages (AUT, step 2.3): a rule set is a named bundle of modules — each module is
//! exactly one rule or a shared helper (AUT-001) — plus declared settings (AUT-054). What the
//! modules say is defined with the sandbox (step 2.3a-2, D-073); this module owns the package
//! shape: names, kinds, caps and the shipped definitions of built-in sets.

pub mod builtin;
pub mod names;
pub mod requirements;
mod sets;

use serde::{Deserialize, Serialize};

use crate::accounts::plain_text;
use crate::validation::{Problem, Rejection};

/// The longest a module's text may be, in bytes (the import cap of AUT-030).
pub const MAX_MODULE_TEXT: usize = 512 * 1024;
/// The most entries an imported archive may hold (AUT-030).
pub const MAX_MODULES: usize = 256;
/// The largest an imported archive may be, in bytes (AUT-030).
pub const MAX_ARCHIVE: u64 = 64 * 1024 * 1024;
/// The longest a machine name, a module name and a settings key may be.
pub const NAME_MAX: usize = 64;

/// What a module is: exactly one rule of this kind, or a helper other modules import (AUT-013).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModuleKind {
    OnChange,
    OnSchedule,
    Action,
    StateMachine,
    Helper,
}

impl ModuleKind {
    pub const ALL: [ModuleKind; 5] = [
        ModuleKind::OnChange,
        ModuleKind::OnSchedule,
        ModuleKind::Action,
        ModuleKind::StateMachine,
        ModuleKind::Helper,
    ];

    pub fn key(self) -> &'static str {
        match self {
            ModuleKind::OnChange => "on-change",
            ModuleKind::OnSchedule => "on-schedule",
            ModuleKind::Action => "action",
            ModuleKind::StateMachine => "state-machine",
            ModuleKind::Helper => "helper",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.key() == key)
    }

    /// A module that holds one rule, not a helper: only such a set can attach (AUT-001).
    pub fn is_rule(self) -> bool {
        self != ModuleKind::Helper
    }
}

/// A machine name (of a set), a module name or a settings key: lower-case letters, digits, dots
/// and hyphens, beginning and ending with a letter or digit. One name space everywhere, so
/// imports and HTTP paths stay unambiguous.
pub fn machine_name(raw: &str, what: &str) -> Result<String, Rejection> {
    let name = raw.trim();
    let taken = |message: &str| Rejection::new(Problem::Invalid, message);
    if name.is_empty() {
        return Err(taken(&format!("the {what} is required")));
    }
    if name.len() > NAME_MAX {
        return Err(Rejection::new(
            Problem::TooLong,
            format!("the {what} is longer than {NAME_MAX} characters"),
        ));
    }
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-';
    let edge = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    if !name.chars().all(allowed)
        || !name.chars().next().is_some_and(edge)
        || !name.chars().last().is_some_and(edge)
    {
        return Err(taken(&format!(
            "the {what} may hold lower-case letters, digits, dots and hyphens, and begins and \
             ends with a letter or digit"
        )));
    }
    Ok(name.to_owned())
}

/// A set's display title: one plain line.
pub fn title(raw: &str) -> Result<String, Rejection> {
    plain_text(raw, 128, "title")
}

/// A module's script text: non-empty and within the cap; what it says is checked on compilation
/// (AUT-014, step 2.3a-2).
pub fn module_text(raw: &str) -> Result<String, Rejection> {
    if raw.trim().is_empty() {
        return Err(Rejection::new(
            Problem::TooShort,
            "the module text is required",
        ));
    }
    if raw.len() > MAX_MODULE_TEXT {
        return Err(Rejection::new(
            Problem::TooLong,
            format!("the module text is longer than {MAX_MODULE_TEXT} bytes"),
        ));
    }
    Ok(raw.to_owned())
}

/// The scope a setting lives at (AUT-054).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingScope {
    Global,
    Project,
}

impl SettingScope {
    pub fn key(self) -> &'static str {
        match self {
            SettingScope::Global => "global",
            SettingScope::Project => "project",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        match key {
            "global" => Some(SettingScope::Global),
            "project" => Some(SettingScope::Project),
            _ => None,
        }
    }
}

/// One declared setting of a set (AUT-054): the value lives in `rule_settings`, a secret never
/// comes back — the host injects it (step 2.3b-3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingDecl {
    pub key: String,
    pub scope: SettingScope,
    /// The value's type, as the script API names it (`string`, `number`, `boolean`).
    #[serde(rename = "type")]
    pub kind: String,
    pub secret: bool,
}

impl SettingDecl {
    pub fn validate(&self) -> Result<(), Rejection> {
        machine_name(&self.key, "settings key")?;
        if !matches!(self.kind.as_str(), "string" | "number" | "boolean") {
            return Err(Rejection::new(
                Problem::Invalid,
                "the settings type is string, number or boolean",
            ));
        }
        Ok(())
    }
}
