//! The script API's root module `prostor` and the rule module shape (§4.1, D-073): one exported
//! declaration per module — `export default onChange({ … })` and its kin. A module holds exactly
//! one rule (AUT-014: a second declaration is rejected, not silently kept); a helper holds none.
//! State machines are declared data, so their checks (one initial state, known transition ends)
//! read the declaration instead of running anything.

use prostor_domain::automation::ModuleKind;
use prostor_domain::automation::requirements::{
    EntityReq, FieldReq, IssueReq, LinkReq, Requirements, ValueReq,
};
use prostor_domain::fields::FieldKind;

/// Every binding of the root module, with the doc string the P3 typings and reference generate
/// from (§4.5): a unit test fails on a binding without one.
pub const BINDINGS: &[(&str, &str)] = &[
    (
        "onChange",
        "Declares an on-change rule: runs when an issue of the attached project changes. The \
         object takes `title`, `guard(ctx)` (optional, return false to skip), `run(ctx)` and \
         `requirements` (optional, the plan's §6.3). The opt-in `onRemove: true` (AUT-004) also \
         fires the rule while the issue is being deleted — `ctx.flags.removed` is then true, and \
         `ctx.block` vetoes the deletion; opting in keeps ordinary change firing. Export the \
         call's result as the module's default export.",
    ),
    (
        "onSchedule",
        "Declares a scheduled rule that runs on a cron schedule as the system automation user. \
         The object takes `title`, `schedule: { cron }` (seconds to year, `?` allowed), a \
         `query` — a string, or a function `(ctx) => string` computed once per run from \
         `ctx.project` and `ctx.settings` — naming the issues of the attached project the rule \
         runs on, an optional `guard(ctx)` (return false to skip the issue) and `run(ctx)` per \
         issue. Two options: `quiet` (no change notifications for anything the run changes, \
         the on-change cascade included) and `stampUpdated` (the run's changes stamp \
         `updated` / `updated by`; off by default).",
    ),
    (
        "action",
        "Declares an action rule the user runs from a menu or the command dialog. The object \
         takes `title`, `command` (an instance-wide unique word of lower-case letters, digits \
         and hyphens), an optional `input: { type, label }` for the one value it may ask, \
         `guard(ctx)` and `run(ctx)`.",
    ),
    (
        "stateMachine",
        "Declares a machine over one single-value field: `title`, `field`, `states` \
         (`[{ name, initial?, terminal?, enter?(ctx)?, exit?(ctx)? }]`, exactly one initial), \
         `transitions` (`[{ name, from: name | [names], to, when?(ctx)?, run?(ctx)?, \
         after?: period }]` — `after` fires the transition by itself once the source state has \
         held that long, as the system automation user). Undeclared transitions leave the value \
         unchanged (the plan's §7.3). A `selector` field with `variants` \
         (`[{ for: value, states, transitions }]`) gives the issue's type its own machine, the \
         top-level one the default; a selector change resets a foreign state to the variant's \
         initial.",
    ),
];

/// The root module's source: thin wrappers over one native declare, so a duplicate declaration
/// throws where the stack still names the author's line.
pub const SOURCE: &str = r"
export function onChange(spec) { return declare('on-change', spec); }
export function onSchedule(spec) { return declare('on-schedule', spec); }
export function action(spec) { return declare('action', spec); }
export function stateMachine(spec) { return declare('state-machine', spec); }

function declare(kind, spec) {
  if (!spec || typeof spec !== 'object') {
    throw new Error('the declaration must be an object: export default onChange({ … })');
  }
  if (!__prostor_declare(kind, spec)) {
    throw new Error('this module already declares a rule: a module holds exactly one');
  }
  return spec;
}
";

/// The exports of `prostor/dates` (AUT-055), with the doc string the typings generate from
/// (§4.5): a unit test fails on a binding without one.
pub const DATES_BINDINGS: &[(&str, &str)] = &[
    (
        "dates.period(text)",
        "A period string — `2w4d3h15m`, any order, `s` too — as a count of milliseconds; \
         throws when the text is not one. Calendar length: a day is always 24 hours here.",
    ),
    (
        "dates.periodText(ms)",
        "A count of milliseconds as the canonical period string: whole weeks, days, hours and \
         minutes first (`2w4d3h15m`), then seconds when they are not whole minutes.",
    ),
    (
        "dates.format(ms, pattern, zone?)",
        "A moment in a zone — the instance's when not given — as text. The pattern's tokens are \
         `YYYY`, `MM`, `DD`, `HH`, `mm`, `ss`; anything else passes through as written.",
    ),
    (
        "dates.parse(text, pattern, zone?)",
        "Text read by a pattern of `dates.format`'s tokens in a zone as a moment in \
         milliseconds; `null` when it does not fit the pattern.",
    ),
    (
        "dates.startOfDay(ms, zone?)",
        "The first moment of the calendar day the given moment falls on, in the zone.",
    ),
    (
        "dates.dateOnly(ms, zone?)",
        "The stored form of a date-only field: the calendar day the moment falls on in the \
         zone, as 12:00 UTC — noon keeps the day the same in every zone.",
    ),
    (
        "dates.sameDay(a, b, zone?)",
        "Whether two moments fall on one calendar day of the zone.",
    ),
    (
        "dates.iso(ms, zone?) / dates.fromIso(text)",
        "`iso` writes the moment as `YYYY-MM-DDTHH:mm:ss` with the zone's offset \
         (`…T00:00+03:00`); `fromIso` reads such a text — with `Z`, an offset or none (UTC) — \
         back to milliseconds, `null` when it is not one.",
    ),
    (
        "dates.now()",
        "The run's clock in milliseconds — one value per execution, so runs stay reproducible.",
    ),
];

