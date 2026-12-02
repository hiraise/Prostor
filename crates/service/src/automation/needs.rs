//! Requirements resolution (AUT-017–AUT-019, the plan's §6.3): what a rule declared it needs,
//! resolved against the projects it is attached to. Pure at the core — `domain` resolves, this
//! module loads the world — and nothing is stored, so every read answers the configuration as it
//! stands (AUT-018: the status recomputes when the project's configuration changes). The engine
//! resolves through the same door and skips a rule whose requirements are unmet in the project.
//! A state machine declares nothing: the field it governs and the states it writes are implied
//! (§7.3), and [`machine`] words them as the same needs.

use prostor_domain::ProjectId;
use prostor_domain::automation::names;
use prostor_domain::automation::requirements::{
    Asked, FieldReq, Resolution, Unmet, ValueReq, World, WorldField, WorldLink, asked, resolve,
};
use prostor_domain::fields::FieldKind;
use prostor_store::automation as store;
use prostor_store::value_sets;
use sqlx::PgConnection;

use crate::Error;
use crate::issues::values as issue_values;

/// One module's needs-setup answer (AUT-018): what is unmet for it in one project.
#[derive(Debug, Clone)]
pub struct ModuleNeeds {
    pub module_id: i64,
    pub module: String,
    pub unmet: Vec<Unmet>,
}

/// Resolves many sets' modules against one database: the instance entities are looked up once
/// for everything asked (the admin list resolves set over project), and the fields of a project
/// load once per project however many sets name them.
pub struct Resolver {
    lookups: store::RequirementLookups,
    worlds: std::collections::HashMap<ProjectId, World>,
}

impl Resolver {
    /// Loads the instance-wide lookups for everything the requirements ask. A set with no
    /// requirements costs nothing: the caller checks [`none`] first and skips resolving.
    pub async fn new(
        conn: &mut PgConnection,
        all: impl Iterator<Item = &prostor_domain::automation::requirements::Requirements>,
    ) -> Result<Self, Error> {
        let Asked {
            logins,
            names,
            issue_ids,
        } = asked(all);
        let lookups = store::requirement_lookups(&mut *conn, &logins, &names, &issue_ids).await?;
        Ok(Self {
            lookups,
            worlds: std::collections::HashMap::new(),
        })
    }

    /// One set's modules in one project: per module, its declaration's unmet requirements.
    /// Modules that declare nothing (helpers) and modules that do not compile answer nothing —
    /// a broken module's state is its compile problems, not its needs.
    pub async fn set(
        &mut self,
        conn: &mut PgConnection,
        outcome: &prostor_script::Outcome,
        modules: &[store::ModuleRow],
        project: ProjectId,
    ) -> Result<Vec<ModuleNeeds>, Error> {
        let mut needs = Vec::new();
        for module in modules {
            let Some(declaration) = outcome.declarations.get(&module.name) else {
                continue;
            };
            let unmet = self.declaration(conn, declaration, project).await?;
            if !unmet.is_empty() {
                needs.push(ModuleNeeds {
                    module_id: module.id,
                    module: module.name.clone(),
                    unmet,
                });
            }
        }
        Ok(needs)
    }

