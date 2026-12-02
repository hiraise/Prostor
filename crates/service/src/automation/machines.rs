//! State machines (§7.3, AUT-010–AUT-012, CMD-005): one machine governs one single-value state
//! or enum field of the projects its set is attached to. Enforcement sits in the values write
//! path — [`gate`] — where an undeclared or condition-blocked transition leaves the value
//! unchanged with a reason, whatever the source (UI, command, API, automation); a transition
//! that lands is noted in the journal, and the engine's pass runs its hooks (exit → transition
//! action → enter) and arms or cancels the transition timers of `rule_timers`. A selector
//! field can pick a variant machine per issue type ([`reselect`] resets a foreign state); new
//! issues are given the initial state ([`initial`]).

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use prostor_domain::IssueId;
use prostor_domain::ProjectId;
use prostor_domain::access::Access;
use prostor_domain::automation::names;
use prostor_domain::fields::FieldKind;
use prostor_domain::issues::values::Value;
use prostor_store::automation as store;
use prostor_store::issues::Issue;
use prostor_store::value_sets;
use sqlx::PgConnection;
use sqlx::PgPool;
use time::OffsetDateTime;

use crate::Error;
use crate::issues::values as issue_values;

use super::Journal;
use super::engine::{Label, Rule};
use super::journal::MachineStep;

/// One attached, enabled state-machine module with its compiled declaration.
#[derive(Clone)]
pub struct Attached {
    pub rule: Rule,
    pub machine: prostor_script::Machine,
    pub outcome: Arc<prostor_script::Outcome>,
}

/// The project's attached, enabled machines that compile, in set order. The zero-machine path
/// is the one indexed read of [`store::machine_modules`].
pub async fn of(conn: &mut PgConnection, project: ProjectId) -> Result<Vec<Attached>, Error> {
    let mut attached = Vec::new();
    for row in store::machine_modules(&mut *conn, project).await? {
        let modules = store::modules(&mut *conn, row.set_id).await?;
        let outcome = super::compile_of(row.set_id, &modules);
        let Some(machine) = outcome
            .declarations
            .get(&row.module_name)
            .and_then(|declaration| declaration.machine.clone())
        else {
            continue;
        };
        attached.push(Attached {
            rule: Rule {
                set: row.set_id,
                module: row.module_id,
                name: row.module_name.clone(),
                project: None,
                label: Label {
                    set: row.set_machine_name.clone(),
                    module: row.module_name,
                },
            },
            machine,
            outcome,
        });
    }
    Ok(attached)
}

/// Whether a machine governs a field: same name (case-insensitively), single value, state or
/// enum kind — the kinds that hold one value of a set.
pub fn governs(machine: &prostor_script::Machine, field: &issue_values::ProjectField) -> bool {
    !field.kind.multi
        && matches!(field.kind.kind, FieldKind::State | FieldKind::Enum)
        && names::eq_own(&machine.field, &field.field.name)
}

/// One machine shape — the default's or a variant's — as the checks read it.
pub(super) struct Shape<'a> {
    pub(super) picks: Option<&'a str>,
    pub(super) initial: &'a str,
    pub(super) states: &'a [prostor_script::declare::State],
    pub(super) transitions: &'a [prostor_script::declare::Transition],
}

/// Every shape of the machine: the variants first, the default last.
fn shapes(machine: &prostor_script::Machine) -> Vec<Shape<'_>> {
    machine
        .variants
        .iter()
        .map(|variant| Shape {
            picks: Some(&variant.picks),
            initial: &variant.initial,
            states: &variant.states,
            transitions: &variant.transitions,
        })
        .chain([Shape {
            picks: None,
            initial: &machine.initial,
            states: &machine.states,
            transitions: &machine.transitions,
        }])
        .collect()
}