/// The `prostor/dates` module's source: the period arithmetic is plain arithmetic and stays in
/// the sandbox; everything that needs a time zone crosses to the host, which owns the tz
/// database and the instance's default zone.
pub const DATES_SOURCE: &str = r"
const UNIT_MS = { w: 6048e5, d: 864e5, h: 36e5, m: 6e4, s: 1e3 };
const UNIT_ORDER = ['w', 'd', 'h', 'm', 's'];

export function period(text) {
  const raw = String(text ?? '').trim();
  if (raw === '') throw new Error('a period is written like 2w4d3h15m');
  let rest = raw;
  const seen = {};
  let ms = 0;
  while (rest !== '') {
    const found = /^(\d+)([wdhms])/.exec(rest);
    if (!found) throw new Error('a period is written like 2w4d3h15m, not ' + raw);
    const [, count, unit] = found;
    if (seen[unit]) throw new Error('the unit ' + unit + ' comes twice in ' + raw);
    seen[unit] = true;
    ms += Number(count) * UNIT_MS[unit];
    rest = rest.slice(found[0].length);
  }
  return ms;
}

export function periodText(ms) {
  let rest = Math.trunc(Number(ms ?? 0));
  const negative = rest < 0;
  if (negative) rest = -rest;
  const parts = [];
  for (const unit of UNIT_ORDER) {
    const size = UNIT_MS[unit];
    if (rest >= size) {
      parts.push(Math.floor(rest / size) + unit);
      rest %= size;
    }
  }
  if (parts.length === 0) parts.push('0s');
  return (negative ? '-' : '') + parts.join('');
}

const askDates = (op, input) => JSON.parse(__dates_op(op, JSON.stringify(input)));
const zoneOf = (zone) => zone == null ? null : String(zone);

export function format(ms, pattern, zone) {
  return askDates('format', { ms: Number(ms), pattern: String(pattern ?? ''), zone: zoneOf(zone) });
}

export function parse(text, pattern, zone) {
  return askDates('parse', { text: String(text ?? ''), pattern: String(pattern ?? ''),
                             zone: zoneOf(zone) });
}

export function startOfDay(ms, zone) {
  return askDates('start_of_day', { ms: Number(ms), zone: zoneOf(zone) });
}

export function dateOnly(ms, zone) {
  return askDates('date_only', { ms: Number(ms), zone: zoneOf(zone) });
}

export function sameDay(a, b, zone) {
  return askDates('same_day', { a: Number(a), b: Number(b), zone: zoneOf(zone) });
}

export function iso(ms, zone) {
  return askDates('iso', { ms: Number(ms), zone: zoneOf(zone) });
}

export function fromIso(text) {
  return askDates('from_iso', { text: String(text ?? '') });
}

export function now() {
  return askDates('now', {});
}
";

/// The field kinds a requirement may name (AUT-017).
pub const FIELD_KINDS: &[&str] = &[
    "string",
    "text",
    "integer",
    "float",
    "date",
    "date_time",
    "duration",
    "enum",
    "state",
    "user",
    "group",
    "version",
    "build",
    "owned",
];

/// The input types an action may ask for (AUT-009).
pub const INPUT_TYPES: &[&str] = &[
    "string",
    "integer",
    "float",
    "date",
    "date-time",
    "period",
    "issue",
    "project",
    "user",
    "group",
    "tag",
    "build",
    "enum-value",
    "field-value",
    "version",
    "state",
];

/// What a module declared, as the checks and the engine need it. Data only — functions stay in
/// the runtime; the engine calls them there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    pub kind: ModuleKind,
    pub title: String,
    /// An action's command word (instance-wide unique, AUT-014).
    pub command: Option<String>,
    /// An action's input (AUT-009).
    pub input: Option<Input>,
    /// A scheduled rule's normalized cron expression.
    pub cron: Option<String>,
    /// An on-change rule's opt-in to firing while the issue is being deleted (AUT-004): the
    /// default is change-only, and opting in keeps ordinary change firing.
    pub on_remove: bool,
    /// A scheduled rule's options (AUT-006): `quiet` leaves no change notifications for
    /// anything its run changes, the on-change cascade included; `stamp_updated` makes the
    /// run's changes stamp `updated` / `updated by`, which they leave alone by default.
    pub quiet: bool,
    pub stamp_updated: bool,
    /// A state machine's declared data.
    pub machine: Option<Machine>,
    /// What the rule needs to run (AUT-017, the plan's §6.3). Empty for helpers, whose modules
    /// declare nothing, and for state machines, whose governed field and values are implied
    /// (§7.3).
    pub requirements: Requirements,
}

/// The one value an action may ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub kind: String,
    pub label: Option<String>,
}

