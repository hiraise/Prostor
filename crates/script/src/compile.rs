//! Compiling a package (§4, AUT-014): the whole rule set is one snapshot. Every module is
//! stripped, the import graph is checked (cycles, missing targets, refused specifiers), each
//! module is evaluated once in dependency order inside one capped runtime, and its declaration
//! is read and checked. Problems name the module and, where the runtime could tell, the line of
//! the author's text. A clean compile is the snapshot the engine of 2.3a-3 runs; a failing one
//! is what blocks activation (the service's decision, not this crate's).

use std::collections::BTreeMap;

use prostor_domain::automation::ModuleKind;
use rquickjs::{Module, Value};

use crate::Line;
use crate::declare::{self, Declaration};
use crate::host::Host;
use crate::imports::{self, Import};
use crate::limits::Limits;
use crate::runtime::{self, Stopped};

/// One module of a package as it is stored: its name, its kind and its effective text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceModule {
    pub name: String,
    pub kind: ModuleKind,
    pub text: String,
}

/// A rule set's modules as one compilable unit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Package {
    pub modules: Vec<SourceModule>,
}

/// A validation problem (AUT-014): the module, the line where the runtime could tell, and the
/// message the editor and the admin list show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub module: String,
    pub line: Option<Line>,
    pub message: String,
}

/// A clean compile: the stripped texts the engine loads, keyed by module name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Compiled {
    pub sources: BTreeMap<String, String>,
}

/// What [`compile`] found: the snapshot when every module is clean, every problem either way,
/// and the declarations read along the way — even of a set with problems, so the instance-wide
/// command-word check (AUT-014) still sees what a broken set declares. `compiled` is `None`
/// while any problem stands — that is what "errors block activation" means.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub compiled: Option<Compiled>,
    pub declarations: BTreeMap<String, Declaration>,
    pub problems: Vec<Problem>,
    /// Modules whose failure carried nothing at all: QuickJS's answer when an allocation
    /// crosses the memory limit. The compile loop rewords them from the measured bytes once
    /// the context is closed; the field is empty by the time `compile` returns.
    pub hungry: Vec<String>,
}

impl Outcome {
    pub fn is_clean(&self) -> bool {
        self.problems.is_empty()
    }
}

