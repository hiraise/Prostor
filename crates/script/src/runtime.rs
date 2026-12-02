//! One runtime per compilation or execution (§4): memory- and stack-capped, interrupted on the
//! wall clock, no filesystem, no network, no ambient clock or randomness — `Date.now` and
//! `Math.random` answer through the host, and `console` lines are captured (AUT-115), never
//! printed. Modules resolve through the package's own loader: relative names inside the package,
//! `prostor` names to the script API.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{Context, Ctx, Error, Function, Module, Object, Runtime, Value};

use crate::Limits;
use crate::declare;
use crate::host::{Host, Level};
use crate::imports::{self, Target};

/// The bridge the compile loop shares with the runtime's native functions.
pub(crate) type BridgeHandle = Rc<Bridge>;

/// Whether a limit already fired: set by the interrupt handler, read when wording a failure.
pub(crate) type Watch = Rc<RefCell<Option<Stopped>>>;

/// What a run ended with when it crossed a limit: the compile loop words the problem from this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    Time,
    Memory,
    Stack,
}

impl Stopped {
    pub fn message(self) -> &'static str {
        match self {
            Stopped::Time => "the run crossed the wall-clock limit",
            Stopped::Memory => "the run crossed the memory limit",
            Stopped::Stack => "the run crossed the stack limit",
        }
    }
}

/// The shared state of one runtime: which module's top-level code is running (console lines and
/// declarations attribute to it) and what each module has declared.
pub(crate) struct Bridge {
    pub current: RefCell<String>,
    pub declared: RefCell<BTreeMap<String, prostor_domain::automation::ModuleKind>>,
}

impl Bridge {
    fn new() -> Self {
        Self {
            current: RefCell::new(String::new()),
            declared: RefCell::new(BTreeMap::new()),
        }
    }
}

/// Builds the runtime and context with the limits, the host-backed globals and the package
/// loader. Everything QuickJS sees of the world is here.
pub(crate) fn build(
    host: Rc<dyn Host>,
    sources: &BTreeMap<String, String>,
    limits: &Limits,
) -> Result<(Runtime, Context, BridgeHandle, Watch), Error> {
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(limits.memory);
    runtime.set_max_stack_size(limits.stack);
    let stopped = Rc::new(RefCell::new(None));
    let deadline = Instant::now() + limits.execution;
    let interrupt = {
        let stopped = Rc::clone(&stopped);
        move || {
            if Instant::now() >= deadline {
                *stopped.borrow_mut() = Some(Stopped::Time);
                true
            } else {
                false
            }
        }
    };
    runtime.set_interrupt_handler(Some(Box::new(interrupt)));
    runtime.set_loader(PackageResolver, PackageLoader::new(sources));

    let context = Context::full(&runtime)?;
    let bridge = Rc::new(Bridge::new());
    context.with(|ctx| {
        install_globals(&ctx, &host, &bridge)?;
        Ok::<(), Error>(())
    })?;
    Ok((runtime, context, bridge, stopped))
}