/// A state machine's shape (§7.3): the declared data the checks and the scheduler read — the
/// `enter` / `exit` / `when` / `run` functions stay in the module's spec and run only through
/// [`crate::exec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    pub field: String,
    /// The field whose value picks the variant (AUT-012); `None` is the plain machine.
    pub selector: Option<String>,
    pub initial: String,
    pub states: Vec<State>,
    pub transitions: Vec<Transition>,
    /// Alternative machines keyed by selector value (AUT-012); the plain shape above is the
    /// default every other selector value falls back to.
    pub variants: Vec<Variant>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    pub name: String,
    pub terminal: bool,
    /// The state runs an `enter` / `exit` hook (kept as a flag: the functions themselves live in
    /// the spec and are called by name at run time).
    pub enter: bool,
    pub exit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    pub name: String,
    pub from: Vec<String>,
    pub to: String,
    /// The transition guards itself with a `when(ctx)` condition.
    pub when: bool,
    /// The transition carries a `run(ctx)` action.
    pub action: bool,
    /// A delayed transition (AUT-011): the milliseconds after entering the source state before
    /// it fires by itself, as the system automation user.
    pub after: Option<u64>,
}

/// One alternative machine of a selector value (AUT-012): its own states, transitions and
/// initial state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    /// The selector value that picks this machine.
    pub picks: String,
    pub initial: String,
    pub states: Vec<State>,
    pub transitions: Vec<Transition>,
}

/// The property reads the validation needs, over whatever object shape a host gives the spec.
/// Absent optional properties answer `None`; the QuickJS implementation lives with the compile
/// loop, so this module stays testable without a runtime.
pub trait Spec {
    fn string(&self, key: &str) -> Option<String>;
    fn is_function(&self, key: &str) -> bool;
    fn has(&self, key: &str) -> bool;
    fn flag(&self, key: &str) -> bool;
    /// A property that answers only when it is a boolean.
    fn boolean(&self, _key: &str) -> Option<bool> {
        None
    }
    /// A property that may be one string or an array of strings.
    fn strings(&self, key: &str) -> Vec<String>;
    /// An array of objects, each read the same way.
    fn entries(&self, key: &str) -> Vec<Box<dyn Spec + '_>>;
    /// A nested object property.
    fn object(&self, key: &str) -> Option<Box<dyn Spec + '_>>;
    /// A whole-number property, when the host can read one.
    fn integer(&self, _key: &str) -> Option<i64> {
        None
    }
    fn string_at(&self, path: &[&str]) -> Option<String> {
        match path.split_first() {
            Some((head, [])) => self.string(head),
            Some((head, rest)) => self.object(head)?.string_at(rest),
            None => None,
        }
    }
}

/// Reads a rule's `requirements` (AUT-017, the plan's §6.3): fields with their kind,
/// multiplicity and required values, and instance entities by name or id. Aliases must be
/// unique across everything the module declares; every problem is collected.
fn read_requirements(spec: &dyn Spec, problems: &mut Vec<String>) -> Requirements {
    let mut read = Requirements::default();
    let Some(source) = spec.object("requirements") else {
        return read;
    };
    let mut seen: Vec<String> = Vec::new();
    let alias_of =
        |problems: &mut Vec<String>, entry: &dyn Spec, what: &str, seen: &mut Vec<String>| {
            let alias = entry.string("alias")?.trim().to_owned();
            if alias.is_empty() {
                problems.push(format!("a required {what} needs a non-empty `alias`"));
                return None;
            }
            if seen.contains(&alias) {
                problems.push(format!("the alias `{alias}` is declared twice"));
                return None;
            }
            seen.push(alias.clone());
            Some(alias)
        };
    let real_name = |entry: &dyn Spec| {
        entry
            .string("name")
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
    };
    for field in source.entries("fields") {
        let Some(alias) = alias_of(problems, &*field, "field", &mut seen) else {
            continue;
        };
        let kind_key = field.string("kind").map(|key| key.trim().to_owned());
        let Some(kind) = kind_key.as_deref().and_then(FieldKind::parse).or_else(|| {
            problems.push(format!(
                "the required field `{alias}` needs a `kind` of: {}",
                FIELD_KINDS.join(", ")
            ));
            None
        }) else {
            continue;
        };
        let multi = field.flag("multi");
        let mut values = Vec::new();
        if field.has("values") {
            let holds_values = kind.set_kind().is_some_and(|set| set.ordered());
            for value in field.entries("values") {
                let Some(value_alias) = alias_of(problems, &*value, "value", &mut seen) else {
                    continue;
                };
                if !holds_values {
                    problems.push(format!(
                        "the required field `{alias}` holds no value set, so it cannot require \
                         values"
                    ));
                    continue;
                }
                values.push(ValueReq {
                    alias: value_alias,
                    name: real_name(&*value),
                });
            }
        }
        read.fields.push(FieldReq {
            alias,
            name: real_name(&*field),
            kind,
            multi,
            values,
        });
    }
    for (key, list, named) in [
        ("users", &mut read.users, true),
        ("groups", &mut read.groups, false),
        ("projects", &mut read.projects, false),
        ("tags", &mut read.tags, false),
        ("searches", &mut read.searches, false),
    ] {
        for entry in source.entries(key) {
            let Some(alias) = alias_of(problems, &*entry, key.trim_end_matches('s'), &mut seen)
            else {
                continue;
            };
            let name_key = if named { "login" } else { "name" };
            let Some(name) = entry.string(name_key).map(|name| name.trim().to_owned()) else {
                problems.push(format!("a required {key} needs a `{name_key}`"));
                continue;
            };
            if name.is_empty() {
                problems.push(format!("a required {key} needs a non-empty `{name_key}`"));
                continue;
            }
            list.push(EntityReq { alias, name });
        }
    }
    for issue in source.entries("issues") {
        let Some(alias) = alias_of(problems, &*issue, "issue", &mut seen) else {
            continue;
        };
        match issue.integer("id") {
            Some(id) if id > 0 => read.issues.push(IssueReq { alias, id }),
            _ => problems.push("a required issue needs a whole positive `id`".to_owned()),
        }
    }
    for link in source.entries("links") {
        let Some(alias) = alias_of(problems, &*link, "link type", &mut seen) else {
            continue;
        };
        let Some(outward) = link.string("outward").map(|name| name.trim().to_owned()) else {
            problems.push("a required link type needs an `outward` name".to_owned());
            continue;
        };
        if outward.is_empty() {
            problems.push("a required link type needs a non-empty `outward` name".to_owned());
            continue;
        }
        let inward = link
            .string("inward")
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty());
        read.links.push(LinkReq {
            alias,
            outward,
            inward,
        });
    }
    // Tracking as a requirement (the plan's §12): a rule of the time domain stays inactive in
    // a project that does not track time. Nothing to name, so no alias.
    read.time_tracking = source.flag("timeTracking");
    read
}