/// The shape an issue answers to: the variant its selector value picks, the default otherwise.
/// `held` maps field names to the names of the values they hold.
pub(super) fn shape_of<'a>(
    machine: &'a prostor_script::Machine,
    held: &HashMap<String, String>,
) -> Shape<'a> {
    let picks = machine.selector.as_deref().and_then(|name| {
        held.iter()
            .find(|(field, _)| names::eq_own(field, name))
            .map(|(_, value)| value.as_str())
    });
    let all = shapes(machine);
    match all
        .iter()
        .position(|shape| match shape.picks {
            Some(shape) => picks.is_some_and(|issue| names::eq_own(shape, issue)),
            None => true,
        })
        .or_else(|| all.len().checked_sub(1))
        .and_then(|index| all.into_iter().nth(index))
    {
        Some(shape) => shape,
        // A machine without states cannot be declared; the compile would have refused it.
        None => unreachable!("a machine always has its default shape"),
    }
}

/// The state's declared spelling, for the names the journal and the hooks speak.
fn declared(states: &[prostor_script::declare::State], name: &str) -> String {
    states
        .iter()
        .find(|state| names::eq_own(&state.name, name))
        .map(|state| state.name.clone())
        .unwrap_or_else(|| name.to_owned())
}

/// Every transition of every shape of the machine, its name and the state it lands on, for
/// the command dictionary (CMD-005): a transition name resolves as the value it enters, and
/// the write path's gate keeps the ones the issue's state does not allow.
pub fn transitions(machine: &prostor_script::Machine) -> Vec<(String, String)> {
    shapes(machine)
        .iter()
        .flat_map(|shape| shape.transitions.iter())
        .map(|transition| (transition.name.clone(), transition.to.clone()))
        .collect()
}

/// One line of a governed field's list: a transition by name, or a state offered directly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offered {
    /// The transition's name; `None` for a state the issue may enter directly.
    pub name: Option<String>,
    /// The state it lands on, as declared.
    pub to: String,
}

/// What the field's control lists for an issue under one machine (plan §8.3): from a state of
/// the shape the issue answers to, the transitions that leave it; from nothing or a foreign
/// value, every declared state — what [`gate`] lets through. A transition that guards itself
/// is listed and may still be refused at the write.
pub fn offered(machine: &prostor_script::Machine, held: &HashMap<String, String>) -> Vec<Offered> {
    let shape = shape_of(machine, held);
    let is_state = |name: &str| {
        shape
            .states
            .iter()
            .any(|state| names::eq_own(&state.name, name))
    };
    let current = held
        .iter()
        .find(|(field, _)| names::eq_own(field, &machine.field))
        .map(|(_, value)| value.as_str())
        .filter(|name| is_state(name));
    let Some(current) = current else {
        return shape
            .states
            .iter()
            .map(|state| Offered {
                name: None,
                to: state.name.clone(),
            })
            .collect();
    };
    let mut out: Vec<Offered> = Vec::new();
    for transition in shape.transitions {
        let same = |offered: &Offered| {
            names::eq_own(&offered.to, &transition.to)
                && offered
                    .name
                    .as_deref()
                    .is_some_and(|name| names::eq_own(name, &transition.name))
        };
        if !is_state(&transition.to)
            || !transition
                .from
                .iter()
                .any(|source| names::eq_own(source, current))
            || out.iter().any(same)
        {
            continue;
        }
        out.push(Offered {
            name: Some(transition.name.clone()),
            to: declared(shape.states, &transition.to),
        });
    }
    out
}

/// The declared spelling of the variant an issue's selector value picks, for the calls that
/// must name it as the module does.
pub fn picks_of(
    machine: &prostor_script::Machine,
    held: &HashMap<String, String>,
) -> Option<String> {
    let value = machine.selector.as_deref().and_then(|name| {
        held.iter()
            .find(|(field, _)| names::eq_own(field, name))
            .map(|(_, value)| value.as_str())
    })?;
    machine
        .variants
        .iter()
        .find(|variant| names::eq_own(&variant.picks, value))
        .map(|variant| variant.picks.clone())
}

/// What one issue's single-value set fields hold, as value names keyed by field name — the
/// lookup the selector logic needs.
pub async fn held_names(
    conn: &mut PgConnection,
    issue: &Issue,
    fields: &issue_values::ProjectFields,
) -> Result<HashMap<String, String>, Error> {
    let held = issue_values::of_issue(&mut *conn, issue, fields).await?;
    let mut names = HashMap::new();
    for field in &fields.0 {
        let Some(value) = held.get(&field.id()) else {
            continue;
        };
        if !field.kind.multi && field.kind.kind.set_kind().is_some() {
            let found =
                issue_values::value_names(&mut *conn, field.kind.kind, &[Some(value)]).await?;
            if let Some(name) = value.refs().first().and_then(|id| found.get(id)) {
                names.insert(field.field.name.clone(), name.clone());
            }
        }
    }
    Ok(names)
}