/// Compiles the package: strip, check the graph, evaluate, read the declarations. Console lines
/// go through the host as they happen; a limit or a crash of one module is a problem of that
/// module, the rest still compiles.
pub fn compile(host: std::rc::Rc<dyn Host>, package: &Package, limits: Limits) -> Outcome {
    let mut outcome = Outcome::default();
    let mut stripped: BTreeMap<String, (ModuleKind, String)> = BTreeMap::new();
    let mut broken: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut seen = std::collections::BTreeSet::new();

    for module in &package.modules {
        if !seen.insert(module.name.as_str()) {
            outcome.problems.push(Problem {
                module: module.name.clone(),
                line: None,
                message: "two modules of this set share the name".to_owned(),
            });
            broken.insert(module.name.clone());
            continue;
        }
        let result = crate::strip::strip(&module.text);
        let mut module_broken = false;
        for (line, message) in result.problems {
            outcome.problems.push(Problem {
                module: module.name.clone(),
                line: Some(line),
                message,
            });
            module_broken = true;
        }
        if module_broken {
            broken.insert(module.name.clone());
        }
        stripped.insert(module.name.clone(), (module.kind, result.text));
    }

    // The import graph: edges between package modules (prostor names are leaves).
    let mut edges: BTreeMap<String, Vec<Import>> = BTreeMap::new();
    for (name, (_kind, text)) in &stripped {
        let (found, mut scan_problems) = imports::scan(text);
        for (line, message) in scan_problems.drain(..) {
            outcome.problems.push(Problem {
                module: name.clone(),
                line: Some(line),
                message,
            });
            broken.insert(name.clone());
        }
        let mut resolved: Vec<Import> = Vec::new();
        for import in found {
            match imports::resolve(&import.specifier) {
                imports::Target::Package(target) => {
                    if !stripped.contains_key(&target) {
                        outcome.problems.push(Problem {
                            module: name.clone(),
                            line: Some(import.line),
                            message: format!(
                                "no module '{}' in this set (imported as '{}')",
                                target, import.specifier
                            ),
                        });
                        broken.insert(name.clone());
                    }
                    resolved.push(Import {
                        specifier: target,
                        line: import.line,
                    });
                }
                imports::Target::ScriptApi => {}
                imports::Target::Invalid(reason) => {
                    outcome.problems.push(Problem {
                        module: name.clone(),
                        line: Some(import.line),
                        message: reason.to_owned(),
                    });
                    if !broken.iter().any(|broken| broken == name) {
                        broken.insert(name.clone());
                    }
                }
            }
        }
        edges.insert(name.clone(), resolved);
    }

    if let Some(cycle) = find_cycle(&edges) {
        // One problem naming the ring is enough; every module of it is broken.
        let first = cycle.first().cloned().unwrap_or_default();
        let line = edges.get(&first).and_then(|imports| {
            imports
                .iter()
                .find(|import| cycle.contains(&import.specifier))
                .map(|import| import.line)
        });
        outcome.problems.push(Problem {
            module: first,
            line,
            message: format!("imports form a cycle: {}", cycle.join(" → ")),
        });
        for name in &cycle {
            broken.insert(name.clone());
        }
    }

    // Evaluate in dependency order, every module exactly once: a helper's top-level code runs
    // at its own evaluation, so console lines and the one-declaration registry attribute to the
    // module that owns them.
    let order = topological(&stripped, &edges);
    let sources: BTreeMap<String, String> = stripped
        .iter()
        .map(|(name, (_kind, text))| (name.clone(), text.clone()))
        .collect();
    let (runtime, context, bridge, stopped) = match runtime::build(host, &sources, &limits) {
        Ok(built) => built,
        Err(error) => {
            outcome.problems.push(Problem {
                module: package
                    .modules
                    .first()
                    .map(|module| module.name.clone())
                    .unwrap_or_default(),
                line: None,
                message: format!("the runtime could not start: {error:?}"),
            });
            return outcome;
        }
    };
    let runtime = std::rc::Rc::new(runtime);
    let mut declarations: BTreeMap<String, Declaration> = BTreeMap::new();
    let _ = context.with(|ctx| {
        for name in &order {
            let (kind, text) = &stripped[name];
            if broken.contains(name) {
                continue;
            }
            *bridge.current.borrow_mut() = name.clone();
            let module = match Module::declare(ctx.clone(), name.as_str(), text.as_str()) {
                Ok(module) => module,
                Err(_) => {
                    record_failure(&ctx, &stopped, &mut outcome, name);
                    continue;
                }
            };
            let (evaluated, promise) = match module.eval() {
                Ok(evaluated) => evaluated,
                Err(_) => {
                    record_failure(&ctx, &stopped, &mut outcome, name);
                    continue;
                }
            };
            // A throw in the module's body lands in its evaluation promise: `result` rethrows
            // the rejection as a pending exception, which is read like any other failure.
            if matches!(promise.state(), rquickjs::promise::PromiseState::Rejected) {
                let _ = promise.result::<Value<'_>>();
                record_failure(&ctx, &stopped, &mut outcome, name);
                continue;
            }
            let declared_kind = bridge.declared.borrow().get(name).copied();
            match (kind, declared_kind) {
                (stored, Some(declared)) if stored != &declared => {
                    outcome.problems.push(Problem {
                        module: name.clone(),
                        line: None,
                        message: format!(
                            "the module is saved as {} but declares {}",
                            stored.key(),
                            declared.key()
                        ),
                    });
                }
                _ => {}
            }
            if declared_kind.is_none() && kind != &ModuleKind::Helper {
                outcome.problems.push(Problem {
                    module: name.clone(),
                    line: None,
                    message: format!(
                        "the module must export its one {} declaration as the default export",
                        kind.key()
                    ),
                });
                continue;
            }
            if let Some(spec) = runtime::default_export(&evaluated) {
                if let Some(declared) = declared_kind {
                    let spec = runtime::ObjectSpec(spec);
                    let (declaration, mut problems) = declare::read(declared, &spec);
                    for message in problems.drain(..) {
                        outcome.problems.push(Problem {
                            module: name.clone(),
                            line: None,
                            message,
                        });
                    }
                    declarations.insert(name.clone(), declaration);
                }
            } else if kind != &ModuleKind::Helper {
                outcome.problems.push(Problem {
                    module: name.clone(),
                    line: None,
                    message: format!(
                        "the module must export its one {} declaration as the default export",
                        kind.key()
                    ),
                });
            }
        }
        Ok::<(), rquickjs::Error>(())
    });

    // Outside the context the runtime can be measured again: a failure with no reason at all
    // is the memory limit's signature.
    if !outcome.hungry.is_empty()
        && runtime.memory_usage().malloc_size >= (limits.memory.saturating_mul(9) / 10) as i64
    {
        for problem in &mut outcome.problems {
            if outcome.hungry.contains(&problem.module) {
                problem.message = Stopped::Memory.message().to_owned();
            }
        }
    }
    outcome.hungry.clear();
    outcome.declarations = declarations;
    if outcome.problems.is_empty() {
        outcome.compiled = Some(Compiled { sources });
    }
    outcome
}

