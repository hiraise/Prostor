//! The shipped rule sets (AUT-029): defined here in code, seeded idempotently into the database
//! at startup. Local overrides (title, module texts, auto-attach) live in the database and win
//! over this definition, so an upgrade rewrites only sets still equal to their shipped digest;
//! a set whose effective definition hashes differently is locally modified and keeps its rows
//! (the «изменён» badge). The sets themselves arrive in step 2.3e; until then the list is empty
//! and the seeding keeps its shape.

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{ModuleKind, SettingDecl, SettingScope};

/// One module of a shipped set: exactly one rule or a helper. `start_disabled` ships a rule
/// that begins off wherever the set attaches (AUT-076's pull rule, D-048's revisit); it is not
/// part of the digest — nobody edits it, and it never decides the «изменён» badge.
#[derive(Debug, Clone, Serialize)]
pub struct BuiltinModule {
    pub name: &'static str,
    pub kind: ModuleKind,
    pub text: &'static str,
    pub start_disabled: bool,
}

/// One declared setting of a shipped set: the facts a [`SettingDecl`] carries, in the
/// const-constructible shape a static definition needs (AUT-054).
#[derive(Debug, Clone, Serialize)]
pub struct ShippedSetting {
    pub key: &'static str,
    pub scope: SettingScope,
    /// The value's type, as the script API names it (`string`, `number`, `boolean`).
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub secret: bool,
}

impl ShippedSetting {
    /// The declaration the database and the validation work with.
    pub fn decl(&self) -> SettingDecl {
        SettingDecl {
            key: self.key.to_owned(),
            scope: self.scope,
            kind: self.kind.to_owned(),
            secret: self.secret,
        }
    }
}

/// A shipped set.
#[derive(Debug, Clone, Serialize)]
pub struct BuiltinSet {
    pub machine_name: &'static str,
    pub title: &'static str,
    pub auto_attach: bool,
    pub modules: &'static [BuiltinModule],
    pub settings: &'static [ShippedSetting],
    /// The message catalogs (AUT-057's mechanism): language → key → text. Empty until 2.3e's
    /// sets arrive; the digest covers it, so a catalog edit counts as a modification.
    pub messages: &'static [(&'static str, &'static [(&'static str, &'static str)])],
}

/// Every shipped set. Filled by 2.3e in batches; batch 1 is the twelve simple on-change sets
/// (§8.4 of the plan), defined in [`crate::automation::sets`].
pub const ALL: &[BuiltinSet] = super::sets::ALL;

/// The machine name of the outgoing-webhooks set (§8.5): attaching it anywhere takes the
/// low-level admin right — a webhook carries the instance's data off it (AUT-102).
pub const WEBHOOKS_SET: &str = "outgoing-webhooks";

/// What a digest is taken over: a set's definition, shipped or as it now effectively is. The
/// fields and their order are the digest's contract; changing them is an upgrade for every set.
#[derive(Serialize)]
struct Definition<'a> {
    machine_name: &'a str,
    title: &'a str,
    auto_attach: bool,
    modules: Vec<ModuleDefinition<'a>>,
    settings: Vec<SettingDigest<'a>>,
    messages: Vec<(String, Vec<(String, String)>)>,
}

#[derive(Serialize, Clone)]
struct ModuleDefinition<'a> {
    name: &'a str,
    kind: ModuleKind,
    text: &'a str,
}

/// One declared setting as the digest sees it: the same JSON a [`SettingDecl`] serializes to,
/// borrowed from either the shipped shape or the database's.
#[derive(Serialize, Clone)]
struct SettingDigest<'a> {
    key: &'a str,
    scope: SettingScope,
    #[serde(rename = "type")]
    kind: &'a str,
    secret: bool,
}

impl BuiltinSet {
    /// The set's catalogs as the database stores them: language → key → text. The definition
    /// holds the const-friendly pair lists; the column holds an object.
    pub fn catalog_json(&self) -> serde_json::Value {
        let mut object = serde_json::Map::new();
        for (language, entries) in self.messages {
            let mut catalog = serde_json::Map::new();
            for (key, text) in *entries {
                catalog.insert((*key).to_owned(), serde_json::json!(text));
            }
            object.insert((*language).to_owned(), serde_json::Value::Object(catalog));
        }
        serde_json::Value::Object(object)
    }