/// Reads a declaration's data from the evaluated spec object. Every problem is collected, none
/// is fatal: the caller decides what a failing module means. Lines are not known here (the
/// object carries no positions); syntax and duplicate-declaration errors carry theirs.
pub fn read(kind: ModuleKind, spec: &dyn Spec) -> (Declaration, Vec<String>) {
    let mut problems = Vec::new();
    let title = match spec.string("title") {
        Some(title) => {
            let trimmed = title.trim().to_owned();
            if trimmed.is_empty() {
                problems.push("the `title` is empty".to_owned());
            }
            trimmed
        }
        None => {
            problems.push("the declaration needs a `title` string".to_owned());
            String::new()
        }
    };
    if matches!(
        kind,
        ModuleKind::OnChange | ModuleKind::OnSchedule | ModuleKind::Action
    ) && !spec.is_function("run")
    {
        problems.push("the declaration needs a `run(ctx)` function".to_owned());
    }
    if spec.has("guard") && !spec.is_function("guard") {
        problems.push("`guard` must be a function".to_owned());
    }
    let requirements = if matches!(
        kind,
        ModuleKind::OnChange | ModuleKind::OnSchedule | ModuleKind::Action
    ) {
        read_requirements(spec, &mut problems)
    } else {
        if spec.has("requirements") {
            problems.push(
                "only rules declare `requirements`: a machine's field and values are implied, \
                 and a helper declares nothing"
                    .to_owned(),
            );
        }
        Requirements::default()
    };
    match kind {
        ModuleKind::Helper => {
            problems.push("a helper module declares nothing".to_owned());
            (
                Declaration {
                    kind,
                    title,
                    command: None,
                    input: None,
                    cron: None,
                    on_remove: false,
                    quiet: false,
                    stamp_updated: false,
                    machine: None,
                    requirements,
                },
                problems,
            )
        }
        ModuleKind::OnChange => {
            let on_remove = option(spec, "onRemove", &mut problems);
            (
                Declaration {
                    kind,
                    title,
                    command: None,
                    input: None,
                    cron: None,
                    on_remove,
                    quiet: false,
                    stamp_updated: false,
                    machine: None,
                    requirements,
                },
                problems,
            )
        }
        ModuleKind::OnSchedule => {
            let cron = match spec.string_at(&["schedule", "cron"]) {
                Some(raw) => match check_cron(&raw) {
                    Ok(()) => Some(normalize_cron(&raw)),
                    Err(problem) => {
                        problems.push(problem);
                        None
                    }
                },
                None => {
                    problems.push("the declaration needs `schedule: { cron }`".to_owned());
                    None
                }
            };
            // The rule runs once per issue of the project the query lists (AUT-005): without
            // one it would be attached, enabled and never run.
            match (
                spec.has("query"),
                spec.string("query"),
                spec.is_function("query"),
            ) {
                (false, _, _) => problems.push(
                    "the declaration needs a `query`: the issues of the attached project the rule \
                     runs on"
                        .to_owned(),
                ),
                (true, None, false) => {
                    problems.push("`query` is a string or a function answering one".to_owned());
                }
                _ => {}
            }
            let quiet = option(spec, "quiet", &mut problems);
            let stamp_updated = option(spec, "stampUpdated", &mut problems);
            (
                Declaration {
                    kind,
                    title,
                    command: None,
                    input: None,
                    cron,
                    on_remove: false,
                    quiet,
                    stamp_updated,
                    machine: None,
                    requirements,
                },
                problems,
            )
        }
        ModuleKind::Action => {
            let command = match spec.string("command") {
                Some(word) => match check_command(&word) {
                    Ok(()) => Some(word.trim().to_owned()),
                    Err(problem) => {
                        problems.push(problem);
                        None
                    }
                },
                None => {
                    problems.push("the declaration needs a `command` word".to_owned());
                    None
                }
            };
            let input = spec.object("input").map(|input| {
                let kind = input.string("type").unwrap_or_else(|| {
                    problems.push("the `input` needs a `type`".to_owned());
                    String::new()
                });
                if !kind.is_empty() && !INPUT_TYPES.contains(&kind.as_str()) {
                    problems.push(format!(
                        "the input type is one of: {}",
                        INPUT_TYPES.join(", ")
                    ));
                }
                Input {
                    kind,
                    label: input.string("label"),
                }
            });
            (
                Declaration {
                    kind,
                    title,
                    command,
                    input,
                    cron: None,
                    on_remove: false,
                    quiet: false,
                    stamp_updated: false,
                    machine: None,
                    requirements,
                },
                problems,
            )
        }
        ModuleKind::StateMachine => {
            let machine = read_machine(spec, &mut problems);
            (
                Declaration {
                    kind,
                    title,
                    command: None,
                    input: None,
                    cron: None,
                    on_remove: false,
                    quiet: false,
                    stamp_updated: false,
                    machine: Some(machine),
                    requirements,
                },
                problems,
            )
        }
    }
}