/// One failed declaration or evaluation: the exception's message and line, or the limit's
/// wording when a limit fired. A rejection that carries nothing is QuickJS's answer to an
/// allocation over the limit; the caller words those from the measured bytes once the context
/// is closed (a live context holds the runtime).
fn record_failure(
    ctx: &rquickjs::Ctx<'_>,
    stopped: &std::rc::Rc<std::cell::RefCell<Option<Stopped>>>,
    outcome: &mut Outcome,
    module: &str,
) {
    let failure = runtime::exception(ctx, module);
    let message = match *stopped.borrow() {
        Some(stopped) => stopped.message().to_owned(),
        None if failure.message.to_lowercase().contains("memory") => {
            Stopped::Memory.message().to_owned()
        }
        None if failure.message.to_lowercase().contains("stack") => {
            Stopped::Stack.message().to_owned()
        }
        None => failure.message,
    };
    outcome.problems.push(Problem {
        module: module.to_owned(),
        line: failure.line,
        message,
    });
    if failure.bare {
        outcome.hungry.push(module.to_owned());
    }
}

/// A cycle in the package's import graph, if one exists, as the ring of module names.
fn find_cycle(edges: &BTreeMap<String, Vec<Import>>) -> Option<Vec<String>> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Visiting,
        Done,
    }
    let mut marks: BTreeMap<String, Mark> = BTreeMap::new();
    let mut stack: Vec<String> = Vec::new();

    fn walk(
        name: &str,
        edges: &BTreeMap<String, Vec<Import>>,
        marks: &mut BTreeMap<String, Mark>,
        stack: &mut Vec<String>,
    ) -> Option<Vec<String>> {
        match marks.get(name) {
            Some(Mark::Done) => return None,
            Some(Mark::Visiting) => {
                let start = stack.iter().position(|seen| seen == name)?;
                return Some(stack[start..].to_vec());
            }
            None => {}
        }
        marks.insert(name.to_owned(), Mark::Visiting);
        stack.push(name.to_owned());
        if let Some(imports) = edges.get(name) {
            for import in imports {
                if let Some(cycle) = walk(&import.specifier, edges, marks, stack) {
                    return Some(cycle);
                }
            }
        }
        stack.pop();
        marks.insert(name.to_owned(), Mark::Done);
        None
    }

    for name in edges.keys() {
        if let Some(cycle) = walk(name, edges, &mut marks, &mut stack) {
            return Some(cycle);
        }
    }
    None
}