/// The value id a state name maps to in the field's set (case-insensitive), for writes.
pub async fn value_of(
    conn: &mut PgConnection,
    field: &issue_values::ProjectField,
    state: &str,
) -> Result<Option<i64>, Error> {
    let Some(set) = field.attached.set_id else {
        return Ok(None);
    };
    Ok(value_sets::values_of(&mut *conn, &[set])
        .await?
        .into_iter()
        .find(|value| names::eq_own(&value.name, state))
        .map(|value| value.id))
}

/// What [`gate`] decided: the transitions that landed — one step per governing machine that
/// allows them, for the journal and the engine's pass — or nothing, when no machine speaks.
#[derive(Default)]
pub struct Verdict {
    pub steps: Vec<MachineStep>,
}

/// Checks a field write against the machines that govern the field (§7.3, AUT-010). The value
/// the issue holds and the one it would hold come as names of the field's set values; `held`
/// is [`held_names`] of the issue, for the selector. An undeclared or condition-blocked
/// transition is [`Error::Refused`] — the value stays unchanged, the reason reaches whoever
/// tried; a write from nothing or a foreign value (creation, re-entry, AUT-012's reset) may
/// land on any declared state and runs only the enter hook.
#[allow(clippy::too_many_arguments)]
pub async fn gate(
    pool: &PgPool,
    conn: &mut PgConnection,
    actor: &Access,
    issue: &Issue,
    field: &issue_values::ProjectField,
    from: Option<&str>,
    to: Option<&str>,
    held: &HashMap<String, String>,
) -> Result<Verdict, Error> {
    let machines = of(&mut *conn, issue.project_id)
        .await?
        .into_iter()
        .filter(|attached| governs(&attached.machine, field))
        .collect::<Vec<_>>();
    let mut steps = Vec::new();
    for attached in &machines {
        let shape = shape_of(&attached.machine, held);
        let state = |name: Option<&str>| {
            name.is_some_and(|name| {
                shape
                    .states
                    .iter()
                    .any(|state| names::eq_own(&state.name, name))
            })
        };
        match (from, to) {
            // Clearing a governed field from one of its states: no transition declares an
            // empty target.
            (Some(_), None) if state(from) => {
                return Err(blocked(
                    &machines,
                    "the field cannot be emptied under the machine",
                ));
            }
            // Entering from nothing (creation) or a foreign value: any declared state takes,
            // the enter hook alone runs.
            (_, Some(to)) if from.is_none() || !state(from) => {
                if !state(Some(to)) {
                    return Err(blocked(&machines, "undeclared transition"));
                }
                steps.push(MachineStep {
                    module: attached.rule.module,
                    from: None,
                    name: None,
                    to: declared(shape.states, to),
                });
            }
            // A value the machine does not know: undeclared.
            (_, Some(to)) if !state(Some(to)) => {
                return Err(blocked(&machines, "undeclared transition"));
            }
            (Some(from), Some(to)) => {
                let candidates = shape
                    .transitions
                    .iter()
                    .filter(|transition| {
                        names::eq_own(&transition.to, to)
                            && transition
                                .from
                                .iter()
                                .any(|source| names::eq_own(source, from))
                    })
                    .collect::<Vec<_>>();
                let Some(first) = candidates.first() else {
                    return Err(blocked(&machines, "undeclared transition"));
                };
                let name = if candidates.iter().any(|transition| !transition.when) {
                    first.name.clone()
                } else {
                    // Every candidate guards itself: the sandbox decides (one run per machine).
                    match conditions(pool, conn, actor, issue, attached, shape.picks, from, to)
                        .await?
                    {
                        Some(name) => name,
                        None => {
                            return Err(blocked(
                                &machines,
                                "a transition exists but its condition was false",
                            ));
                        }
                    }
                };
                steps.push(MachineStep {
                    module: attached.rule.module,
                    from: Some(declared(shape.states, from)),
                    name: Some(name),
                    to: declared(shape.states, to),
                });
            }
            // Clearing a foreign value: the machine does not speak of it.
            (Some(_), None) => {}
            (None, None) => {}
            // Entering a state from nothing: the arm above is guarded, this one closes the
            // match for the compiler.
            (None, Some(_)) => {}
        }
    }
    Ok(Verdict { steps })
}