/// The globals the runtime adds to plain QuickJS: the captured console, the host clock and
/// randomness, and the declare bridge the `prostor` module calls.
fn install_globals<'js>(
    ctx: &Ctx<'js>,
    host: &Rc<dyn Host>,
    bridge: &Rc<Bridge>,
) -> Result<(), Error> {
    let declare_host = Rc::clone(bridge);
    let declare = Function::new(
        ctx.clone(),
        move |kind: String, _spec: Object| -> Result<bool, Error> {
            let module = declare_host.current.borrow().clone();
            let Some(parsed) = prostor_domain::automation::ModuleKind::parse(&kind) else {
                return Err(Error::Unknown);
            };
            let mut declared = declare_host.declared.borrow_mut();
            if declared.contains_key(&module) {
                // False is the shim's cue to throw — its Error carries the author's line.
                return Ok(false);
            }
            declared.insert(module, parsed);
            Ok(true)
        },
    );
    let console_bridge = Rc::clone(bridge);
    let console_host = Rc::clone(host);
    let console = Function::new(ctx.clone(), move |level: String, message: String| {
        let module = console_bridge.current.borrow().clone();
        let level = match level.as_str() {
            "info" => Level::Info,
            "warn" => Level::Warn,
            "error" => Level::Error,
            _ => Level::Log,
        };
        console_host.log(&module, level, &message);
    });
    let clock_host = Rc::clone(host);
    let now = Function::new(ctx.clone(), move || clock_host.now_ms() as f64);
    let random_host = Rc::clone(host);
    let random = Function::new(ctx.clone(), move || random_host.random());
    // The date domain's single crossing: `prostor/dates` calls this with an operation name and
    // a JSON value, and answers JSON text back. It exists here — not only in the run's ctx —
    // so a module's top level may use dates while it compiles, too.
    let dates_host = Rc::clone(host);
    let dates = Function::new(
        ctx.clone(),
        move |op: String, input: String| -> Result<String, Error> {
            let input = serde_json::from_str(&input).map_err(|error| Error::FromJs {
                from: "input",
                to: "a JSON value",
                message: Some(error.to_string()),
            })?;
            dates_host
                .dates(&op, &input)
                .map(|answer| answer.to_string())
                .map_err(|message| Error::FromJs {
                    from: "the calendar",
                    to: "a date",
                    message: Some(message),
                })
        },
    );
    let globals = ctx.globals();
    globals.set("__prostor_declare", declare)?;
    globals.set("__console", console)?;
    globals.set("__host_now_ms", now)?;
    globals.set("__host_random", random)?;
    globals.set("__dates_op", dates)?;
    ctx.eval::<(), _>(
        r#"
globalThis.console = {
  log: (...args) => __console('log', fmt(args)),
  debug: (...args) => __console('log', fmt(args)),
  info: (...args) => __console('info', fmt(args)),
  warn: (...args) => __console('warn', fmt(args)),
  error: (...args) => __console('error', fmt(args)),
};
Date.now = () => __host_now_ms();
Math.random = () => __host_random();
function fmt(args) {
  const parts = [];
  for (const arg of args) {
    if (typeof arg === 'string') parts.push(arg);
    else { try { parts.push(JSON.stringify(arg) ?? String(arg)); } catch (e) { parts.push(String(arg)); } }
  }
  return parts.join(' ');
}
"#,
    )?;
    Ok(())
}

/// Relative names stay package names; `prostor` names pass through for the loader to answer.
struct PackageResolver;

impl Resolver for PackageResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> Result<String, Error> {
        match imports::resolve(name) {
            Target::Package(resolved) => Ok(resolved),
            Target::ScriptApi => Ok(name.to_owned()),
            Target::Invalid(reason) => Err(Error::Resolving {
                base: base.to_owned(),
                name: name.to_owned(),
                message: Some(reason.to_owned()),
            }),
        }
    }
}

/// Serves the package's stripped texts and the script API's root module. Nothing else loads.
struct PackageLoader {
    sources: Rc<BTreeMap<String, String>>,
}

impl PackageLoader {
    fn new(sources: &BTreeMap<String, String>) -> Self {
        Self {
            sources: Rc::new(sources.clone()),
        }
    }
}

impl Loader for PackageLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> Result<Module<'js, rquickjs::module::Declared>, Error> {
        match name {
            "prostor" => return Module::declare(ctx.clone(), name, declare::SOURCE),
            "prostor/dates" => return Module::declare(ctx.clone(), name, declare::DATES_SOURCE),
            _ => {}
        }
        if let Some(text) = self.sources.get(name) {
            return Module::declare(ctx.clone(), name, text.as_str());
        }
        let message = if name.starts_with("prostor") {
            format!("no script API module '{name}' in this version")
        } else {
            format!("no module '{name}' in this set")
        };
        Err(Error::Loading {
            name: name.to_owned(),
            message: Some(message),
        })
    }
}

/// Reads one module's default export after evaluation: the declaration object, or nothing.
pub(crate) fn default_export<'js>(
    module: &Module<'js, rquickjs::module::Evaluated>,
) -> Option<Object<'js>> {
    module
        .namespace()
        .ok()
        .and_then(|namespace| namespace.get::<_, Value<'js>>("default").ok())
        .and_then(|value| value.into_object())
}

/// The message and line of a pending exception, for problems that carry them.
pub(crate) fn exception(ctx: &Ctx<'_>, module: &str) -> Failure {
    describe(&ctx.catch(), module)
}