    /// One declaration's unmet requirements in one project: what a rule declared, or what a state
    /// machine implies ([`machine`]). A declaration that needs nothing answers nothing.
    pub async fn declaration(
        &mut self,
        conn: &mut PgConnection,
        declaration: &prostor_script::declare::Declaration,
        project: ProjectId,
    ) -> Result<Vec<Unmet>, Error> {
        if let Some(declared) = &declaration.machine {
            self.ensure_world(conn, project).await?;
            return Ok(machine(declared, &self.worlds[&project]));
        }
        if declaration.requirements.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .one(conn, &declaration.requirements, project)
            .await?
            .unmet)
    }

    /// One declaration's requirements in one project, with the fields cached per project.
    pub async fn one(
        &mut self,
        conn: &mut PgConnection,
        requirements: &prostor_domain::automation::requirements::Requirements,
        project: ProjectId,
    ) -> Result<Resolution, Error> {
        self.ensure_world(conn, project).await?;
        let world = self
            .worlds
            .get_mut(&project)
            .unwrap_or_else(|| unreachable!("the world was ensured above"));
        // Tracking is asked of the database for a rule that requires it alone (the plan's §12).
        if requirements.time_tracking && world.time_tracking.is_none() {
            let tracking = prostor_store::time::tracking(&mut *conn, project).await?;
            world.time_tracking = Some(tracking.enabled && tracking.spent_field_id.is_some());
        }
        Ok(resolve(requirements, world))
    }

    /// The project's fields with the values of their sets, loaded once per project however many
    /// declarations ask.
    async fn ensure_world(
        &mut self,
        conn: &mut PgConnection,
        project: ProjectId,
    ) -> Result<(), Error> {
        if self.worlds.contains_key(&project) {
            return Ok(());
        }
        let world_fields = world_fields(conn, project).await?;
        let links = self
            .lookups
            .links
            .iter()
            .map(|(id, source, target, undirected)| WorldLink {
                id: *id,
                source: source.clone(),
                target: target.clone(),
                undirected: undirected.clone(),
            })
            .collect::<Vec<_>>();
        let world = World {
            fields: world_fields,
            users: self.lookups.users.clone(),
            groups: self.lookups.groups.clone(),
            projects: self.lookups.projects.clone(),
            tags: self.lookups.tags.clone(),
            searches: self.lookups.searches.clone(),
            issues: self.lookups.issues.clone(),
            links,
            time_tracking: None,
        };
        self.worlds.insert(project, world);
        Ok(())
    }
}

/// Whether every declaration is requirement-free, so a read or a run never builds a resolver.
pub fn none<'a>(outcomes: impl IntoIterator<Item = &'a prostor_script::Outcome>) -> bool {
    outcomes
        .into_iter()
        .flat_map(|outcome| outcome.declarations.values())
        .all(|declaration| declaration.requirements.is_empty())
}

/// Whether any declaration is a state machine: its needs are implied, not declared, so a read
/// resolves for it although [`none`] holds.
pub fn machines<'a>(outcomes: impl IntoIterator<Item = &'a prostor_script::Outcome>) -> bool {
    outcomes
        .into_iter()
        .flat_map(|outcome| outcome.declarations.values())
        .any(|declaration| declaration.machine.is_some())
}

/// A state machine's implied requirements (§7.3), as needs (AUT-018): the field it governs —
/// single-valued, of the state or enum kind, as the write path's gate knows it — and the states
/// of every shape as that field's values. The engine skips a machine whose field the project
/// lacks and writes only the states the field's set holds, so with either unmet the machine is
/// enabled but inactive there; auto-fix creates both like any field and value (AUT-019).
pub fn machine(machine: &prostor_script::Machine, world: &World) -> Vec<Unmet> {
    let field = machine_field(machine);
    let governed = world.fields.iter().find(|found| {
        names::eq_own(&found.name, &field.alias)
            || found
                .builtin
                .as_deref()
                .is_some_and(|key| key == field.alias)
    });
    let Some(governed) = governed
        .filter(|found| !found.multi && matches!(found.kind, FieldKind::State | FieldKind::Enum))
    else {
        return vec![Unmet::Field {
            alias: field.alias,
            name: None,
            kind: field.kind,
            multi: false,
        }];
    };
    field
        .values
        .iter()
        .filter(|value| {
            !governed
                .values
                .iter()
                .any(|(_, name)| names::eq_own(name, &value.alias))
        })
        .map(|value| Unmet::Value {
            alias: value.alias.clone(),
            field: field.alias.clone(),
            name: None,
        })
        .collect()
}

