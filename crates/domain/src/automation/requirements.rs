//! Requirements (AUT-017–AUT-019, the plan's §6.3): what a rule declares it needs — project
//! fields with their values, and instance entities by name — resolved against one project into
//! the aliases the rule addresses things by. Pure, like `rules::needs`: the service fills the
//! world from the store, nothing is stored, and every read resolves again, so a configuration
//! change recomputes the status by itself (AUT-018). Requirements never grant permissions.

use super::names;
use std::collections::HashMap;

use crate::fields::FieldKind;

use crate::FieldId;

/// What a module declared it needs (AUT-017). Aliases are the script's own identifiers; the
/// optional real names make the alias survive renames — a requirement matches the field (or
/// value) that carries the real name, and keeps matching it after the name changes, because the
/// alias is what the declaration is read by once the entity exists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Requirements {
    pub fields: Vec<FieldReq>,
    pub users: Vec<EntityReq>,
    pub groups: Vec<EntityReq>,
    pub projects: Vec<EntityReq>,
    pub tags: Vec<EntityReq>,
    pub searches: Vec<EntityReq>,
    pub issues: Vec<IssueReq>,
    pub links: Vec<LinkReq>,
    /// A rule of the time domain (the plan's §12): it stays inactive in a project that does not
    /// track time. Nothing to name, so no alias.
    pub time_tracking: bool,
}

impl Requirements {
    /// Whether nothing is declared: reads and runs skip resolution wholly.
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
            && self.users.is_empty()
            && self.groups.is_empty()
            && self.projects.is_empty()
            && self.tags.is_empty()
            && self.searches.is_empty()
            && self.issues.is_empty()
            && self.links.is_empty()
            && !self.time_tracking
    }
}

/// One required field: the alias the script uses, the real name it is looked up by (the alias
/// when absent), the exact type and multiplicity, and the values the set must hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldReq {
    pub alias: String,
    pub name: Option<String>,
    pub kind: FieldKind,
    pub multi: bool,
    pub values: Vec<ValueReq>,
}

/// One required value of a required field: its alias, and the real name it is looked up by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueReq {
    pub alias: String,
    pub name: Option<String>,
}

/// One required instance entity: the alias, and the name (a login for users) it is looked up
/// by — the alias again when no real name is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityReq {
    pub alias: String,
    pub name: String,
}

/// One required issue, by its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueReq {
    pub alias: String,
    pub id: i64,
}

/// One required link type, by its direction names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkReq {
    pub alias: String,
    pub outward: String,
    pub inward: Option<String>,
}

/// What the world holds, filled by the service from the store: the fields attached to the one
/// project with the values of their sets, and the instance entities the declarations asked for
/// (matched case-insensitively, AUT-018).
#[derive(Debug, Clone, Default)]
pub struct World {
    pub fields: Vec<WorldField>,
    pub users: Vec<(i64, String)>,
    pub groups: Vec<(i64, String)>,
    pub projects: Vec<(i64, String)>,
    pub tags: Vec<(i64, String)>,
    pub searches: Vec<(i64, String)>,
    pub issues: Vec<i64>,
    pub links: Vec<WorldLink>,
    /// Whether the project tracks time with a spent field; `None` until a rule asked.
    pub time_tracking: Option<bool>,
}

/// One attached field with the values of its set.
#[derive(Debug, Clone)]
pub struct WorldField {
    pub id: FieldId,
    pub name: String,
    /// The built-in key (`fields.builtin`), which a real name may name instead.
    pub builtin: Option<String>,
    pub kind: FieldKind,
    pub multi: bool,
    pub set: Option<i64>,
    pub values: Vec<(i64, String)>,
}

/// One link type by its direction names: the source name, the target name of a directed type,
/// and the single name of an undirected one.
#[derive(Debug, Clone)]
pub struct WorldLink {
    pub id: i64,
    pub source: String,
    pub target: Option<String>,
    pub undirected: Option<String>,
}

/// What a resolution found: the unmet requirements with their reasons, and the aliases the rule
/// may use — a field alias stands for the field and its value aliases for the set's values
/// (available by alias in `ctx` at run time, §4.1); every other alias stands for the entity id.
#[derive(Debug, Clone, Default)]
pub struct Resolution {
    pub unmet: Vec<Unmet>,
    pub fields: HashMap<String, FieldUse>,
    pub entities: HashMap<String, i64>,
}

/// A resolved field: its id and the ids of the values its aliases stand for.
#[derive(Debug, Clone, Default)]
pub struct FieldUse {
    pub field: FieldId,
    pub values: HashMap<String, i64>,
}