/// The refusal of a blocked write: which machines blocked it and why, as one message.
fn blocked(machines: &[Attached], why: &str) -> Error {
    let names = machines
        .iter()
        .map(|attached| format!("{}", attached.rule.label))
        .collect::<Vec<_>>()
        .join(", ");
    Error::Refused(format!("the field is governed by the machine(s) {names}: {why}").into())
}

/// Evaluates the `when` conditions of a transition's candidates in the sandbox (one run of the
/// machine's module): the name of the first candidate that allows it, `None` when none does.
#[allow(clippy::too_many_arguments)]
async fn conditions(
    pool: &PgPool,
    conn: &mut PgConnection,
    actor: &Access,
    issue: &Issue,
    attached: &Attached,
    picks: Option<&str>,
    from: &str,
    to: &str,
) -> Result<Option<String>, Error> {
    let Some(compiled) = attached.outcome.compiled.as_ref() else {
        return Ok(None);
    };
    let bridge = pool.acquire().await.map_err(|error| {
        Error::Internal(format!(
            "the automation bridge could not get a database connection: {error}"
        ))
    })?;
    let snapshot = super::engine::Snapshot::build(
        &mut *conn,
        attached.rule.set,
        issue.id,
        &Journal::new(),
        &Default::default(),
        actor,
    )
    .await?;
    let module = attached.rule.name.clone();
    let allowed = tokio::task::block_in_place(|| {
        let host = Rc::new(super::engine::RunHost::new(
            snapshot,
            OffsetDateTime::now_utc(),
            bridge,
            tokio::runtime::Handle::current(),
        ));
        prostor_script::exec::allow(
            Rc::clone(&host) as Rc<dyn prostor_script::host::Host>,
            compiled,
            &module,
            picks,
            from,
            to,
            prostor_script::Limits::default(),
        )
    });
    if let Some(problem) = allowed.problems.first() {
        return Err(Error::Refused(
            format!(
                "the machine {} failed at line {:?}: {}",
                attached.rule.label, problem.line, problem.message
            )
            .into(),
        ));
    }
    Ok(allowed.transition)
}

/// Arms and cancels the transition timers of one landed transition (AUT-011): entering a state
/// (re)starts the timers of the delayed transitions that wait in it — a self-transition
/// re-arms, which is the periodic reminder — and leaving a state cancels every transition that
/// waited in it, in any shape of the machine.
pub async fn rearm(
    conn: &mut PgConnection,
    attached: &Attached,
    issue: IssueId,
    project: ProjectId,
    left: Option<&str>,
    entered: &str,
    held: &HashMap<String, String>,
) -> Result<(), Error> {
    let machine = &attached.machine;
    let now = OffsetDateTime::now_utc();
    if let Some(left) = left {
        let stale: Vec<String> = shapes(machine)
            .iter()
            .flat_map(|shape| shape.transitions.iter())
            .filter(|transition| transition.after.is_some())
            .filter(|transition| {
                transition
                    .from
                    .iter()
                    .any(|source| names::eq_own(source, left))
            })
            .map(|transition| transition.name.clone())
            .collect();
        if !stale.is_empty() {
            store::cancel_timers(&mut *conn, attached.rule.module, issue, &stale).await?;
        }
    }
    let shape = shape_of(machine, held);
    let waiters: Vec<(String, i64)> = shape
        .transitions
        .iter()
        .filter(|transition| transition.after.is_some())
        .filter(|transition| {
            transition
                .from
                .iter()
                .any(|source| names::eq_own(source, entered))
        })
        .filter_map(|transition| {
            transition
                .after
                .and_then(|ms| i64::try_from(ms).ok())
                .map(|ms| (transition.name.clone(), ms))
        })
        .collect();
    for (name, ms) in waiters {
        store::arm_timer(
            &mut *conn,
            attached.rule.module,
            project,
            issue,
            &name,
            now + time::Duration::milliseconds(ms),
        )
        .await?;
    }
    Ok(())
}