/// The message and line a thrown value carries: an Error's `message` and the frame of this
/// module in its `stack`, or the value's own text. A missing stack answers no line.
pub(crate) fn describe(value: &Value<'_>, module: &str) -> Failure {
    let object = value.as_object();
    let bare = value.is_null() || value.is_undefined();
    let message = object
        .and_then(|object| object.get::<_, String>("message").ok())
        .or_else(|| value.as_string().and_then(|string| string.to_string().ok()))
        .unwrap_or_else(|| "the module failed".to_owned());
    let stack = object
        .and_then(|object| object.get::<_, String>("stack").ok())
        .unwrap_or_default();
    Failure {
        message,
        line: stack_line(&stack, module),
        bare,
    }
}

/// What a failed run left behind: its message, the line where the runtime could tell, and
/// whether the thrown value was nothing at all (`null`/`undefined`) — QuickJS's answer when an
/// allocation crosses the memory limit, which the caller words from the measured bytes.
pub(crate) struct Failure {
    pub message: String,
    pub line: Option<crate::Line>,
    pub bare: bool,
}

/// Finds `{module}:{line}` in a stack trace.
fn stack_line(stack: &str, module: &str) -> Option<crate::Line> {
    let needle = format!("{module}:");
    stack.split(|c: char| c.is_whitespace()).find_map(|frame| {
        let at = frame.find(&needle)?;
        let digits = frame[at + needle.len()..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>();
        digits.parse().ok()
    })
}

/// The [`crate::declare::Spec`] reading of a QuickJS object: property gets with type checks.
pub(crate) struct ObjectSpec<'js>(pub Object<'js>);

impl crate::declare::Spec for ObjectSpec<'_> {
    fn string(&self, key: &str) -> Option<String> {
        match self.0.get::<_, Value<'_>>(key) {
            Ok(value) => value.as_string().and_then(|s| s.to_string().ok()),
            Err(_) => None,
        }
    }

    fn is_function(&self, key: &str) -> bool {
        matches!(
            self.0.get::<_, Value<'_>>(key),
            Ok(value) if value.type_of() == rquickjs::Type::Function
        )
    }

    fn has(&self, key: &str) -> bool {
        self.0.contains_key(key).unwrap_or(false)
    }

    fn flag(&self, key: &str) -> bool {
        matches!(self.0.get::<_, bool>(key), Ok(true))
    }

    fn boolean(&self, key: &str) -> Option<bool> {
        match self.0.get::<_, Value<'_>>(key) {
            Ok(value) => value.as_bool(),
            Err(_) => None,
        }
    }

    fn strings(&self, key: &str) -> Vec<String> {
        match self.0.get::<_, Value<'_>>(key) {
            Ok(value) => {
                if let Some(string) = value.as_string() {
                    return string.to_string().ok().into_iter().collect();
                }
                if let Some(array) = value.as_array() {
                    return array
                        .iter::<Value<'_>>()
                        .filter_map(|item| item.ok())
                        .filter_map(|item| item.as_string().and_then(|s| s.to_string().ok()))
                        .collect();
                }
                Vec::new()
            }
            Err(_) => Vec::new(),
        }
    }

    fn entries(&self, key: &str) -> Vec<Box<dyn crate::declare::Spec + '_>> {
        let Some(array) = self
            .0
            .get::<_, Value<'_>>(key)
            .ok()
            .and_then(|value| value.into_array())
        else {
            return Vec::new();
        };
        array
            .iter::<Value<'_>>()
            .filter_map(|item| item.ok())
            .filter_map(|item| item.into_object())
            .map(|object| Box::new(ObjectSpec(object)) as Box<dyn crate::declare::Spec>)
            .collect()
    }

    fn object(&self, key: &str) -> Option<Box<dyn crate::declare::Spec + '_>> {
        let object = self
            .0
            .get::<_, Value<'_>>(key)
            .ok()
            .and_then(|value| value.into_object())?;
        Some(Box::new(ObjectSpec(object)))
    }

    fn integer(&self, key: &str) -> Option<i64> {
        match self.0.get::<_, Value<'_>>(key) {
            Ok(value) => value
                .as_number()
                .filter(|number| number.fract() == 0.0)
                .map(|number| number as i64),
            Err(_) => None,
        }
    }
}