/// One unmet requirement (AUT-018): why a rule is enabled but inactive in a project. The web
/// words these in both languages; `fixable` marks what auto-fix can create (AUT-019): fields,
/// values and link types — people, issues, tags and searches stay manual.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unmet {
    Field {
        alias: String,
        name: Option<String>,
        kind: FieldKind,
        multi: bool,
    },
    Value {
        alias: String,
        /// The required field's alias.
        field: String,
        name: Option<String>,
    },
    User {
        alias: String,
        login: String,
    },
    Group {
        alias: String,
        name: String,
    },
    Project {
        alias: String,
        name: String,
    },
    Issue {
        alias: String,
        id: i64,
    },
    Tag {
        alias: String,
        name: String,
    },
    Search {
        alias: String,
        name: String,
    },
    Link {
        alias: String,
        outward: String,
        inward: Option<String>,
    },
    /// Tracking is off in the project, or has no spent field: the project turns it on by hand
    /// on its tab — nothing for auto-fix to create.
    TimeTracking,
}

impl Unmet {
    /// The alias the unmet requirement was declared under.
    pub fn alias(&self) -> &str {
        match self {
            Unmet::Field { alias, .. }
            | Unmet::Value { alias, .. }
            | Unmet::User { alias, .. }
            | Unmet::Group { alias, .. }
            | Unmet::Project { alias, .. }
            | Unmet::Issue { alias, .. }
            | Unmet::Tag { alias, .. }
            | Unmet::Search { alias, .. }
            | Unmet::Link { alias, .. } => alias,
            Unmet::TimeTracking => "",
        }
    }

    /// Whether auto-fix can create it (AUT-019).
    pub fn fixable(&self) -> bool {
        matches!(
            self,
            Unmet::Field { .. } | Unmet::Value { .. } | Unmet::Link { .. }
        )
    }
}

/// Resolves declarations against the world. Names match case-insensitively; a field matches by
/// its real name — or its built-in key, so a requirement can name the built-in fields in any
/// instance language — with the exact kind and multiplicity; a value matches by its real name
/// within the field's set. Everything asked for is answered, met or unmet.
pub fn resolve(requirements: &Requirements, world: &World) -> Resolution {
    let mut resolution = Resolution::default();
    for field in &requirements.fields {
        match find_field(world, field) {
            None => resolution.unmet.push(Unmet::Field {
                alias: field.alias.clone(),
                name: field.name.clone(),
                kind: field.kind,
                multi: field.multi,
            }),
            Some(found) => {
                let mut use_of = FieldUse {
                    field: found.id,
                    values: HashMap::new(),
                };
                for value in &field.values {
                    let needle = value.name.as_deref().unwrap_or(&value.alias);
                    match found
                        .values
                        .iter()
                        .find(|(_, name)| names::same(name, needle))
                    {
                        Some((id, _)) => {
                            use_of.values.insert(value.alias.clone(), *id);
                        }
                        None => resolution.unmet.push(Unmet::Value {
                            alias: value.alias.clone(),
                            field: field.alias.clone(),
                            name: value.name.clone(),
                        }),
                    }
                }
                resolution.fields.insert(field.alias.clone(), use_of);
            }
        }
    }
    for kind in [
        Named::Users,
        Named::Groups,
        Named::Projects,
        Named::Tags,
        Named::Searches,
    ] {
        for required in kind.requirements(requirements) {
            let found = kind
                .pairs(world)
                .iter()
                .find(|(_, name)| names::eq_own(name, &required.name));
            match found {
                Some((id, _)) => {
                    resolution.entities.insert(required.alias.clone(), *id);
                }
                None => resolution
                    .unmet
                    .push(kind.unmet(&required.alias, &required.name)),
            }
        }
    }
    for issue in &requirements.issues {
        if world.issues.contains(&issue.id) {
            resolution.entities.insert(issue.alias.clone(), issue.id);
        } else {
            resolution.unmet.push(Unmet::Issue {
                alias: issue.alias.clone(),
                id: issue.id,
            });
        }
    }
    for link in &requirements.links {
        match find_link(world, link) {
            Some(id) => {
                resolution.entities.insert(link.alias.clone(), id);
            }
            None => resolution.unmet.push(Unmet::Link {
                alias: link.alias.clone(),
                outward: link.outward.clone(),
                inward: link.inward.clone(),
            }),
        }
    }
    if requirements.time_tracking && !world.time_tracking.unwrap_or(false) {
        resolution.unmet.push(Unmet::TimeTracking);
    }
    resolution
}

/// The instance entities the loop resolves by name: which list of the declarations and the
/// world, and how an unmet one is said.
#[derive(Debug, Clone, Copy)]
enum Named {
    Users,
    Groups,
    Projects,
    Tags,
    Searches,
}