/// A declared option that is true or false. Anything else is a problem and reads as false.
fn option(spec: &dyn Spec, key: &str, problems: &mut Vec<String>) -> bool {
    match spec.boolean(key) {
        Some(value) => value,
        None => {
            if spec.has(key) {
                problems.push(format!("`{key}` is true or false"));
            }
            false
        }
    }
}

/// Normalizes a cron expression for storage (§7.1): `?` means "no specific value" and becomes
/// `*`. Parseability is checked separately; the field semantics (day-of-week numbering) belong
/// to the scheduler of 2.3c-1.
pub fn normalize_cron(raw: &str) -> String {
    raw.trim().replace('?', "*")
}

fn check_cron(raw: &str) -> Result<(), String> {
    use std::str::FromStr;
    if cron::Schedule::from_str(&normalize_cron(raw)).is_err() {
        return Err(format!("the cron expression `{raw}` does not parse"));
    }
    Ok(())
}

/// A command word: lower-case letters, digits and hyphens, so command-dialog completion and the
/// instance-wide uniqueness check (AUT-014) compare plain strings.
fn check_command(word: &str) -> Result<(), String> {
    let word = word.trim();
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if word.is_empty() || !word.chars().all(allowed) || word.len() > 32 {
        return Err(
            "the `command` word is lower-case letters, digits and hyphens, at most 32 \
             characters"
                .to_owned(),
        );
    }
    Ok(())
}

fn read_machine(spec: &dyn Spec, problems: &mut Vec<String>) -> Machine {
    let field = match spec.string("field") {
        Some(field) => field.trim().to_owned(),
        None => {
            problems.push(
                "the machine needs the `field` it governs (a single-value state or enum field)"
                    .to_owned(),
            );
            String::new()
        }
    };
    let selector = spec.string("selector").map(|name| name.trim().to_owned());
    let mut states: Vec<State> = Vec::new();
    let mut initial: Option<String> = None;
    read_states(spec, "states", &mut states, &mut initial, problems);
    let mut transitions: Vec<Transition> = Vec::new();
    read_transitions(spec, "transitions", &states, &mut transitions, problems);
    let mut variants: Vec<Variant> = Vec::new();
    for (index, variant) in spec.entries("variants").into_iter().enumerate() {
        let picks = variant.string("for").unwrap_or_default();
        if picks.trim().is_empty() {
            problems.push(format!(
                "variant {index} needs the `for` selector value it answers to"
            ));
        } else if variants.iter().any(|other| other.picks == picks) {
            problems.push(format!(
                "two variants answer to the selector value `{picks}`"
            ));
        }
        let mut states: Vec<State> = Vec::new();
        let mut initial: Option<String> = None;
        read_states(
            variant.as_ref(),
            "states",
            &mut states,
            &mut initial,
            problems,
        );
        let mut transitions: Vec<Transition> = Vec::new();
        read_transitions(
            variant.as_ref(),
            "transitions",
            &states,
            &mut transitions,
            problems,
        );
        variants.push(Variant {
            picks,
            initial: initial.unwrap_or_default(),
            states,
            transitions,
        });
    }
    if selector.is_none() && !variants.is_empty() {
        problems
            .push("variants need the `selector` field whose value picks one of them".to_owned());
    }
    Machine {
        field,
        selector,
        initial: initial.unwrap_or_default(),
        states,
        transitions,
        variants,
    }
}

/// One machine's states (the default's or a variant's): names are unique, exactly one is
/// initial, and hooks are kept as flags the run-time calls resolve by name.
fn read_states(
    spec: &dyn Spec,
    key: &str,
    states: &mut Vec<State>,
    initial: &mut Option<String>,
    problems: &mut Vec<String>,
) {
    for (index, state) in spec.entries(key).into_iter().enumerate() {
        let name = state.string("name").unwrap_or_default();
        let flagged = state.flag("initial");
        if name.trim().is_empty() {
            problems.push(format!("state {index} needs a `name`"));
        } else if states.iter().any(|other| other.name == name) {
            problems.push(format!("the state `{name}` is declared twice"));
        } else if flagged {
            if initial.is_some() {
                problems.push(
                    "the machine has several `initial: true` states; exactly one is allowed"
                        .to_owned(),
                );
            }
            *initial = Some(name.clone());
        }
        states.push(State {
            name,
            terminal: state.flag("terminal"),
            enter: state.is_function("enter"),
            exit: state.is_function("exit"),
        });
    }
    if states.is_empty() {
        problems.push("the machine needs at least one state".to_owned());
    }
    if initial.is_none() {
        problems.push("the machine needs exactly one `initial: true` state".to_owned());
    }
}