/// The field a state machine implies (§7.3): its governed field by name, single-valued — created
/// as an enum field when missing — holding every state of every shape as its values.
pub fn machine_field(machine: &prostor_script::Machine) -> FieldReq {
    let mut values: Vec<ValueReq> = Vec::new();
    for state in machine.states.iter().chain(
        machine
            .variants
            .iter()
            .flat_map(|variant| variant.states.iter()),
    ) {
        if !values
            .iter()
            .any(|value| names::eq_own(&value.alias, &state.name))
        {
            values.push(ValueReq {
                alias: state.name.clone(),
                name: None,
            });
        }
    }
    FieldReq {
        alias: machine.field.clone(),
        name: None,
        kind: FieldKind::Enum,
        multi: false,
        values,
    }
}

/// The engine's door: one module's requirements in one project, loaded in one call. Skipped
/// wholesale when the module declares nothing.
pub async fn one(
    conn: &mut PgConnection,
    requirements: &prostor_domain::automation::requirements::Requirements,
    project: ProjectId,
) -> Result<Resolution, Error> {
    let mut resolver = Resolver::new(conn, std::iter::once(requirements)).await?;
    resolver.one(conn, requirements, project).await
}

/// What the project calls the fields and values a module's requirements alias — their real
/// names, in the project's language, by alias — a field's words joined with hyphens, as a query
/// spells them: what a scheduled rule's `query` names them by
/// (§7.1), so a rule never spells a real name of its own. A value's alias wins over a field's
/// of the same spelling.
pub async fn requirement_names(
    conn: &mut PgConnection,
    requirements: &prostor_domain::automation::requirements::Requirements,
    project: ProjectId,
) -> Result<std::collections::HashMap<String, String>, Error> {
    let mut names = std::collections::HashMap::new();
    if requirements.is_empty() {
        return Ok(names);
    }
    let mut resolver = Resolver::new(conn, std::iter::once(requirements)).await?;
    let resolution = resolver.one(conn, requirements, project).await?;
    let world = &resolver.worlds[&project];
    for (alias, used) in &resolution.fields {
        let Some(field) = world.fields.iter().find(|field| field.id == used.field) else {
            continue;
        };
        names.insert(
            alias.clone(),
            field.name.split_whitespace().collect::<Vec<_>>().join("-"),
        );
        for (id, name) in &field.values {
            for (value_alias, value) in &used.values {
                if value == id {
                    names.insert(value_alias.clone(), name.clone());
                }
            }
        }
    }
    Ok(names)
}

/// The auto-fix's door: one declaration's unmet requirements in one project — declared or, for a
/// state machine, implied — loaded in one call.
pub async fn declaration(
    conn: &mut PgConnection,
    declaration: &prostor_script::declare::Declaration,
    project: ProjectId,
) -> Result<Vec<Unmet>, Error> {
    let mut resolver = Resolver::new(conn, std::iter::once(&declaration.requirements)).await?;
    resolver.declaration(conn, declaration, project).await
}

/// The fields a project has attached, with the values of their sets, as the world speaks of them.
async fn world_fields(
    conn: &mut PgConnection,
    project: ProjectId,
) -> Result<Vec<WorldField>, Error> {
    let fields = issue_values::of_project(&mut *conn, project).await?;
    let mut sets: Vec<i64> = fields
        .0
        .iter()
        .filter_map(|field| field.attached.set_id)
        .collect();
    sets.sort_unstable();
    sets.dedup();
    let set_values = value_sets::values_of(&mut *conn, &sets).await?;
    Ok(fields
        .0
        .iter()
        .map(|field| WorldField {
            id: field.id(),
            name: field.field.name.clone(),
            builtin: field.field.builtin.clone(),
            kind: field.kind.kind,
            multi: field.kind.multi,
            set: field.attached.set_id,
            values: field
                .attached
                .set_id
                .map(|set| {
                    set_values
                        .iter()
                        .filter(|value| value.set_id == set)
                        .map(|value| (value.id, value.name.clone()))
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect())
}