impl Named {
    fn requirements(self, requirements: &Requirements) -> &[EntityReq] {
        match self {
            Named::Users => &requirements.users,
            Named::Groups => &requirements.groups,
            Named::Projects => &requirements.projects,
            Named::Tags => &requirements.tags,
            Named::Searches => &requirements.searches,
        }
    }

    fn pairs(self, world: &World) -> &[(i64, String)] {
        match self {
            Named::Users => &world.users,
            Named::Groups => &world.groups,
            Named::Projects => &world.projects,
            Named::Tags => &world.tags,
            Named::Searches => &world.searches,
        }
    }

    fn unmet(self, alias: &str, name: &str) -> Unmet {
        match self {
            Named::Users => Unmet::User {
                alias: alias.to_owned(),
                login: name.to_owned(),
            },
            Named::Groups => Unmet::Group {
                alias: alias.to_owned(),
                name: name.to_owned(),
            },
            Named::Projects => Unmet::Project {
                alias: alias.to_owned(),
                name: name.to_owned(),
            },
            Named::Tags => Unmet::Tag {
                alias: alias.to_owned(),
                name: name.to_owned(),
            },
            Named::Searches => Unmet::Search {
                alias: alias.to_owned(),
                name: name.to_owned(),
            },
        }
    }
}

/// The field a requirement names: the real name (or the built-in key it may name instead) with
/// the exact kind and multiplicity. A shipped name matches in either language of the
/// instance ([`names`](super::names)).
fn find_field<'a>(world: &'a World, field: &FieldReq) -> Option<&'a WorldField> {
    let needle = field.name.as_deref().unwrap_or(&field.alias);
    world.fields.iter().find(|found| {
        (names::same(&found.name, needle)
            || found.builtin.as_deref().is_some_and(|key| key == needle))
            && found.kind == field.kind
            && found.multi == field.multi
    })
}

/// The link type a requirement names: a directed one by its source and target names, an
/// undirected one by its single name; a requirement without an inward name also matches a
/// directed type by its source name alone.
fn find_link(world: &World, link: &LinkReq) -> Option<i64> {
    world.links.iter().find_map(|found| {
        let source = names::same(&found.source, &link.outward)
            || found
                .undirected
                .as_deref()
                .is_some_and(|name| names::same(name, &link.outward));
        let target = match (&link.inward, &found.target) {
            (Some(want), Some(has)) => names::same(has, want),
            (Some(_), None) => false,
            (None, _) => true,
        };
        (source && target).then_some(found.id)
    })
}

/// Every name, login and id the declarations ask the world for, so the service loads the world
/// in one query per kind.
#[derive(Debug, Clone, Default)]
pub struct Asked {
    pub logins: Vec<String>,
    pub names: Vec<String>,
    pub issue_ids: Vec<i64>,
}

/// Collects what a list of declarations asks for (deduplicated, in order). Link types are few
/// and matched in memory, so they ask for nothing here.
pub fn asked<'a>(requirements: impl IntoIterator<Item = &'a Requirements>) -> Asked {
    let mut asked = Asked::default();
    let name_of = |asked: &mut Asked, name: &str| {
        if !asked
            .names
            .iter()
            .any(|held| held.eq_ignore_ascii_case(name))
        {
            asked.names.push(name.to_owned());
        }
    };
    for requirements in requirements {
        for user in &requirements.users {
            if !asked
                .logins
                .iter()
                .any(|held| held.eq_ignore_ascii_case(&user.name))
            {
                asked.logins.push(user.name.clone());
            }
        }
        for name in requirements
            .groups
            .iter()
            .map(|group| &group.name)
            .chain(requirements.projects.iter().map(|project| &project.name))
            .chain(requirements.tags.iter().map(|tag| &tag.name))
            .chain(requirements.searches.iter().map(|search| &search.name))
        {
            name_of(&mut asked, name);
        }
        for issue in &requirements.issues {
            if !asked.issue_ids.contains(&issue.id) {
                asked.issue_ids.push(issue.id);
            }
        }
    }
    asked
}

#[cfg(test)]
mod time_tracking_tests {
    use super::*;

    #[test]
    fn time_tracking_is_unmet_where_the_project_does_not_track() {
        let requirements = Requirements {
            time_tracking: true,
            ..Requirements::default()
        };
        let mut world = World::default();
        let unmet = resolve(&requirements, &world).unmet;
        assert!(matches!(unmet.as_slice(), [Unmet::TimeTracking]));
        assert!(!requirements.is_empty());
        assert!(!Unmet::TimeTracking.fixable());
        world.time_tracking = Some(true);
        assert!(resolve(&requirements, &world).unmet.is_empty());
    }
}