/// Resets foreign states after a selector change (AUT-012): every machine that selects on the
/// changed field, whose variant for the new selector value does not know the governed field's
/// current value, has that field written to the variant's initial state — a trusted write in
/// the caller's transaction, whose own gate pass notes the enter hook and arms the timers.
pub async fn reselect(
    pool: &PgPool,
    conn: &mut PgConnection,
    batch: &mut crate::live::Batch,
    journal: &mut Journal,
    actor: &Access,
    issue: &Issue,
    changed: &issue_values::ProjectField,
) -> Result<(), Error> {
    let fields = issue_values::of_project(&mut *conn, issue.project_id).await?;
    let held = held_names(&mut *conn, issue, &fields).await?;
    for attached in of(&mut *conn, issue.project_id)
        .await?
        .into_iter()
        .filter(|attached| {
            attached
                .machine
                .selector
                .as_deref()
                .is_some_and(|name| names::eq_own(name, &changed.field.name))
        })
    {
        let shape = shape_of(&attached.machine, &held);
        let Some(governed) = fields
            .0
            .iter()
            .find(|field| governs(&attached.machine, field))
            .cloned()
        else {
            continue;
        };
        let current = held
            .iter()
            .find(|(name, _)| names::eq_own(name, &governed.field.name))
            .map(|(_, value)| value.clone());
        let known = current.as_deref().is_some_and(|value| {
            shape
                .states
                .iter()
                .any(|state| names::eq_own(&state.name, value))
        });
        if known && let Some(entered) = current.as_deref() {
            // The state survives the switch; its timers now follow the new shape.
            rearm(
                &mut *conn,
                &attached,
                issue.id,
                issue.project_id,
                None,
                entered,
                &held,
            )
            .await?;
            continue;
        }
        let Some(value) = value_of(&mut *conn, &governed, shape.initial).await? else {
            continue;
        };
        super::engine::write_once(
            pool,
            conn,
            batch,
            journal,
            actor,
            issue,
            &governed,
            Some(&Value::Refs(vec![value])),
            &attached.rule.label,
        )
        .await?;
    }
    Ok(())
}

/// Gives a published issue its initial states (AUT-010): every machine governing a field the
/// input left empty or in a foreign value writes its initial state (the shape the issue's
/// selector value picks) as a trusted write in the publication transaction, and the enter step
/// joins the journal either way — the engine's pass runs the hook and arms the timers. Drafts
/// skip this; their fields settle at publication.
pub async fn entered(
    pool: &PgPool,
    conn: &mut PgConnection,
    batch: &mut crate::live::Batch,
    journal: &mut Journal,
    actor: &Access,
    issue: &Issue,
) -> Result<(), Error> {
    let fields = issue_values::of_project(&mut *conn, issue.project_id).await?;
    let held = held_names(&mut *conn, issue, &fields).await?;
    for attached in of(&mut *conn, issue.project_id).await? {
        let Some(field) = fields
            .0
            .iter()
            .find(|field| governs(&attached.machine, field))
            .cloned()
        else {
            continue;
        };
        let shape = shape_of(&attached.machine, &held);
        let given = held
            .iter()
            .find(|(name, _)| names::eq_own(name, &field.field.name))
            .map(|(_, value)| value.clone());
        match given.as_deref() {
            Some(value)
                if shape
                    .states
                    .iter()
                    .any(|state| names::eq_own(&state.name, value)) =>
            {
                journal.note(
                    issue,
                    MachineStep {
                        module: attached.rule.module,
                        from: None,
                        name: None,
                        to: declared(shape.states, value),
                    },
                );
            }
            _ => {
                let Some(id) = value_of(&mut *conn, &field, shape.initial).await? else {
                    continue;
                };
                super::engine::write_once(
                    pool,
                    conn,
                    batch,
                    journal,
                    actor,
                    issue,
                    &field,
                    Some(&Value::Refs(vec![id])),
                    &attached.rule.label,
                )
                .await?;
            }
        }
    }
    Ok(())
}