/// One machine's transitions: names are unique, both ends are states of the same machine, a
/// terminal state starts none, and a delay parses as a period.
fn read_transitions(
    spec: &dyn Spec,
    key: &str,
    states: &[State],
    transitions: &mut Vec<Transition>,
    problems: &mut Vec<String>,
) {
    let known = |name: &str| states.iter().any(|state| state.name == name);
    let terminal = |name: &str| {
        states
            .iter()
            .any(|state| state.name == name && state.terminal)
    };
    for (index, transition) in spec.entries(key).into_iter().enumerate() {
        let name = transition.string("name").unwrap_or_default();
        if name.trim().is_empty() {
            problems.push(format!("transition {index} needs a `name`"));
        } else if transitions.iter().any(|other| other.name == name) {
            problems.push(format!("the transition `{name}` is declared twice"));
        }
        let from: Vec<String> = transition
            .strings("from")
            .into_iter()
            .filter(|source| {
                let ok = known(source);
                if !ok {
                    problems.push(format!(
                        "the transition `{name}` starts from `{source}`, which is not a state \
                         of this machine"
                    ));
                }
                ok
            })
            .collect();
        for source in &from {
            if terminal(source) {
                problems.push(format!(
                    "the transition `{name}` starts from `{source}`, which is terminal"
                ));
            }
        }
        let to = transition.string("to").unwrap_or_default();
        if !to.trim().is_empty() && !known(&to) {
            problems.push(format!(
                "the transition `{name}` ends at `{to}`, which is not a state of this machine"
            ));
        }
        let after = match transition.string("after") {
            None => None,
            Some(text) => match period_ms(&text) {
                Some(ms) => Some(ms),
                None => {
                    problems.push(format!(
                        "the transition `{name}` waits `after` a period (`2d12h`), not `{text}`"
                    ));
                    None
                }
            },
        };
        if after.is_some() && from.is_empty() {
            problems.push(format!(
                "the timed transition `{name}` needs a `from` state to wait in"
            ));
        }
        transitions.push(Transition {
            name,
            from,
            to,
            when: transition.is_function("when"),
            action: transition.is_function("run"),
            after,
        });
    }
}