    /// The digest of the shipped definition: what the database stores as `shipped_digest`.
    pub fn digest(&self) -> String {
        let settings: Vec<SettingDigest> = self
            .settings
            .iter()
            .map(|setting| SettingDigest {
                key: setting.key,
                scope: setting.scope,
                kind: setting.kind,
                secret: setting.secret,
            })
            .collect();
        let messages: Vec<(String, Vec<(String, String)>)> = self
            .messages
            .iter()
            .map(|(language, entries)| {
                (
                    (*language).to_owned(),
                    entries
                        .iter()
                        .map(|(key, text)| ((*key).to_owned(), (*text).to_owned()))
                        .collect(),
                )
            })
            .collect();
        definition_digest(Definition {
            machine_name: self.machine_name,
            title: self.title,
            auto_attach: self.auto_attach,
            modules: self
                .modules
                .iter()
                .map(|module| ModuleDefinition {
                    name: module.name,
                    kind: module.kind,
                    text: module.text,
                })
                .collect(),
            settings,
            messages,
        })
    }
}

/// The digest of a set as it effectively is now: local title and texts included, secrets and
/// other rows not. Equal to a shipped digest, the set is unmodified; different, it is «изменён».
pub fn effective_digest(
    machine_name: &str,
    title: &str,
    auto_attach: bool,
    modules: &[(String, ModuleKind, String)],
    settings: &[SettingDecl],
    messages: &[(String, Vec<(String, String)>)],
) -> String {
    let modules: Vec<ModuleDefinition> = modules
        .iter()
        .map(|(name, kind, text)| ModuleDefinition {
            name,
            kind: *kind,
            text,
        })
        .collect();
    let settings: Vec<SettingDigest> = settings
        .iter()
        .map(|setting| SettingDigest {
            key: &setting.key,
            scope: setting.scope,
            kind: &setting.kind,
            secret: setting.secret,
        })
        .collect();
    definition_digest(Definition {
        machine_name,
        title,
        auto_attach,
        modules,
        settings,
        messages: messages.to_vec(),
    })
}

/// The catalogs of a stored set — the column's `{language: {key: text}}` object — back into
/// the pair lists [`effective_digest`] takes. Anything but the object shape reads as none.
pub fn catalogs_from_json(value: &serde_json::Value) -> Vec<(String, Vec<(String, String)>)> {
    value
        .as_object()
        .map(|object| {
            object
                .iter()
                .map(|(language, catalog)| {
                    (
                        language.clone(),
                        catalog
                            .as_object()
                            .map(|entries| {
                                entries
                                    .iter()
                                    .map(|(key, text)| {
                                        (key.clone(), text.as_str().unwrap_or_default().to_owned())
                                    })
                                    .collect()
                            })
                            .unwrap_or_default(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

fn definition_digest(mut definition: Definition<'_>) -> String {
    // Every list hashes in canonical order — modules by name, settings by key, the catalogs'
    // languages and keys — so the shipped declaration order does not leak in: the store
    // answers modules `order by name`, and the column's jsonb sorts its object keys; both
    // sides reconstruct to the same bytes.
    definition
        .modules
        .sort_by(|left, right| left.name.cmp(right.name));
    definition
        .settings
        .sort_by(|left, right| left.key.cmp(right.key));
    definition
        .messages
        .sort_by(|left, right| left.0.cmp(&right.0));
    for (_, entries) in &mut definition.messages {
        entries.sort_by(|left, right| left.0.cmp(&right.0));
    }
    let canonical = serde_json::to_string(&definition).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    String::from_utf8(
        bytes
            .iter()
            .flat_map(|b| [DIGITS[(b >> 4) as usize], DIGITS[(b & 0xf) as usize]])
            .collect(),
    )
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The digest is canonical (AUT-029): the declaration order of modules, settings and
    /// catalog entries does not change it — the store answers modules `order by name` and
    /// the column's jsonb sorts its keys, and both sides still reconstruct the shipped
    /// digest of an unmodified set.
    #[test]
    fn the_digest_is_canonical() {
        for set in ALL {
            let mut settings: Vec<SettingDecl> =
                serde_json::from_value(serde_json::to_value(set.settings).unwrap()).unwrap();
            settings.reverse();
            let mut messages = catalogs_from_json(&set.catalog_json());
            messages.reverse();
            let mut modules: Vec<(String, ModuleKind, String)> = set
                .modules
                .iter()
                .map(|m| (m.name.to_owned(), m.kind, m.text.to_owned()))
                .collect();
            modules.sort_by(|left, right| left.0.cmp(&right.0));
            modules.reverse();
            assert_eq!(
                effective_digest(
                    set.machine_name,
                    set.title,
                    set.auto_attach,
                    &modules,
                    &settings,
                    &messages,
                ),
                set.digest(),
                "{}",
                set.machine_name
            );
        }
    }
}