/// Dependency order, stable by the package's own order (Kahn's algorithm over the graph; the
/// names not reachable as importers keep their position). Cycles, already reported, all land at
/// the end instead of looping.
fn topological(
    stripped: &BTreeMap<String, (ModuleKind, String)>,
    edges: &BTreeMap<String, Vec<Import>>,
) -> Vec<String> {
    let mut pending: BTreeMap<String, u32> = stripped
        .keys()
        .map(|name| {
            let incoming = edges
                .values()
                .filter_map(|imports| {
                    imports
                        .iter()
                        .any(|import| &import.specifier == name)
                        .then_some(1)
                })
                .sum();
            (name.clone(), incoming)
        })
        .collect();
    let mut order: Vec<String> = Vec::with_capacity(stripped.len());
    while !pending.is_empty() {
        let ready: Vec<String> = pending
            .iter()
            .filter(|(_, incoming)| **incoming == 0)
            .map(|(name, _)| name.clone())
            .collect();
        if ready.is_empty() {
            // Only the cycle is left; append it in name order and stop.
            order.extend(pending.keys().cloned());
            break;
        }
        for name in &ready {
            pending.remove(name);
            order.push(name.clone());
        }
        for name in &ready {
            if let Some(imports) = edges.get(name) {
                for import in imports {
                    if let Some(incoming) = pending.get_mut(&import.specifier) {
                        *incoming = incoming.saturating_sub(1);
                    }
                }
            }
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Level;
    use std::cell::RefCell;

    /// A host with a pinned clock whose console lines are kept.
    struct Capture {
        lines: RefCell<Vec<(String, Level, String)>>,
    }

    impl Host for Capture {
        fn now_ms(&self) -> i64 {
            1_800_000_000_000
        }

        fn random(&self) -> f64 {
            0.5
        }

        fn log(&self, module: &str, level: Level, message: &str) {
            self.lines
                .borrow_mut()
                .push((module.to_owned(), level, message.to_owned()));
        }
    }

    fn compile(
        modules: &[(&str, ModuleKind, &str)],
        limits: Limits,
    ) -> (Outcome, std::rc::Rc<Capture>) {
        let host = std::rc::Rc::new(Capture {
            lines: RefCell::new(Vec::new()),
        });
        let package = Package {
            modules: modules
                .iter()
                .map(|(name, kind, text)| SourceModule {
                    name: (*name).to_owned(),
                    kind: *kind,
                    text: (*text).to_owned(),
                })
                .collect(),
        };
        let outcome = super::compile(host.clone(), &package, limits);
        (outcome, host)
    }

    fn problem_texts(outcome: &Outcome) -> Vec<String> {
        outcome
            .problems
            .iter()
            .map(|problem| problem.message.clone())
            .collect()
    }

    const RULE: &str = "import { onChange } from 'prostor';
export default onChange({
  title: 'Watches everything',
  guard(ctx) { return true; },
  run(ctx) { console.log('seen', ctx); },
});
";

    #[test]
    fn a_clean_rule_compiles_with_its_declaration() {
        let (outcome, _) = compile(&[("watch", ModuleKind::OnChange, RULE)], Limits::default());
        assert!(outcome.is_clean(), "{:?}", problem_texts(&outcome));
        let Some(declaration) = outcome.declarations.get("watch") else {
            panic!("the declaration was read: {:?}", problem_texts(&outcome));
        };
        assert_eq!(declaration.title, "Watches everything");
    }

    #[test]
    fn helpers_import_by_relative_name() {
        let helper = "export const words = ['draft', 'note'];\nexport function joined() { return words.join(','); }\n";
        let rule = "import { joined } from './words';
import { onChange } from 'prostor';
export default onChange({ title: 'Uses the helper', run(ctx) { joined(); } });
";
        let (outcome, _) = compile(
            &[
                ("words", ModuleKind::Helper, helper),
                ("uses-words", ModuleKind::OnChange, rule),
            ],
            Limits::default(),
        );
        assert!(outcome.is_clean(), "{:?}", problem_texts(&outcome));
        let broken = "import { gone } from './nope';
import { onChange } from 'prostor';
export default onChange({ title: 'Missing', run(ctx) { gone(); } });
";
        let (outcome, _) = compile(
            &[("misses", ModuleKind::OnChange, broken)],
            Limits::default(),
        );
        assert!(
            outcome
                .problems
                .iter()
                .any(|problem| problem.message.contains("no module 'nope'"))
        );
    }

    #[test]
    fn a_helper_save_is_what_its_importers_compile_against() {
        // Saving a helper recompiles the set as one snapshot (AUT-013): the importer does not
        // need saving of its own to see the helper's new text.
        let broken_helper = "export function joined( { return 'x'; }\n";
        let rule = "import { joined } from './words';
import { onChange } from 'prostor';
export default onChange({ title: 'Uses the helper', run(ctx) { joined(); } });
";
        let (outcome, _) = compile(
            &[
                ("words", ModuleKind::Helper, broken_helper),
                ("uses-words", ModuleKind::OnChange, rule),
            ],
            Limits::default(),
        );
        assert!(
            outcome
                .problems
                .iter()
                .any(|problem| problem.module == "words")
        );
        let fixed_helper = "export function joined() { return 'x'; }\n";
        let (outcome, _) = compile(
            &[
                ("words", ModuleKind::Helper, fixed_helper),
                ("uses-words", ModuleKind::OnChange, rule),
            ],
            Limits::default(),
        );
        assert!(outcome.is_clean(), "{:?}", problem_texts(&outcome));
    }

    #[test]
    fn one_rule_per_module() {
        let twice = "import { onChange, action } from 'prostor';
const one = onChange({ title: 'First', run(ctx) {} });
export default action({ title: 'Second', command: 'second', run(ctx) {} });
";
        let (outcome, _) = compile(&[("two", ModuleKind::Action, twice)], Limits::default());
        assert!(
            outcome
                .problems
                .iter()
                .any(|problem| problem.message.contains("exactly one")),
            "{:?}",
            problem_texts(&outcome)
        );
        assert!(outcome.compiled.is_none());
    }

    #[test]
    fn the_memory_limit_fires() {
        let hungry = "import { onChange } from 'prostor';
const pile = [];
while (pile.length < 100000) pile.push('x'.repeat(1024));
export default onChange({ title: 'Hungry', run(ctx) {} });
";
        let (outcome, _) = compile(
            &[("hungry", ModuleKind::OnChange, hungry)],
            Limits {
                memory: 8 * 1024 * 1024,
                ..Limits::default()
            },
        );
        assert!(
            outcome
                .problems
                .iter()
                .any(|problem| problem.message.contains("memory limit")),
            "{:?}",
            problem_texts(&outcome)
        );
    }

    #[test]
    fn the_wall_clock_limit_fires() {
        let endless = "import { onChange } from 'prostor';
while (true) {}
export default onChange({ title: 'Endless', run(ctx) {} });
";
        let (outcome, _) = compile(
            &[("endless", ModuleKind::OnChange, endless)],
            Limits::default().with_execution(std::time::Duration::from_millis(100)),
        );
        assert!(
            outcome
                .problems
                .iter()
                .any(|problem| problem.message.contains("wall-clock limit")),
            "{:?}",
            problem_texts(&outcome)
        );
    }

    #[test]
    fn console_lines_are_captured_per_module() {
        let noisy_helper = "console.warn('helper boots');\nexport const one = 1;\n";
        let rule = "import { one } from './noisy';
import { onChange } from 'prostor';
console.log('rule boots');
console.error(new Error('boom').message);
export default onChange({ title: 'Noisy', run(ctx) {} });
";
        let (outcome, host) = compile(
            &[
                ("noisy", ModuleKind::Helper, noisy_helper),
                ("noisy-rule", ModuleKind::OnChange, rule),
            ],
            Limits::default(),
        );
        assert!(outcome.is_clean(), "{:?}", problem_texts(&outcome));
        let lines = host.lines.borrow();
        let recorded: Vec<(String, String)> = lines
            .iter()
            .map(|(module, level, message)| (module.clone(), format!("{:?} {}", level, message)))
            .collect();
        assert!(
            recorded.iter().any(|(module, line)| module == "noisy"
                && line.contains("Warn")
                && line.contains("helper boots")),
            "{recorded:?}"
        );
        assert!(
            recorded.iter().any(|(module, line)| module == "noisy-rule"
                && line.contains("Log")
                && line.contains("rule boots")),
            "{recorded:?}"
        );
        assert!(
            recorded.iter().any(|(module, line)| module == "noisy-rule"
                && line.contains("Error")
                && line.contains("boom")),
            "{recorded:?}"
        );
    }

    #[test]
    fn a_syntax_error_carries_its_line_and_blocks_the_compile() {
        let broken = "import { onChange } from 'prostor';\nexport default onChange({\n  title: 'Broken',,\n  run(ctx) {},\n});\n";
        let (outcome, _) = compile(
            &[("broken", ModuleKind::OnChange, broken)],
            Limits::default(),
        );
        assert!(outcome.compiled.is_none());
        let Some(problem) = outcome
            .problems
            .iter()
            .find(|problem| problem.module == "broken")
        else {
            panic!(
                "the broken module has a problem: {:?}",
                problem_texts(&outcome)
            );
        };
        assert!(problem.line.is_some(), "{:?}", problem_texts(&outcome));
    }

    #[test]
    fn types_are_stripped_and_lines_survive() {
        let typed = "import { onChange } from 'prostor';
type Ctx = { issue: { summary: string } };
const title: string = 'Typed';
export default onChange({
  title,
  run(ctx: Ctx) { console.log(ctx.issue.summary); },
});
";
        let (outcome, _) = compile(&[("typed", ModuleKind::OnChange, typed)], Limits::default());
        assert!(outcome.is_clean(), "{:?}", problem_texts(&outcome));
    }

    #[test]
    fn an_enum_is_refused() {
        let with_enum = "import { onChange } from 'prostor';
enum Kind { A, B }
export default onChange({ title: 'Enum', run(ctx) {} });
";
        let (outcome, _) = compile(
            &[("enum", ModuleKind::OnChange, with_enum)],
            Limits::default(),
        );
        assert!(
            outcome
                .problems
                .iter()
                .any(|problem| problem.message.contains("erasableSyntaxOnly"))
        );
    }

    #[test]
    fn imports_may_not_leave_the_package() {
        let escape = "import { readFileSync } from 'node:fs';\nimport { onChange } from 'prostor';\nexport default onChange({ title: 'Escape', run(ctx) { readFileSync; } });\n";
        let (outcome, _) = compile(
            &[("escape", ModuleKind::OnChange, escape)],
            Limits::default(),
        );
        assert!(
            outcome
                .problems
                .iter()
                .any(|problem| problem.message.contains("relative"))
        );
    }

    #[test]
    fn an_import_cycle_is_rejected() {
        let one =
            "import { two } from './two';\nexport const one = 1;\nexport const uses = () => two;\n";
        let two =
            "import { one } from './one';\nexport const two = 2;\nexport const uses = () => one;\n";
        let (outcome, _) = compile(
            &[
                ("one", ModuleKind::Helper, one),
                ("two", ModuleKind::Helper, two),
            ],
            Limits::default(),
        );
        assert!(
            outcome
                .problems
                .iter()
                .any(|problem| problem.message.contains("cycle"))
        );
    }

    #[test]
    fn the_declared_kind_must_match_the_saved_kind() {
        let mismatch = "import { action } from 'prostor';\nexport default action({ title: 'Is an action', command: 'go', run(ctx) {} });\n";
        let (outcome, _) = compile(
            &[("mismatch", ModuleKind::OnChange, mismatch)],
            Limits::default(),
        );
        assert!(outcome.problems.iter().any(|problem| {
            problem
                .message
                .contains("saved as on-change but declares action")
        }));
    }

    #[test]
    fn a_scheduled_rule_normalizes_its_cron() {
        let scheduled = "import { onSchedule } from 'prostor';\nexport default onSchedule({\n  title: 'Every morning',\n  schedule: { cron: '0 0 9 ? * MON-FRI' },\n  query: 'overdue',\n  run(ctx) {},\n});\n";
        let (outcome, _) = compile(
            &[("morning", ModuleKind::OnSchedule, scheduled)],
            Limits::default(),
        );
        assert!(outcome.is_clean(), "{:?}", problem_texts(&outcome));
        let broken = "import { onSchedule } from 'prostor';\nexport default onSchedule({\n  title: 'Never',\n  schedule: { cron: 'when the mood strikes' },\n  query: 'overdue',\n  run(ctx) {},\n});\n";
        let (outcome, _) = compile(
            &[("never", ModuleKind::OnSchedule, broken)],
            Limits::default(),
        );
        assert!(
            outcome
                .problems
                .iter()
                .any(|problem| problem.message.contains("does not parse"))
        );
    }

    #[test]
    fn a_machine_declares_its_states() {
        let machine = "import { stateMachine } from 'prostor';
export default stateMachine({
  title: 'Lifecycle',
  field: 'State',
  states: [{ name: 'open', initial: true }, { name: 'done', terminal: true }],
  transitions: [{ name: 'resolve', from: 'open', to: 'done' }],
});
";
        let (outcome, _) = compile(
            &[("lifecycle", ModuleKind::StateMachine, machine)],
            Limits::default(),
        );
        assert!(outcome.is_clean(), "{:?}", problem_texts(&outcome));
        let broken = machine.replace("{ name: 'open', initial: true }", "{ name: 'open' }");
        let (outcome, _) = compile(
            &[("lifecycle", ModuleKind::StateMachine, &broken)],
            Limits::default(),
        );
        assert!(
            outcome
                .problems
                .iter()
                .any(|problem| problem.message.contains("exactly one"))
        );
    }

    #[test]
    fn the_date_and_randomness_come_from_the_host() {
        let deterministic = "import { onChange } from 'prostor';
const stamp = Date.now();
const roll = Math.random();
console.log(stamp, roll);
export default onChange({ title: 'Deterministic', run(ctx) {} });
";
        let (outcome, host) = compile(
            &[("clock", ModuleKind::OnChange, deterministic)],
            Limits::default(),
        );
        assert!(outcome.is_clean(), "{:?}", problem_texts(&outcome));
        let lines = host.lines.borrow();
        assert!(
            lines
                .iter()
                .any(|(_, _, message)| message.contains("1800000000000 0.5")),
            "{:?}",
            lines
        );
    }

    #[test]
    fn a_helper_module_with_a_declaration_is_rejected() {
        let not_a_helper = "import { onChange } from 'prostor';\nexport default onChange({ title: 'Not a helper', run(ctx) {} });\n";
        let (outcome, _) = compile(
            &[("not-a-helper", ModuleKind::Helper, not_a_helper)],
            Limits::default(),
        );
        assert!(
            outcome
                .problems
                .iter()
                .any(|problem| problem.message.contains("helper"))
        );
    }
}