/// A period of the shape `dates.period` reads (`2w4d3h15m`, any order, `s` too): whole units,
/// a day always 24 hours. `None` when the text is not one.
pub fn period_ms(text: &str) -> Option<u64> {
    let mut total: u64 = 0;
    let mut digits = String::new();
    let mut units = 0;
    for character in text.trim().chars() {
        if character.is_ascii_digit() {
            digits.push(character);
            continue;
        }
        let each = match character.to_ascii_lowercase() {
            'w' => 7 * 24 * 60 * 60 * 1000,
            'd' => 24 * 60 * 60 * 1000,
            'h' => 60 * 60 * 1000,
            'm' => 60 * 1000,
            's' => 1000,
            _ => return None,
        };
        let count: u64 = digits.parse().ok()?;
        digits.clear();
        total = total.checked_add(count.checked_mul(each)?)?;
        units += 1;
    }
    if !digits.is_empty() || units == 0 || total == 0 {
        return None;
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A spec over JSON, so the checks are testable without a runtime.
    struct Json(serde_json::Value);

    impl Spec for Json {
        fn string(&self, key: &str) -> Option<String> {
            self.0
                .get(key)
                .and_then(|value| value.as_str())
                .map(ToOwned::to_owned)
        }

        fn is_function(&self, key: &str) -> bool {
            self.0
                .get(key)
                .map(|value| value.as_str() == Some("<function>"))
                == Some(true)
        }

        fn has(&self, key: &str) -> bool {
            self.0.get(key).is_some()
        }

        fn flag(&self, key: &str) -> bool {
            self.0.get(key).and_then(|value| value.as_bool()) == Some(true)
        }

        fn boolean(&self, key: &str) -> Option<bool> {
            self.0.get(key).and_then(|value| value.as_bool())
        }

        fn strings(&self, key: &str) -> Vec<String> {
            match self.0.get(key) {
                Some(serde_json::Value::String(one)) => vec![one.clone()],
                Some(serde_json::Value::Array(many)) => many
                    .iter()
                    .filter_map(|value| value.as_str().map(ToOwned::to_owned))
                    .collect(),
                _ => Vec::new(),
            }
        }

        fn entries(&self, key: &str) -> Vec<Box<dyn Spec>> {
            match self.0.get(key) {
                Some(serde_json::Value::Array(items)) => items
                    .iter()
                    .map(|item| Box::new(Json(item.clone())) as Box<dyn Spec>)
                    .collect(),
                _ => Vec::new(),
            }
        }

        fn object(&self, key: &str) -> Option<Box<dyn Spec>> {
            self.0
                .get(key)
                .filter(|value| value.is_object())
                .map(|value| Box::new(Json(value.clone())) as Box<dyn Spec>)
        }

        fn integer(&self, key: &str) -> Option<i64> {
            self.0.get(key).and_then(|value| value.as_i64())
        }
    }

    fn machine_spec(states: serde_json::Value) -> Json {
        Json(json!({
            "title": "Machine",
            "field": "State",
            "states": states,
            "transitions": [{ "name": "start", "from": "open", "to": "done" }],
        }))
    }

    #[test]
    fn every_binding_carries_a_doc_string() {
        assert!(!BINDINGS.is_empty());
        let foreign = crate::foreign_name();
        for (name, doc) in BINDINGS {
            assert!(!name.is_empty(), "a binding without a name");
            assert!(
                doc.len() > 40,
                "the binding {name} needs a doc string the typings can generate from"
            );
            assert!(!doc.contains(foreign.as_str()), "our vocabulary is ours");
        }
    }

    #[test]
    fn the_shim_exports_exactly_the_documented_bindings() {
        let exported: Vec<&str> = SOURCE
            .lines()
            .filter_map(|line| line.strip_prefix("export function "))
            .map(|rest| rest.split('(').next().unwrap_or_default().trim())
            .collect();
        assert_eq!(
            exported,
            BINDINGS.iter().map(|(name, _)| *name).collect::<Vec<_>>()
        );
    }

    #[test]
    fn exactly_one_initial_state() {
        let (_, problems) = read(
            ModuleKind::StateMachine,
            &machine_spec(json!([{ "name": "open", "initial": true }, { "name": "done" }])),
        );
        assert!(problems.is_empty());
        let (_, problems) = read(
            ModuleKind::StateMachine,
            &machine_spec(
                json!([{ "name": "open", "initial": true }, { "name": "done", "initial": true }]),
            ),
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("exactly one"))
        );
        let (_, problems) = read(
            ModuleKind::StateMachine,
            &machine_spec(json!([{ "name": "open" }])),
        );
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("exactly one"))
        );
    }

    #[test]
    fn a_machine_declares_its_delays_variants_and_hooks() {
        // The Json spec speaks of a function as the marker string its impl reads.
        let spec = {
            let mut object = machine_spec(json!([
                { "name": "open", "initial": true, "enter": "<function>" },
                { "name": "done", "terminal": true },
            ]))
            .0;
            object["transitions"] = json!([
                { "name": "nag", "from": "open", "to": "open", "after": "2d4h",
                  "when": "<function>", "run": "<function>" },
            ]);
            object["selector"] = json!("Type");
            object["variants"] = json!([
                { "for": "Bug", "states": [{ "name": "fresh", "initial": true }],
                  "transitions": [] },
            ]);
            Json(object)
        };
        let (declaration, problems) = read(ModuleKind::StateMachine, &spec);
        assert!(problems.is_empty(), "{problems:?}");
        let machine = declaration.machine.unwrap();
        assert_eq!(machine.selector.as_deref(), Some("Type"));
        assert!(machine.states[0].enter);
        assert_eq!(
            machine.transitions[0].after,
            Some((2 * 24 + 4) * 60 * 60 * 1000)
        );
        assert!(machine.transitions[0].when);
        assert_eq!(machine.variants.len(), 1);
        assert_eq!(machine.variants[0].picks, "Bug");

        // A delay that is not a period, a variant without `for`, and one without the selector.
        let mut broken = spec;
        broken.0["transitions"][0]["after"] = json!("soon");
        broken.0["variants"] = json!([{ "states": [], "transitions": [] }]);
        broken.0.as_object_mut().unwrap().remove("selector");
        let (_, problems) = read(ModuleKind::StateMachine, &broken);
        assert!(
            problems.iter().any(|p| p.contains("period")),
            "{problems:?}"
        );
        assert!(problems.iter().any(|p| p.contains("`for`")), "{problems:?}");
        assert!(
            problems.iter().any(|p| p.contains("selector")),
            "{problems:?}"
        );
    }

    #[test]
    fn periods_read_as_dates_period_does() {
        assert_eq!(period_ms("2w4d3h15m"), Some(1_566_900_000));
        assert_eq!(period_ms("90s"), Some(90_000));
        assert_eq!(period_ms("1m30s"), Some(90_000));
        assert_eq!(period_ms(""), None);
        assert_eq!(period_ms("2x"), None);
        assert_eq!(period_ms("5"), None);
        assert_eq!(period_ms("0s"), None);
    }

    #[test]
    fn a_cron_expression_is_normalized_and_checked() {
        assert_eq!(normalize_cron("0 0 9 ? * MON-FRI"), "0 0 9 * * MON-FRI");
        let spec = Json(json!({
            "title": "Daily",
            "schedule": { "cron": "0 0 9 ? * *" },
            "query": "overdue",
            "run": "<function>",
        }));
        let (declaration, problems) = read(ModuleKind::OnSchedule, &spec);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(declaration.cron.as_deref(), Some("0 0 9 * * *"));
        // Neither option is on unless the rule says so.
        assert!(!declaration.quiet && !declaration.stamp_updated);
        let spec = Json(json!({
            "title": "Broken",
            "schedule": { "cron": "not a cron" },
            "query": "overdue",
            "run": "<function>",
        }));
        let (_, problems) = read(ModuleKind::OnSchedule, &spec);
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("does not parse"))
        );
    }

    #[test]
    fn an_on_change_rule_opts_into_removal_with_a_boolean() {
        let spec = Json(json!({
            "title": "Guards deletions",
            "onRemove": true,
            "run": "<function>",
        }));
        let (declaration, problems) = read(ModuleKind::OnChange, &spec);
        assert!(problems.is_empty());
        assert!(declaration.on_remove);
        let spec = Json(json!({
            "title": "Guards deletions",
            "onRemove": "yes",
            "run": "<function>",
        }));
        let (declaration, problems) = read(ModuleKind::OnChange, &spec);
        assert!(problems.iter().any(|problem| problem.contains("onRemove")));
        assert!(!declaration.on_remove);
    }

    #[test]
    fn a_scheduled_rule_needs_a_query_and_reads_its_options() {
        // Without a query the rule would never run: a problem, not a quiet nothing.
        let spec = Json(json!({
            "title": "Adrift",
            "schedule": { "cron": "0 0 9 * * *" },
            "run": "<function>",
        }));
        let (_, problems) = read(ModuleKind::OnSchedule, &spec);
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("needs a `query`")),
            "{problems:?}"
        );
        let spec = Json(json!({
            "title": "Adrift",
            "schedule": { "cron": "0 0 9 * * *" },
            "query": 42,
            "run": "<function>",
        }));
        let (_, problems) = read(ModuleKind::OnSchedule, &spec);
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("`query` is a string or a function")),
            "{problems:?}"
        );
        // A function answers the query once per run; an option is true or false.
        let spec = Json(json!({
            "title": "Sweeps",
            "schedule": { "cron": "0 0 9 * * *" },
            "query": "<function>",
            "run": "<function>",
            "quiet": true,
            "stampUpdated": "yes",
        }));
        let (declaration, problems) = read(ModuleKind::OnSchedule, &spec);
        assert_eq!(problems, vec!["`stampUpdated` is true or false".to_owned()]);
        assert!(declaration.quiet);
        assert!(!declaration.stamp_updated);
    }

    #[test]
    fn an_action_needs_a_word_and_a_known_input_type() {
        let spec = Json(json!({
            "title": "Verify",
            "command": "verify",
            "input": { "type": "enum-value", "label": "Value" },
            "run": "<function>",
        }));
        let (declaration, problems) = read(ModuleKind::Action, &spec);
        assert!(problems.is_empty());
        assert_eq!(declaration.command.as_deref(), Some("verify"));
        assert_eq!(
            declaration.input.as_ref().map(|input| input.kind.as_str()),
            Some("enum-value")
        );
        let spec = Json(json!({
            "title": "Odd",
            "command": "Do It",
            "input": { "type": "telepathy" },
            "run": "<function>",
        }));
        let (_, problems) = read(ModuleKind::Action, &spec);
        assert!(problems.iter().any(|problem| problem.contains("command")));
        assert!(
            problems
                .iter()
                .any(|problem| problem.contains("input type"))
        );
    }

    #[test]
    fn time_tracking_is_a_requirement_of_its_own() {
        let spec = Json(json!({
            "title": "Logs the time",
            "run": "<function>",
            "requirements": { "timeTracking": true },
        }));
        let (declared, _) = read(ModuleKind::OnChange, &spec);
        assert!(declared.requirements.time_tracking);
        assert!(!declared.requirements.is_empty());
        let spec = Json(json!({ "title": "Watches", "run": "<function>" }));
        let (declared, _) = read(ModuleKind::OnChange, &spec);
        assert!(!declared.requirements.time_tracking);
        assert!(declared.requirements.is_empty());
    }

    #[test]
    fn requirements_are_read_and_checked() {
        let spec = Json(json!({
            "title": "Watches",
            "run": "<function>",
            "requirements": {
                "fields": [
                    { "alias": "stage", "name": "Stage", "kind": "state", "multi": false,
                      "values": [{ "alias": "done", "name": "Done" }] },
                ],
                "users": [{ "alias": "owner", "login": "jane" }],
                "issues": [{ "alias": "epic", "id": 42 }],
                "links": [{ "alias": "depends", "outward": "depends on", "inward": "blocks" }],
            },
        }));
        let (declaration, problems) = read(ModuleKind::OnChange, &spec);
        assert!(problems.is_empty(), "{problems:?}");
        let requirements = &declaration.requirements;
        assert_eq!(requirements.fields.len(), 1);
        let field = &requirements.fields[0];
        assert_eq!(field.alias, "stage");
        assert_eq!(field.name.as_deref(), Some("Stage"));
        assert_eq!(field.kind, FieldKind::State);
        assert!(!field.multi);
        assert_eq!(field.values[0].alias, "done");
        assert_eq!(requirements.users[0].name, "jane");
        assert_eq!(requirements.issues[0].id, 42);
        assert_eq!(requirements.links[0].inward.as_deref(), Some("blocks"));

        // The problems: an unknown kind, a duplicate alias, a value on a set-less kind, a
        // missing login and a broken issue id all collect, none is fatal.
        let broken = Json(json!({
            "title": "Broken",
            "run": "<function>",
            "requirements": {
                "fields": [
                    { "alias": "stage", "kind": "urgency", "values": [{ "alias": "now" }] },
                    { "alias": "stage", "kind": "string" },
                    { "alias": "spare", "kind": "integer", "values": [{ "alias": "five" }] },
                ],
                "users": [{ "alias": "owner" }],
                "issues": [{ "alias": "epic", "id": "forty-two" }],
            },
        }));
        let (_, problems) = read(ModuleKind::OnChange, &broken);
        let joined = problems.join(" | ");
        for needle in [
            "kind",
            "twice",
            "cannot require values",
            "needs a `login`",
            "whole positive `id`",
        ] {
            assert!(
                joined.contains(needle),
                "the problem {needle:?} is said: {joined}"
            );
        }
    }
}
