//! Running one rule of a compiled snapshot (§6.2, step 2.3a-3): the same runtime, loader and
//! limits as the compile — one fresh runtime per execution, the wall clock and memory of
//! [`Limits`] bounding the single run — with the rule's `ctx` object built over the host's issue
//! domain. Reads answer from the snapshot the embedder built; writes the rule makes queue in the
//! host and are applied after the run, inside the caller's transaction. Values cross the bridge
//! as JSON text: the natives speak plain strings, the shim parses — so no QuickJS value with a
//! borrowed lifetime ever leaves a native function. [`Ran`] carries what the rule said: a
//! blocking check (AUT-034), the informational messages of the D-048 shape, and the problems of
//! an unhandled error or a crossed limit.

use std::cell::RefCell;
use std::rc::Rc;

use rquickjs::function::This;
use rquickjs::{Ctx, Function, Object, Value};
use serde_json::Value as Json;

use crate::compile::{Compiled, Problem};
use crate::host::Host;
use crate::limits::Limits;
use crate::runtime::{self};

/// The `ctx` surface a rule sees, with the doc string the typings generate from (§4.5): the
/// issue itself, the field definitions, the journal's was/becomes view, the derived flags, and
/// what a rule says. A unit test fails on a binding without a doc string.
pub const CTX_BINDINGS: &[(&str, &str)] = &[
    (
        "ctx.issue",
        "The changed issue the rule runs on: `id`, `number`, `summary` (read/write), \
         `description` (read/write), `reporter`, `project`, `created`, `updated`, `resolved`, \
         `draft` — and `get(name)`, `set(name, value)`, `add(name, value)`, `remove(name, value)` \
         for its fields by display name (spaces allowed, case-insensitive).",
    ),
    (
        "ctx.field(name)",
        "A field's definition by display name: `name`, `kind`, `multi`, `required`, \
         `canBeEmpty`. `null` when the project has no such field.",
    ),
    (
        "ctx.was(key)",
        "The value a field (by display name), `summary`, `description`, `project` or \
         `visibility` held before the transaction began.",
    ),
    (
        "ctx.becomes(key)",
        "The value the same key holds as this run sees it — the transaction's changes and this \
         rule's own writes included.",
    ),
    (
        "ctx.changed()",
        "The keys this transaction changed — field display names and `summary`, `description`, \
         `project`, `visibility` — the same keys `ctx.was` and `ctx.becomes` speak (AUT-102).",
    ),
    (
        "ctx.flags",
        "The journal's derived flags of this issue: `new`, `submitted`, `resolved`, \
         `unresolved`, `removed`.",
    ),
    (
        "ctx.input",
        "The one value the action asked for (AUT-009), as the dialog collected it — absent on          rules that declare no input.",
    ),
    (
        "ctx.target",
        "The entity the rule runs over: `{type: 'issue'}` for issue rules; an action over a          comment or an attachment carries its fields with `type: 'comment'` or          `type: 'attachment'` and the issue's id (AUT-008).",
    ),
    (
        "ctx.silent",
        "Whether this run was invoked without notifications (AUT-007): true for an action \
         applied by a command marked silent — the rule then keeps its own letters and calls \
         to itself, as it sees fit; false for every other rule.",
    ),
    (
        "ctx.block(message)",
        "Vetoes the change the transaction was making: everything rolls back and the message \
         reaches the person who tried.",
    ),
    (
        "ctx.message(code, params)",
        "Says something in the rule's name: it rides the answer of the change that fired, as \
         the built-in rules' messages do.",
    ),
    (
        "ctx.issue.links(direction)",
        "The issues at the other end of the links of this direction name — the outward or inward \
         name of a link type — as `[{id, number, summary}]`; this run's own writes included.",
    ),
    (
        "ctx.issue.addLink(direction, issue) / removeLink(direction, issue)",
        "Links or unlinks the issue (an id, a readable number like `KEY-12`, or `{id}`) on this \
         direction. One link keeps both directions consistent. Queued, applied after the run.",
    ),
    (
        "ctx.linkType(name)",
        "A link type by its own name or either direction name: `{name, outward, inward, \
         directed}`; `null` when there is none.",
    ),
    (
        "ctx.issue.comments",
        "The issue's comments as `[{id, author, text, created, updated, deleted, restricted}]` — \
         trusted rules see every one; `restricted` tells an audience narrower than the issue.",
    ),
    (
        "ctx.issue.addComment(text, author?)",
        "Comments on the issue in the words given: the optional author is a login, the \
         triggering actor by default. Queued, applied after the run.",
    ),
    (
        "ctx.issue.editComment(id, text)",
        "Replaces a comment's text. Queued, applied after the run.",
    ),
    (
        "ctx.issue.restrictComment(id, {users, groups})",
        "Narrows who sees a comment: logins and group names, empty lists for everybody. Queued.",
    ),
    (
        "ctx.issue.deleteComment(id)",
        "Deletes a comment for its readers — a placeholder stays, as in the interface. Queued.",
    ),
    (
        "ctx.issue.time",
        "The issue's time entries: `all()`, and the ones this transaction `added()`, `edited()` \
         and `removed()` — `[{id, date, minutes, type, description, author, attributes, \
         deleted}]`. `add({date, duration, author?, type?, description?, attributes?})` queues \
         one; `entry.set({duration?, type?, description?, date?})` changes one and \
         `entry.remove()` deletes it to a placeholder. Queued.",
    ),
    (
        "ctx.project.timeTracking",
        "Tracking as the attached project set it: `{enabled, estimation, spent}` — the fields' \
         names, or `null` where the project chose none.",
    ),
    (
        "ctx.project.workTypes() / timeAttributes()",
        "The types of work the project offers as `[{id, name}]`, and the lists an entry may \
         carry as `[{id, name, values: [{id, name}]}]`.",
    ),
    (
        "ctx.workingMinutes(startMs, endMs)",
        "The working minutes between two moments (timestamps in milliseconds), in the \
         instance's zone and by its work schedule.",
    ),
    (
        "ctx.issue.attachments",
        "The issue's files as `[{id, name, size, contentType, author, created, width, height, \
         comment}]`; `comment` names the file's comment when it has one.",
    ),
    (
        "ctx.issue.addAttachment({name, base64 | dataUri, contentType?, comment?})",
        "Adds a file from base64 content or a `data:` URI; the content type is sniffed from the \
         bytes when not given, and `comment` lands the file on one of the issue's comments. \
         Queued, stored after the run.",
    ),
    (
        "ctx.issue.attachmentContent(id)",
        "One file's content as `{base64}`, or `{tooLarge: true}` past the read cap. `null` when \
         there is no such file.",
    ),
    (
        "ctx.issue.restrictAttachment(id, {users, groups})",
        "Narrows who sees a file: logins and group names, empty lists for everybody. Queued.",
    ),
    (
        "ctx.issue.deleteAttachment(id) / clearAttachments()",
        "Deletes a file, or every file of the issue — they leave for the trash, as in the \
         interface. Queued.",
    ),
    (
        "ctx.added(key) / ctx.removed(key)",
        "What this transaction added to or removed from a collection: `links` by direction name \
         (`links:depends on`) as `[{id, number, summary}]`, `comments` as `[{id}]`, \
         `attachments` as `[{id, name}]`, `tags` as `[{name, owner}]` and `boards` as \
         `[{board: {id, name}, sprint: {id, name}}]`.",
    ),
    (
        "ctx.user",
        "The account that made the change this rule runs on: a user object, or `null` for the \
         system actor. A user carries `id`, `login`, `name`, `email`, `emailVerified`, `banned`, \
         `online`, `system`, `created`, and the names of its `groups` and `teams`.",
    ),
    (
        "ctx.name(alias)",
        "What the project calls a field or value one of this rule's requirements aliases, in the \
         project's language, spelled as a query spells it — a field's words joined with hyphens. \
         For a scheduled rule's `query`, which must write the names as the project spells them; \
         `null` when no requirement declares the alias, and a value's alias wins over a field's \
         of the same spelling.",
    ),
    (
        "ctx.project",
        "The project the rule is attached to and runs in: `{key, name, description, leader, \
         archived}` — `leader` is a login. A scheduled rule's `query` function gets the same \
         object, beside `ctx.user`, `ctx.settings`, `ctx.i18n` and `ctx.name`, before any issue is known.",
    ),
    (
        "ctx.users.find(loginOrEmail)",
        "An account by its login or email, case-insensitive: the same user object `ctx.user` \
        \
         is, or `null` when nobody goes by it.",
    ),
    (
        "user.hasPermission(key, project?) / hasRole(role, project?) / inGroup(name)",
        "The access checks: a permission key held globally, or in the project when its key is \
         given; a role held anywhere, or in the project when given — a global grant counts; and \
         membership in a named group. The permission and role keys are the stable public ones \
         of the access area.",
    ),
    (
        "ctx.groups.find(name)",
        "A group or project team by its exact name: `{name, description, members, all, \
         autoJoin, team, project}` — `members` are logins, `all` marks the built-in \
         everyone-groups, `team` and `project` name a project team. `null` when there is none.",
    ),
    (
        "ctx.projects.find(keyOrName)",
        "A project by its key or name: `{key, name, description, leader, archived, fields}` — \
         `leader` is a login, `fields` the field definitions `ctx.field` answers (a field with a \
         value set also carries `values`, its names, and a user field `allowed`, its logins), \
         loaded when read. `null` when there is none.",
    ),
    (
        "ctx.tags.find(name, owner?)",
        "A tag by name — the first the triggering account can see, theirs first — or one owner's \
         \
         exactly: `{name, owner, color, shared}`. `null` when there is none.",
    ),
    (
        "ctx.issue.tags / addTag(name) / removeTag(name)",
        "The issue's tags as `[{name, owner}]` — trusted rules see every one; `addTag` puts one \
         on by name, creating a private tag of the triggering account when nobody can see that \
         name, `removeTag` takes it off. Queued, applied after the run.",
    ),
    (
        "ctx.searches.find(name)",
        "A saved search by exact name among the ones the triggering account can see: `{name, \
         owner, query}` — `owner` a login, `query` the parsed query object. `null` when there is \
         none.",
    ),
    (
        "ctx.boards.find(name)",
        "A board by exact name among the ones the triggering account can view: `{name, \
         projects, currentSprint, sprints}` — `projects` are keys, `currentSprint` the sprint \
         new cards land in, `sprints` the sprint list, loaded when read. Boards cannot be \
         created here. `null` when there is none.",
    ),
    (
        "ctx.issue.boards / addToSprint(board, sprint?) / removeFromSprint(board)",
        "The boards holding the issue as `[{name, sprint}]` — `sprint` is `{name}` or `null` on \
         a sprintless board; `addToSprint` puts the issue on a board's named or current sprint, \
         `removeFromSprint` takes it off every sprint of the board. Queued, applied after the \
         run.",
    ),
    (
        "ctx.issue.votes / voted(user?) / vote(user?) / unvote(user?)",
        "The issue's votes as `{count, me}`; `voted` asks whether an account (the triggering \
         one by default, a user object or a login) has voted, `vote` and `unvote` cast or \
         withdraw for them. Queued, applied after the run.",
    ),
    (
        "ctx.issue.watchers / watched(user?) / watch(user?) / unwatch(user?)",
        "The issue's watchers as `{count, me}`; `watched` asks whether an account (the \
         triggering one by default) watches, `watch` and `unwatch` start or stop watching for \
         them. Queued, applied after the run.",
    ),
    (
        "ctx.issue.applyCommand(text, as?)",
        "Applies one command line to this issue — the field and tag words of the command \
         language. Without `as` it runs under the triggering account's rights; with a login, \
         that account's rights answer while the history keeps the triggering one. The command \
         runs in its own transactions: a later veto of this rule does not undo it.",
    ),
    (
        "ctx.issues.find(id)",
        "Another issue by its id — the linked and subtask sets reach past the issue the rule runs \
         on. Answers `{id, number, summary, project, resolved, draft, get(name), set(name, \
         value)}` or `null`: `get` reads a field of that issue's project (its built-in key or \
         display name, folded) as `ctx.issue.get` would; `set` writes one field there, queued \
         into this run's transaction — the write feeds the journal, so that issue's own rules \
         hear it in the same cascade, and a veto of this rule takes it back.",
    ),
    (
        "ctx.search(query, opts?)",
        "Runs the query language as an account and answers \
         `{issues: [{id, number, summary, project}], total}` — at most a hundred issues. \
         `opts.as` searches as another account (a login or user object); `opts.project` (key), \
         `opts.tag` (name) and `opts.savedSearch` (name) narrow the scope; `opts.limit` caps the \
         page.",
    ),
    (
        "ctx.settings.get(key)",
        "One setting of the attached set for this project, over the global value: the declared \
         value as written. A key declared secret answers an opaque reference — printing it or \
         joining it into text shows `***` — which only `ctx.http`'s headers, auth, query and \
         form fields accept; its value is never text.",
    ),
    (
        "ctx.email({to, subject, text, html?})",
        "Sends one email through the notification outbox: it leaves with the transaction or is \
         dropped with it, at most one per address per issue per run. `to` is an address, a \
         login or a user object; the instance's mail settings send it.",
    ),
    (
        "ctx.http.request(method, url, opts?)",
        "One synchronous HTTP request — `GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `HEAD` — to a \
         public address: private networks (loopback, link-local, private, unique-local) are \
         refused, redirects are not followed, cookies persist per host across the run's calls. \
         `opts`: `headers`, `query`, `auth` (`{bearer}` or `{basic: {user, password}}`), `body` \
         (`{json}` / `{form}` / `{multipart: [{name, value | file: {name, contentType, base64}}]}` \
         / `{text}`), `timeout` (milliseconds, 60 s by default). At most 20 requests and 1 MB of \
         responses per execution. The `url` may itself be a secret setting. Answers `{status, \
         ok, headers, contentType, text, json}`. A request that left is not undone by a later \
         veto of the rule.",
    ),
    (
        "ctx.webhook({url, header?, token?, event?, payload})",
        "Queues one outgoing webhook delivery (AUT-102): a JSON POST that leaves only when the \
         transaction commits, retried with backoff by a background job. `token` is a string or a \
         secret setting, sent in `header` (`x-prostor-token` by default) once it is at least 32 \
         characters long. `event` and `payload` build the body; every attempt is logged to the \
         rule log.",
    ),
    (
        "ctx.i18n(key, params)",
        "One message of the set's catalogs in the instance language, `{param}` placeholders \
         filled from `params`; the key itself when no catalog speaks it.",
    ),
];

/// What one execution answered. `blocked` and `problems` are the engine's cue to roll the
/// transaction back; `messages` collect into the answer.
#[derive(Debug, Default, Clone)]
pub struct Ran {
    pub blocked: Option<String>,
    pub messages: Vec<(String, Json)>,
    pub problems: Vec<Problem>,
    /// The guard answered false: nothing ran (§7.4 — an action's caller learns the rule does
    /// not apply, instead of mistaking silence for success).
    pub skipped: bool,
}

/// The shared cells of one run: what the ctx natives collected.
#[derive(Default)]
struct Said {
    blocked: Option<String>,
    messages: Vec<(String, Json)>,
}

/// Runs one rule module of the compiled snapshot: builds the runtime, evaluates the package in
/// dependency order, calls `guard(ctx)` when the module has one — `false` skips — and then
/// `run(ctx)`. Console lines flow through the host as they happen. A failure of either call is
/// a problem naming the module and, where the runtime could tell, the line.
pub fn execute(host: Rc<dyn Host>, compiled: &Compiled, module: &str, limits: Limits) -> Ran {
    let mut ran = Ran::default();
    if !compiled.sources.contains_key(module) {
        ran.problems.push(Problem {
            module: module.to_owned(),
            line: None,
            message: format!("no module '{module}' in the compiled snapshot"),
        });
        return ran;
    }
    let (_runtime, context, _bridge, stopped) =
        match runtime::build(Rc::clone(&host), &compiled.sources, &limits) {
            Ok(built) => built,
            Err(error) => {
                ran.problems.push(Problem {
                    module: module.to_owned(),
                    line: None,
                    message: format!("the runtime could not start: {error:?}"),
                });
                return ran;
            }
        };
    let said = Rc::new(RefCell::new(Said::default()));
    let _ = context.with(|ctx| {
        let Ok(spec) = evaluate(
            &ctx,
            &host,
            compiled,
            module,
            &stopped,
            &said,
            &mut ran.problems,
        ) else {
            return Ok::<(), rquickjs::Error>(());
        };
        let ctx_object = make_ctx(&ctx)?;
        // `guard` is optional; a `false` answer skips the run, anything else (or no guard) runs.
        if let Ok(function) = spec.get::<_, Function<'_>>("guard") {
            match function.call::<_, bool>((This(spec.clone()), ctx_object.clone())) {
                Ok(false) => {
                    ran.skipped = true;
                    return Ok::<(), rquickjs::Error>(());
                }
                Ok(_) => {}
                Err(_) => {
                    record(&ctx, &stopped, &mut ran.problems, module);
                    return Ok::<(), rquickjs::Error>(());
                }
            }
        }
        if let Ok(function) = spec.get::<_, Function<'_>>("run")
            && function
                .call::<_, Value<'_>>((This(spec.clone()), ctx_object))
                .is_err()
        {
            record(&ctx, &stopped, &mut ran.problems, module);
        }
        Ok::<(), rquickjs::Error>(())
    });
    let said = said.borrow();
    ran.blocked = said.blocked.clone();
    ran.messages = said.messages.clone();
    ran
}

/// Records a failed evaluation or call: the exception's message and line, or the limit's wording
/// when a limit fired.
fn record(ctx: &Ctx<'_>, stopped: &runtime::Watch, problems: &mut Vec<Problem>, module: &str) {
    let failure = runtime::exception(ctx, module);
    let message = match *stopped.borrow_mut() {
        Some(stopped) => stopped.message().to_owned(),
        None => failure.message,
    };
    problems.push(Problem {
        module: module.to_owned(),
        line: failure.line,
        message,
    });
}

/// What an action's guard answered (§7.4): `allowed` false hides the menu item and removes the
/// word from completion — the rule itself has not run.
#[derive(Debug, Default, Clone)]
pub struct Guarded {
    pub allowed: bool,
    pub problems: Vec<Problem>,
}

/// Runs only the module's `guard(ctx)` (AUT-007): offering a word must not run the rule, so
/// the menu and the completion ask this instead. No guard at all allows.
pub fn guard(host: Rc<dyn Host>, compiled: &Compiled, module: &str, limits: Limits) -> Guarded {
    let mut asked = Guarded {
        allowed: true,
        problems: Vec::new(),
    };
    if !compiled.sources.contains_key(module) {
        asked.problems.push(Problem {
            module: module.to_owned(),
            line: None,
            message: format!("no module '{module}' in the compiled snapshot"),
        });
        return asked;
    }
    let (_runtime, context, _bridge, stopped) =
        match runtime::build(Rc::clone(&host), &compiled.sources, &limits) {
            Ok(built) => built,
            Err(error) => {
                asked.problems.push(Problem {
                    module: module.to_owned(),
                    line: None,
                    message: format!("the runtime could not start: {error:?}"),
                });
                return asked;
            }
        };
    let said = Rc::new(RefCell::new(Said::default()));
    let _ = context.with(|ctx| {
        let Ok(spec) = evaluate(
            &ctx,
            &host,
            compiled,
            module,
            &stopped,
            &said,
            &mut asked.problems,
        ) else {
            return Ok::<(), rquickjs::Error>(());
        };
        let ctx_object = make_ctx(&ctx)?;
        if let Ok(function) = spec.get::<_, Function<'_>>("guard") {
            match function.call::<_, bool>((This(spec.clone()), ctx_object)) {
                Ok(false) => asked.allowed = false,
                Ok(_) => {}
                Err(_) => record(&ctx, &stopped, &mut asked.problems, module),
            }
        }
        Ok::<(), rquickjs::Error>(())
    });
    // A guard that failed to run refuses: a word whose guard broke would promise a run that
    // cannot tell whether it applies.
    if !asked.problems.is_empty() {
        asked.allowed = false;
    }
    asked
}

/// What evaluating a scheduled rule's `query` answered (§7.1).
#[derive(Debug, Default, Clone)]
pub struct Queried {
    /// The query text; `None` when the module declares none.
    pub query: Option<String>,
    pub problems: Vec<Problem>,
}

/// Answers a scheduled rule's `query` (§7.1, AUT-005): the text when it is a string, else what
/// its function returns for the run's context — the project the rule is attached to, the
/// set's settings for it, the account and the catalogs. The rule's `guard` and `run` do not
/// run here: the engine calls them per issue through [`execute`].
pub fn query(host: Rc<dyn Host>, compiled: &Compiled, module: &str, limits: Limits) -> Queried {
    let mut asked = Queried::default();
    if !compiled.sources.contains_key(module) {
        asked.problems.push(Problem {
            module: module.to_owned(),
            line: None,
            message: format!("no module '{module}' in the compiled snapshot"),
        });
        return asked;
    }
    let (_runtime, context, _bridge, stopped) =
        match runtime::build(Rc::clone(&host), &compiled.sources, &limits) {
            Ok(built) => built,
            Err(error) => {
                asked.problems.push(Problem {
                    module: module.to_owned(),
                    line: None,
                    message: format!("the runtime could not start: {error:?}"),
                });
                return asked;
            }
        };
    let said = Rc::new(RefCell::new(Said::default()));
    let mut text: Option<String> = None;
    let _ = context.with(|ctx| {
        let Ok(spec) = evaluate(
            &ctx,
            &host,
            compiled,
            module,
            &stopped,
            &said,
            &mut asked.problems,
        ) else {
            return Ok::<(), rquickjs::Error>(());
        };
        let value: Value<'_> = match spec.get("query") {
            Ok(value) => value,
            Err(_) => return Ok::<(), rquickjs::Error>(()),
        };
        if let Some(declared) = value.as_string() {
            text = declared.to_string().ok();
        } else if let Some(function) = value.as_function() {
            let run_ctx = make_run_ctx(&ctx)?;
            match function.call::<_, Value<'_>>((This(spec.clone()), run_ctx)) {
                Ok(answer) => match answer.as_string() {
                    Some(declared) => text = declared.to_string().ok(),
                    None => asked.problems.push(Problem {
                        module: module.to_owned(),
                        line: None,
                        message: "the `query` function answers a string".to_owned(),
                    }),
                },
                Err(_) => record(&ctx, &stopped, &mut asked.problems, module),
            }
        }
        Ok::<(), rquickjs::Error>(())
    });
    asked.query = text;
    asked
}

/// What checking one transition answered (§7.3): the name of the first transition that allows
/// it — one without `when` allows outright — or `None` when none does.
#[derive(Debug, Default, Clone)]
pub struct Allowed {
    pub transition: Option<String>,
    pub problems: Vec<Problem>,
}

/// Whether a machine allows the change of its governed field (§7.3, AUT-010): the transitions
/// of the active machine that connect the two states, in declaration order, until one allows —
/// one without `when` allows outright, otherwise its `when(ctx)` decides. `variant` is the
/// selector value that picked the machine (`None` for the default).
pub fn allow(
    host: Rc<dyn Host>,
    compiled: &Compiled,
    module: &str,
    variant: Option<&str>,
    from: &str,
    to: &str,
    limits: Limits,
) -> Allowed {
    let mut allowed = Allowed::default();
    if !compiled.sources.contains_key(module) {
        allowed.problems.push(Problem {
            module: module.to_owned(),
            line: None,
            message: format!("no module '{module}' in the compiled snapshot"),
        });
        return allowed;
    }
    let Ok((_runtime, context, _bridge, stopped)) =
        runtime::build(Rc::clone(&host), &compiled.sources, &limits)
    else {
        allowed.problems.push(Problem {
            module: module.to_owned(),
            line: None,
            message: "the runtime could not start".to_owned(),
        });
        return allowed;
    };
    let _ = context.with(|ctx| {
        let mut sink = Vec::new();
        let Ok(spec) = evaluate(
            &ctx,
            &host,
            compiled,
            module,
            &stopped,
            &Default::default(),
            &mut sink,
        ) else {
            allowed.problems.append(&mut sink);
            return Ok::<(), rquickjs::Error>(());
        };
        allowed.problems.append(&mut sink);
        let spec = pick(&spec, variant);
        let (Ok(transitions), Ok(context)) = (
            spec.get::<_, rquickjs::Array<'_>>("transitions"),
            make_ctx(&ctx),
        ) else {
            return Ok::<(), rquickjs::Error>(());
        };
        for entry in transitions.iter::<Object<'_>>().flatten() {
            let connects = names_of(&entry, "from").iter().any(|source| source == from)
                && entry.get::<_, String>("to").ok().as_deref() == Some(to);
            if !connects {
                continue;
            }
            let name = entry.get::<_, String>("name").unwrap_or_default();
            let Ok(condition) = entry.get::<_, Function<'_>>("when") else {
                // No condition: the transition allows outright.
                allowed.transition = Some(name);
                return Ok::<(), rquickjs::Error>(());
            };
            match condition.call::<_, bool>((This(entry), context.clone())) {
                Ok(true) => {
                    allowed.transition = Some(name);
                    return Ok::<(), rquickjs::Error>(());
                }
                Ok(false) => {}
                Err(_) => record(&ctx, &stopped, &mut allowed.problems, module),
            }
        }
        Ok::<(), rquickjs::Error>(())
    });
    allowed
}

/// Runs the hooks of one landed transition (§7.3, AUT-010): `exit` of the state left, the
/// transition's `run`, then `enter` of the state entered — each skipped when not declared.
/// `exit` and `action` are `None` for the initial state a new issue is given. `variant` is the
/// selector value that picked the machine (`None` for the default).
#[allow(clippy::too_many_arguments)]
pub fn transition(
    host: Rc<dyn Host>,
    compiled: &Compiled,
    module: &str,
    variant: Option<&str>,
    exit: Option<&str>,
    action: Option<&str>,
    enter: &str,
    limits: Limits,
) -> Ran {
    let mut ran = Ran::default();
    if !compiled.sources.contains_key(module) {
        ran.problems.push(Problem {
            module: module.to_owned(),
            line: None,
            message: format!("no module '{module}' in the compiled snapshot"),
        });
        return ran;
    }
    let Ok((_runtime, context, _bridge, stopped)) =
        runtime::build(Rc::clone(&host), &compiled.sources, &limits)
    else {
        ran.problems.push(Problem {
            module: module.to_owned(),
            line: None,
            message: "the runtime could not start".to_owned(),
        });
        return ran;
    };
    let said = Rc::new(RefCell::new(Said::default()));
    let _ = context.with(|ctx| {
        let mut sink = Vec::new();
        let Ok(spec) = evaluate(&ctx, &host, compiled, module, &stopped, &said, &mut sink) else {
            ran.problems.append(&mut sink);
            return Ok::<(), rquickjs::Error>(());
        };
        ran.problems.append(&mut sink);
        let spec = pick(&spec, variant);
        let Ok(context) = make_ctx(&ctx) else {
            return Ok::<(), rquickjs::Error>(());
        };
        let states = spec.get::<_, rquickjs::Array<'_>>("states").ok();
        let transitions = spec.get::<_, rquickjs::Array<'_>>("transitions").ok();
        // One hook call: a failure is a problem naming the module, the rest still run.
        if let Some(exit) = exit {
            call_hooks(
                &ctx,
                &stopped,
                hooks_of(states.as_ref(), exit, "exit"),
                &context,
                &mut ran.problems,
                module,
            );
        }
        if let Some(action) = action {
            let found = transitions
                .as_ref()
                .map(|list| actions_of(list, action))
                .unwrap_or_default();
            call_hooks(&ctx, &stopped, found, &context, &mut ran.problems, module);
        }
        call_hooks(
            &ctx,
            &stopped,
            hooks_of(states.as_ref(), enter, "enter"),
            &context,
            &mut ran.problems,
            module,
        );
        Ok::<(), rquickjs::Error>(())
    });
    let said = said.borrow();
    ran.blocked = said.blocked.clone();
    ran.messages = said.messages.clone();
    ran
}

/// The machine the selector value picked: the variant answering to it, the declaration itself
/// for `None` and every value no variant answers to.
fn pick<'js>(spec: &Object<'js>, variant: Option<&str>) -> Object<'js> {
    let Some(picks) = variant else {
        return spec.clone();
    };
    spec.get::<_, rquickjs::Array<'js>>("variants")
        .ok()
        .and_then(|list| {
            list.iter::<Object<'js>>()
                .flatten()
                .find(|entry| entry.get::<_, String>("for").ok().as_deref() == Some(picks))
        })
        .unwrap_or_else(|| spec.clone())
}

/// Calls the hooks of one landed transition in order; a failure is a problem naming the
/// module, the rest still run.
fn call_hooks<'js>(
    ctx: &Ctx<'js>,
    stopped: &runtime::Watch,
    holders: Vec<(Object<'js>, Function<'js>)>,
    context: &Object<'js>,
    problems: &mut Vec<Problem>,
    module: &str,
) {
    for (holder, function) in holders {
        if function
            .call::<_, Value<'_>>((This(holder), context.clone()))
            .is_err()
        {
            record(ctx, stopped, problems, module);
        }
    }
}

/// The transitions of the machine carrying the named action, as `(holder, function)` pairs.
fn actions_of<'js>(list: &rquickjs::Array<'js>, action: &str) -> Vec<(Object<'js>, Function<'js>)> {
    list.iter::<Object<'js>>()
        .flatten()
        .filter(|entry| entry.get::<_, String>("name").ok().as_deref() == Some(action))
        .filter_map(|entry| {
            entry
                .get::<_, Function<'js>>("run")
                .ok()
                .map(|function| (entry, function))
        })
        .collect()
}

/// The states of the active machine carrying the named hook, as `(holder, function)` pairs.
fn hooks_of<'js>(
    list: Option<&rquickjs::Array<'js>>,
    state: &str,
    hook: &str,
) -> Vec<(Object<'js>, Function<'js>)> {
    let Some(list) = list else {
        return Vec::new();
    };
    list.iter::<Object<'js>>()
        .flatten()
        .filter(|entry| entry.get::<_, String>("name").ok().as_deref() == Some(state))
        .filter_map(|entry| {
            entry
                .get::<_, Function<'js>>(hook)
                .ok()
                .map(|function| (entry, function))
        })
        .collect()
}

/// A property read as one name or a list of names (`from` accepts both shapes).
fn names_of(entry: &Object<'_>, key: &str) -> Vec<String> {
    let Ok(value) = entry.get::<_, Value<'_>>(key) else {
        return Vec::new();
    };
    if let Some(one) = value.as_string() {
        return one.to_string().ok().into_iter().collect();
    }
    if let Some(many) = value.as_array() {
        return many.iter::<String>().flatten().collect();
    }
    Vec::new()
}

/// Installs the bridge and evaluates the module with the helpers it reaches, in dependency
/// order: answers the module's default export, its declaration. A failed evaluation is one of
/// `problems`, the same record a failed call leaves.
fn evaluate<'js>(
    ctx: &Ctx<'js>,
    host: &Rc<dyn Host>,
    compiled: &Compiled,
    module: &str,
    stopped: &runtime::Watch,
    said: &Rc<RefCell<Said>>,
    problems: &mut Vec<Problem>,
) -> Result<Object<'js>, ()> {
    install_bridge(ctx, Rc::clone(host), Rc::clone(said)).map_err(|_| ())?;
    let order = dependency_order(&compiled.sources, module);
    let mut rule_object: Option<Object<'_>> = None;
    for name in &order {
        let Some(text) = compiled.sources.get(name) else {
            continue;
        };
        let declared = match rquickjs::Module::declare(ctx.clone(), name.as_str(), text.as_str()) {
            Ok(declared) => declared,
            Err(_) => {
                record(ctx, stopped, problems, module);
                return Err(());
            }
        };
        let (evaluated, promise) = match declared.eval() {
            Ok(evaluated) => evaluated,
            Err(_) => {
                record(ctx, stopped, problems, module);
                return Err(());
            }
        };
        if matches!(promise.state(), rquickjs::promise::PromiseState::Rejected) {
            let _ = promise.result::<Value<'_>>();
            record(ctx, stopped, problems, module);
            return Err(());
        }
        if name == module {
            rule_object = runtime::default_export(&evaluated);
        }
    }
    rule_object.ok_or_else(|| {
        problems.push(Problem {
            module: module.to_owned(),
            line: None,
            message: "the module no longer exports its declaration".to_owned(),
        });
    })
}

/// The modules the run evaluates: the rule's own module and everything it reaches, in
/// dependency order. A module the graph does not reach never evaluates — its top-level code is
/// not this rule's to run.
fn dependency_order(
    sources: &std::collections::BTreeMap<String, String>,
    module: &str,
) -> Vec<String> {
    fn walk(
        sources: &std::collections::BTreeMap<String, String>,
        name: &str,
        seen: &mut Vec<String>,
    ) {
        if seen.iter().any(|seen| seen == name) {
            return;
        }
        let Some(text) = sources.get(name) else {
            return;
        };
        let (imports, _) = crate::imports::scan(text);
        for import in imports {
            if let crate::imports::Target::Package(target) =
                crate::imports::resolve(&import.specifier)
            {
                walk(sources, &target, seen);
            }
        }
        seen.push(name.to_owned());
    }
    let mut seen = Vec::new();
    walk(sources, module, &mut seen);
    seen
}

/// The JSON text a host answer crosses as: `null` for `None`, the value serialized otherwise.
fn packed(value: &Option<Json>) -> Option<String> {
    value.as_ref().map(|value| value.to_string())
}

/// Reads the JSON text the shim serialized, `None` when it sent `null`.
fn unpacked(value: &str) -> Option<Json> {
    serde_json::from_str(value).ok()
}

/// Installs the ctx natives. Every native is thin: values cross as JSON text, errors throw so
/// the author's `try`/`catch` and the stack keep working, and `block` keeps only the first
/// message.
fn install_bridge(
    ctx: &Ctx<'_>,
    host: Rc<dyn Host>,
    said: Rc<RefCell<Said>>,
) -> Result<(), rquickjs::Error> {
    let fail = |key: &str, message: String| rquickjs::Error::FromJs {
        from: "value",
        to: "the host",
        message: Some(format!("{message} ({key})")),
    };
    let globals = ctx.globals();
    let issue_get = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move |key: String| -> Option<String> {
            packed(&host.issue_get(&key))
        })?
    };
    let issue_set = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |key: String, value: String| -> Result<(), rquickjs::Error> {
                let Some(value) = unpacked(&value) else {
                    return Ok(());
                };
                host.issue_set(&key, &value)
                    .map_err(|message| fail(&key, message))
            },
        )?
    };
    let field_find = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move |name: String| -> Option<String> {
            packed(&host.field_find(&name))
        })?
    };
    let field_get = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |name: String| -> Result<Option<String>, rquickjs::Error> {
                host.field_get(&name)
                    .map_err(|message| fail(&name, message))
                    .map(|value| packed(&value))
            },
        )?
    };
    let field_set = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |name: String, value: String, mode: String| -> Result<(), rquickjs::Error> {
                let Some(value) = unpacked(&value) else {
                    return Ok(());
                };
                host.field_set(&name, &value, &mode)
                    .map_err(|message| fail(&name, message))
            },
        )?
    };
    let issues_find = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |id: i64| -> Result<Option<String>, rquickjs::Error> {
                host.issues_find(id)
                    .map(|found| packed(&found))
                    .map_err(|message| fail("issues.find", message))
            },
        )?
    };
    let issue_field_set = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |issue: i64,
                  name: String,
                  value: String,
                  mode: String|
                  -> Result<(), rquickjs::Error> {
                let Some(value) = unpacked(&value) else {
                    return Ok(());
                };
                host.issue_field_set(issue, &name, &value, &mode)
                    .map_err(|message| fail("issues.find", message))
            },
        )?
    };
    let journal = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |key: String, was: bool| -> Option<String> {
                packed(&host.journal_get(&key, was))
            },
        )?
    };
    let changed = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> Option<String> {
            packed(&host.changed())
        })?
    };
    let webhook = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |input: String| -> Result<(), rquickjs::Error> {
                let Some(input) = unpacked(&input) else {
                    return Ok(());
                };
                host.webhook(&input)
                    .map_err(|message| fail("webhook", message))
            },
        )?
    };
    let flags = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> String { host.flags().to_string() })?
    };
    let input = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> Option<String> {
            host.input().map(|value| value.to_string())
        })?
    };
    let target = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> String { host.target().to_string() })?
    };
    let silent = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> bool { host.silent() })?
    };
    let block = {
        let said = Rc::clone(&said);
        Function::new(ctx.clone(), move |message: String| {
            let mut said = said.borrow_mut();
            if said.blocked.is_none() {
                said.blocked = Some(message);
            }
        })?
    };
    let message = {
        let said = Rc::clone(&said);
        Function::new(
            ctx.clone(),
            move |code: String, params: String| -> Result<(), rquickjs::Error> {
                let params = unpacked(&params)
                    .filter(|value| value.is_object())
                    .ok_or_else(|| rquickjs::Error::FromJs {
                        from: "params",
                        to: "an object",
                        message: Some("params must be an object".to_owned()),
                    })?;
                said.borrow_mut().messages.push((code, params));
                Ok(())
            },
        )?
    };
    let links_get = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move |name: String| -> Option<String> {
            packed(&host.links_get(&name))
        })?
    };
    let links_set = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |name: String, value: String, mode: String| -> Result<(), rquickjs::Error> {
                let Some(value) = unpacked(&value) else {
                    return Ok(());
                };
                host.links_set(&name, &value, &mode)
                    .map_err(|message| fail(&name, message))
            },
        )?
    };
    let link_type_find = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move |name: String| -> Option<String> {
            packed(&host.link_type_find(&name))
        })?
    };
    let comments_get = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> Option<String> {
            packed(&host.comments_get())
        })?
    };
    let comment_add = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |text: String, author: Option<String>| -> Result<(), rquickjs::Error> {
                host.comment_add(&text, author.as_deref())
                    .map_err(|message| fail("addComment", message))
            },
        )?
    };
    let comment_set = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |id: i64, what: String, value: String| -> Result<(), rquickjs::Error> {
                let Some(value) = unpacked(&value) else {
                    return Ok(());
                };
                host.comment_set(id, &what, &value)
                    .map_err(|message| fail(&what, message))
            },
        )?
    };
    let attachments_get = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> Option<String> {
            packed(&host.attachments_get())
        })?
    };
    let attachment_content = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move |id: i64| -> Option<String> {
            packed(&host.attachment_content(id))
        })?
    };
    let attachment_add = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |input: String| -> Result<(), rquickjs::Error> {
                let Some(input) = unpacked(&input) else {
                    return Ok(());
                };
                host.attachment_add(&input)
                    .map_err(|message| fail("addAttachment", message))
            },
        )?
    };
    let attachment_set = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |id: i64, what: String, value: String| -> Result<(), rquickjs::Error> {
                let Some(value) = unpacked(&value) else {
                    return Ok(());
                };
                host.attachment_set(id, &what, &value)
                    .map_err(|message| fail(&what, message))
            },
        )?
    };
    let tracked = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |key: String, side: String| -> Option<String> {
                host.tracked(&key)
                    .and_then(|tracked| tracked.get(&side).cloned())
                    .map(|side| side.to_string())
            },
        )?
    };
    let actor = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> Option<String> {
            packed(&host.actor())
        })?
    };
    let project = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> Option<String> {
            packed(&host.project())
        })?
    };
    let users_find = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |login: String| -> Result<Option<String>, rquickjs::Error> {
                host.users_find(&login)
                    .map(|found| packed(&found))
                    .map_err(|message| fail("users.find", message))
            },
        )?
    };
    let access_check = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |login: String,
                  what: String,
                  key: String,
                  scope: Option<String>|
                  -> Result<String, rquickjs::Error> {
                host.access_check(&login, &what, &key, scope.as_deref())
                    .map(|answer| answer.to_string())
                    .map_err(|message| fail(&what, message))
            },
        )?
    };
    let groups_find = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |name: String| -> Result<Option<String>, rquickjs::Error> {
                host.groups_find(&name)
                    .map(|found| packed(&found))
                    .map_err(|message| fail("groups.find", message))
            },
        )?
    };
    let projects_find = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |name: String| -> Result<Option<String>, rquickjs::Error> {
                host.projects_find(&name)
                    .map(|found| packed(&found))
                    .map_err(|message| fail("projects.find", message))
            },
        )?
    };
    let project_fields = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |key: String| -> Result<String, rquickjs::Error> {
                host.project_fields(&key)
                    .map(|fields| fields.to_string())
                    .map_err(|message| fail("project.fields", message))
            },
        )?
    };
    let tags_find = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |name: String, owner: Option<String>| -> Result<Option<String>, rquickjs::Error> {
                host.tags_find(&name, owner.as_deref())
                    .map(|found| packed(&found))
                    .map_err(|message| fail("tags.find", message))
            },
        )?
    };
    let searches_find = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |name: String| -> Result<Option<String>, rquickjs::Error> {
                host.searches_find(&name)
                    .map(|found| packed(&found))
                    .map_err(|message| fail("searches.find", message))
            },
        )?
    };
    let boards_find = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |name: String| -> Result<Option<String>, rquickjs::Error> {
                host.boards_find(&name)
                    .map(|found| packed(&found))
                    .map_err(|message| fail("boards.find", message))
            },
        )?
    };
    let board_sprints = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |board: String| -> Result<String, rquickjs::Error> {
                host.board_sprints(&board)
                    .map(|sprints| sprints.to_string())
                    .map_err(|message| fail("board.sprints", message))
            },
        )?
    };
    let issue_tags = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> Option<String> {
            packed(&host.issue_tags())
        })?
    };
    let tag_set = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |name: String, on: bool| -> Result<(), rquickjs::Error> {
                host.tag_set(&name, on)
                    .map_err(|message| fail(if on { "addTag" } else { "removeTag" }, message))
            },
        )?
    };
    let issue_boards = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> Option<String> {
            packed(&host.issue_boards())
        })?
    };
    let sprint_set = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |board: String, sprint: Option<String>, on: bool| -> Result<(), rquickjs::Error> {
                host.sprint_set(&board, sprint.as_deref(), on)
                    .map_err(|message| {
                        fail(
                            if on {
                                "addToSprint"
                            } else {
                                "removeFromSprint"
                            },
                            message,
                        )
                    })
            },
        )?
    };
    let issue_votes = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> Option<String> {
            packed(&host.issue_votes())
        })?
    };
    let vote_check = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |login: Option<String>| -> Result<String, rquickjs::Error> {
                host.vote_check(login.as_deref())
                    .map(|answer| answer.to_string())
                    .map_err(|message| fail("voted", message))
            },
        )?
    };
    let vote_set = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |login: Option<String>, up: bool| -> Result<(), rquickjs::Error> {
                host.vote_set(login.as_deref(), up)
                    .map_err(|message| fail(if up { "vote" } else { "unvote" }, message))
            },
        )?
    };
    let issue_watchers = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> Option<String> {
            packed(&host.issue_watchers())
        })?
    };
    let watch_check = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |login: Option<String>| -> Result<String, rquickjs::Error> {
                host.watch_check(login.as_deref())
                    .map(|answer| answer.to_string())
                    .map_err(|message| fail("watched", message))
            },
        )?
    };
    let watch_set = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |login: Option<String>, on: bool| -> Result<(), rquickjs::Error> {
                host.watch_set(login.as_deref(), on)
                    .map_err(|message| fail(if on { "watch" } else { "unwatch" }, message))
            },
        )?
    };
    let time_entries = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> Option<String> {
            packed(&host.time_entries())
        })?
    };
    let time_add = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |record: String| -> Result<(), rquickjs::Error> {
                let Some(record) = unpacked(&record) else {
                    return Ok(());
                };
                host.time_add(&record)
                    .map_err(|message| fail("time.add", message))
            },
        )?
    };
    let time_set = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |id: i64, change: String| -> Result<(), rquickjs::Error> {
                let Some(change) = unpacked(&change) else {
                    return Ok(());
                };
                host.time_set(id, &change)
                    .map_err(|message| fail("set", message))
            },
        )?
    };
    let time_remove = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move |id: i64| -> Result<(), rquickjs::Error> {
            host.time_remove(id)
                .map_err(|message| fail("remove", message))
        })?
    };
    let time_tracking = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> Result<String, rquickjs::Error> {
            host.project_time_tracking()
                .map(|answer| answer.to_string())
                .map_err(|message| fail("timeTracking", message))
        })?
    };
    let work_types = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> Result<String, rquickjs::Error> {
            host.project_work_types()
                .map(|answer| answer.to_string())
                .map_err(|message| fail("workTypes", message))
        })?
    };
    let time_attributes = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move || -> Result<String, rquickjs::Error> {
            host.project_time_attributes()
                .map(|answer| answer.to_string())
                .map_err(|message| fail("timeAttributes", message))
        })?
    };
    let working_minutes = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |start: i64, end: i64| -> Result<String, rquickjs::Error> {
                host.working_minutes(start, end)
                    .map(|answer| answer.to_string())
                    .map_err(|message| fail("workingMinutes", message))
            },
        )?
    };
    globals.set("__ctx_issue_get", issue_get)?;
    globals.set("__ctx_issue_set", issue_set)?;
    globals.set("__ctx_field_find", field_find)?;
    globals.set("__ctx_field_get", field_get)?;
    globals.set("__ctx_field_set", field_set)?;
    globals.set("__ctx_issues_find", issues_find)?;
    globals.set("__ctx_issue_field_set", issue_field_set)?;
    globals.set("__ctx_journal", journal)?;
    globals.set("__ctx_changed", changed)?;
    globals.set("__ctx_webhook", webhook)?;
    globals.set("__ctx_flags", flags)?;
    globals.set("__ctx_input", input)?;
    globals.set("__ctx_target", target)?;
    globals.set("__ctx_silent", silent)?;
    globals.set("__ctx_block", block)?;
    globals.set("__ctx_message", message)?;
    globals.set("__ctx_links_get", links_get)?;
    globals.set("__ctx_links_set", links_set)?;
    globals.set("__ctx_link_type", link_type_find)?;
    globals.set("__ctx_comments", comments_get)?;
    globals.set("__ctx_comment_add", comment_add)?;
    globals.set("__ctx_comment_set", comment_set)?;
    globals.set("__ctx_attachments", attachments_get)?;
    globals.set("__ctx_attachment_content", attachment_content)?;
    globals.set("__ctx_attachment_add", attachment_add)?;
    globals.set("__ctx_attachment_set", attachment_set)?;
    globals.set("__ctx_tracked", tracked)?;
    globals.set("__ctx_time_entries", time_entries)?;
    globals.set("__ctx_time_add", time_add)?;
    globals.set("__ctx_time_set", time_set)?;
    globals.set("__ctx_time_remove", time_remove)?;
    globals.set("__ctx_time_tracking", time_tracking)?;
    globals.set("__ctx_work_types", work_types)?;
    globals.set("__ctx_time_attributes", time_attributes)?;
    globals.set("__ctx_working_minutes", working_minutes)?;
    globals.set("__ctx_actor", actor)?;
    globals.set("__ctx_project", project)?;
    globals.set("__ctx_users_find", users_find)?;
    globals.set("__ctx_access", access_check)?;
    globals.set("__ctx_groups_find", groups_find)?;
    globals.set("__ctx_projects_find", projects_find)?;
    globals.set("__ctx_project_fields", project_fields)?;
    globals.set("__ctx_tags_find", tags_find)?;
    globals.set("__ctx_searches_find", searches_find)?;
    globals.set("__ctx_boards_find", boards_find)?;
    globals.set("__ctx_board_sprints", board_sprints)?;
    globals.set("__ctx_issue_tags", issue_tags)?;
    globals.set("__ctx_tag_set", tag_set)?;
    globals.set("__ctx_issue_boards", issue_boards)?;
    globals.set("__ctx_sprint_set", sprint_set)?;
    globals.set("__ctx_issue_votes", issue_votes)?;
    globals.set("__ctx_vote_check", vote_check)?;
    globals.set("__ctx_vote_set", vote_set)?;
    globals.set("__ctx_issue_watchers", issue_watchers)?;
    globals.set("__ctx_watch_check", watch_check)?;
    globals.set("__ctx_watch_set", watch_set)?;
    let settings_get = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move |key: String| -> Option<String> {
            packed(&host.settings_get(&key))
        })?
    };
    let search = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |query: String, opts: String| -> Result<String, rquickjs::Error> {
                let opts = unpacked(&opts).unwrap_or(Json::Null);
                host.search(&query, &opts)
                    .map(|answer| answer.to_string())
                    .map_err(|message| fail("search", message))
            },
        )?
    };
    let apply_command = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |text: String, as_login: Option<String>| -> Result<String, rquickjs::Error> {
                host.apply_command(&text, as_login.as_deref())
                    .map(|answer| answer.to_string())
                    .map_err(|message| fail("applyCommand", message))
            },
        )?
    };
    let email = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |input: String| -> Result<(), rquickjs::Error> {
                let Some(input) = unpacked(&input) else {
                    return Ok(());
                };
                host.email(&input).map_err(|message| fail("email", message))
            },
        )?
    };
    let http = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |input: String| -> Result<String, rquickjs::Error> {
                let Some(input) = unpacked(&input) else {
                    return Ok("null".to_owned());
                };
                host.http(&input)
                    .map(|answer| answer.to_string())
                    .map_err(|message| fail("http", message))
            },
        )?
    };
    let i18n = {
        let host = Rc::clone(&host);
        Function::new(
            ctx.clone(),
            move |key: String, params: String| -> Result<String, rquickjs::Error> {
                let params = unpacked(&params).unwrap_or(Json::Null);
                host.i18n(&key, &params)
                    .map_err(|message| fail("i18n", message))
            },
        )?
    };
    let requirement_name = {
        let host = Rc::clone(&host);
        Function::new(ctx.clone(), move |alias: String| -> Option<String> {
            packed(&host.requirement_name(&alias).map(Json::String))
        })?
    };
    globals.set("__ctx_settings", settings_get)?;
    globals.set("__ctx_requirement_name", requirement_name)?;
    globals.set("__ctx_search", search)?;
    globals.set("__ctx_apply_command", apply_command)?;
    globals.set("__ctx_email", email)?;
    globals.set("__ctx_http", http)?;
    globals.set("__ctx_i18n", i18n)?;
    Ok(())
}

/// Evaluates the shim once per run: an object holding the rule's context under `rule` and a
/// scheduled rule's query context under `run` (§7.1).
fn shims<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>, rquickjs::Error> {
    ctx.eval::<Object<'_>, _>(
        r"
(() => {
  const read = (text) => (text === null || text === undefined) ? null : JSON.parse(text);
  const loginOf = (who) => who == null ? null : (typeof who === 'object' ? String(who.login ?? '') : String(who));
  // A user object: the plain data the host answered, with the access checks of ACC-063 as
  // methods that ask the host with this account's login.
  const mkUser = (data) => {
    if (data === null || data === undefined) return null;
    const login = String(data.login);
    return {
      id: data.id,
      login,
      name: data.name,
      email: data.email,
      emailVerified: data.emailVerified,
      banned: data.banned,
      online: data.online,
      system: data.system,
      created: data.created,
      groups: data.groups,
      teams: data.teams,
      hasPermission(key, project) {
        return read(__ctx_access(login, 'permission', String(key),
                                 project == null ? null : String(project)));
      },
      hasRole(role, project) {
        return read(__ctx_access(login, 'role', String(role),
                                 project == null ? null : String(project)));
      },
      inGroup(name) { return read(__ctx_access(login, 'group', String(name), null)); },
    };
  };
  // An entry of the issue's time (step 2.4 §12): the data the host answered, with the writes
  // that queue — `set` changes it, `remove` deletes it to a placeholder. A pending add, whose
  // id waits for the apply step, carries them too: the host refuses them.
  const mkEntry = (data) => Object.assign({}, data, {
    attributes: data.attributes ?? [],
    set(change) { __ctx_time_set(Number(data.id), JSON.stringify(change ?? {})); },
    remove() { __ctx_time_remove(Number(data.id)); },
  });
  // What a rule reads of the issue's time: every entry, and the ones this transaction added,
  // edited and removed. `add` queues one.
  const time = {
    all() { return (read(__ctx_time_entries()) ?? []).map(mkEntry); },
    added() {
      return (read(__ctx_tracked('time_entries', 'added')) ?? [])
        .filter((entry) => !entry.edited).map(mkEntry);
    },
    edited() {
      return (read(__ctx_tracked('time_entries', 'added')) ?? [])
        .filter((entry) => entry.edited).map(mkEntry);
    },
    removed() {
      return (read(__ctx_tracked('time_entries', 'removed')) ?? []).map(mkEntry);
    },
    add(record) { __ctx_time_add(JSON.stringify(record ?? {})); },
  };
  const issue = {
    get id() { return read(__ctx_issue_get('id')); },
    get number() { return read(__ctx_issue_get('number')); },
    get summary() { return read(__ctx_issue_get('summary')); },
    set summary(value) { __ctx_issue_set('summary', JSON.stringify(value ?? null)); },
    get description() { return read(__ctx_issue_get('description')); },
    set description(value) { __ctx_issue_set('description', JSON.stringify(value ?? null)); },
    get reporter() { return read(__ctx_issue_get('reporter')); },
    get project() { return read(__ctx_issue_get('project')); },
    get created() { return read(__ctx_issue_get('created')); },
    get updated() { return read(__ctx_issue_get('updated')); },
    get resolved() { return read(__ctx_issue_get('resolved')); },
    get draft() { return read(__ctx_issue_get('draft')); },
    get(name) { return read(__ctx_field_get(String(name))); },
    set(name, value) { __ctx_field_set(String(name), JSON.stringify(value ?? null), 'set'); },
    add(name, value) { __ctx_field_set(String(name), JSON.stringify(value ?? null), 'add'); },
    remove(name, value) { __ctx_field_set(String(name), JSON.stringify(value ?? null), 'remove'); },
    links(direction) { return read(__ctx_links_get(String(direction))); },
    addLink(direction, issue) { __ctx_links_set(String(direction), JSON.stringify(issue), 'add'); },
    removeLink(direction, issue) { __ctx_links_set(String(direction), JSON.stringify(issue), 'remove'); },
    get comments() { return read(__ctx_comments()); },
    addComment(text, author) { __ctx_comment_add(String(text ?? ''), author == null ? null : String(author)); },
    editComment(id, text) { __ctx_comment_set(Number(id), 'text', JSON.stringify(String(text ?? ''))); },
    restrictComment(id, audience) { __ctx_comment_set(Number(id), 'audience', JSON.stringify(audience ?? {})); },
    deleteComment(id) { __ctx_comment_set(Number(id), 'deleted', JSON.stringify(true)); },
    get attachments() { return read(__ctx_attachments()); },
    addAttachment(input) { __ctx_attachment_add(JSON.stringify(input ?? {})); },
    attachmentContent(id) { return read(__ctx_attachment_content(Number(id))); },
    restrictAttachment(id, audience) { __ctx_attachment_set(Number(id), 'audience', JSON.stringify(audience ?? {})); },
    deleteAttachment(id) { __ctx_attachment_set(Number(id), 'deleted', JSON.stringify(true)); },
    clearAttachments() { __ctx_attachment_set(0, 'deleted', JSON.stringify('all')); },
    get tags() { return read(__ctx_issue_tags()); },
    addTag(name) { __ctx_tag_set(String(name ?? ''), true); },
    removeTag(name) { __ctx_tag_set(String(name ?? ''), false); },
    get boards() { return read(__ctx_issue_boards()); },
    addToSprint(board, sprint) {
      __ctx_sprint_set(String(board ?? ''), sprint == null ? null : String(sprint), true);
    },
    removeFromSprint(board) { __ctx_sprint_set(String(board ?? ''), null, false); },
    get votes() { return read(__ctx_issue_votes()); },
    voted(user) { return read(__ctx_vote_check(loginOf(user))); },
    vote(user) { __ctx_vote_set(loginOf(user), true); },
    unvote(user) { __ctx_vote_set(loginOf(user), false); },
    get watchers() { return read(__ctx_issue_watchers()); },
    watched(user) { return read(__ctx_watch_check(loginOf(user))); },
    watch(user) { __ctx_watch_set(loginOf(user), true); },
    unwatch(user) { __ctx_watch_set(loginOf(user), false); },
    applyCommand(text, as) {
      return read(__ctx_apply_command(String(text ?? ''), as == null ? null : loginOf(as)));
    },
    time,
  };
  // A board object: the data the host answered, with the sprints behind a getter so a rule
  // that only names a board does not pay for their list.
  const mkBoard = (data) => {
    if (data === null || data === undefined) return null;
    return {
      name: data.name,
      projects: data.projects,
      get currentSprint() { return data.currentSprint; },
      get sprints() { return read(__ctx_board_sprints(String(data.name))); },
    };
  };
  // A secret setting as the rule holds it: opaque — printing or joining it shows «***» — with
  // the hidden name only the HTTP serializer below reads, so the value never becomes text.
  const mkSecret = (name) => {
    const ref = {
      toString() { return '***'; },
      valueOf() { return '***'; },
    };
    Object.defineProperty(ref, '__secret', { value: name, enumerable: false });
    return ref;
  };
  const unwrapSetting = (value) => {
    if (value !== null && typeof value === 'object' && typeof value.__secret === 'string') {
      return mkSecret(value.__secret);
    }
    return value;
  };
  // The HTTP serializer's swap: a secret reference crosses as {$secret: name} for the host to
  // inject — headers, query values, bearer tokens and basic passwords only.
  const httpValue = (value) => {
    if (value !== null && typeof value === 'object' && typeof value.__secret === 'string') {
      return { $secret: value.__secret };
    }
    return value ?? null;
  };
  const rule = {
    issue,
    get user() { return mkUser(read(__ctx_actor())); },
    get project() {
      const data = read(__ctx_project());
      if (data === null || data === undefined) return data;
      // The time domain of the attached project (step 2.4 §12), asked of the host when read and
      // kept out of what a payload of the rule serializes.
      Object.defineProperties(data, {
        timeTracking: { get() { return read(__ctx_time_tracking()); }, enumerable: false },
        workTypes: { value: () => read(__ctx_work_types()) ?? [], enumerable: false },
        timeAttributes: { value: () => read(__ctx_time_attributes()) ?? [], enumerable: false },
      });
      return data;
    },
    users: { find: (login) => mkUser(read(__ctx_users_find(String(login ?? '')))) },
    issues: { find: (id) => {
      const found = read(__ctx_issues_find(Number(id)));
      if (found === null) return null;
      const fields = found.fields ?? {};
      return {
        id: found.id,
        number: found.number,
        summary: found.summary,
        project: found.project,
        resolved: found.resolved,
        draft: found.draft,
        get(name) { return fields[String(name)] ?? null; },
        set(name, value) {
          __ctx_issue_field_set(Number(found.id), String(name), JSON.stringify(value ?? null), 'set');
        },
      };
    } },
    groups: { find: (name) => read(__ctx_groups_find(String(name ?? ''))) },
    projects: {
      find: (name) => {
        const found = read(__ctx_projects_find(String(name ?? '')));
        if (found === null) return null;
        return {
          key: found.key,
          name: found.name,
          description: found.description,
          leader: found.leader,
          archived: found.archived,
          get fields() { return read(__ctx_project_fields(String(found.key))); },
        };
      },
    },
    tags: { find: (name, owner) => read(__ctx_tags_find(String(name ?? ''), owner == null ? null : String(owner))) },
    searches: { find: (name) => read(__ctx_searches_find(String(name ?? ''))) },
    boards: { find: (name) => mkBoard(read(__ctx_boards_find(String(name ?? '')))) },
    field: (name) => read(__ctx_field_find(String(name))),
    workingMinutes: (start, end) => read(__ctx_working_minutes(Number(start), Number(end))),
    linkType: (name) => read(__ctx_link_type(String(name))),
    was: (key) => read(__ctx_journal(String(key), true)),
    becomes: (key) => read(__ctx_journal(String(key), false)),
    changed: () => read(__ctx_changed()) ?? [],
    added: (key) => read(__ctx_tracked(String(key), 'added')),
    removed: (key) => read(__ctx_tracked(String(key), 'removed')),
    get flags() { return read(__ctx_flags()); },
    get input() { return read(__ctx_input()); },
    get target() { return read(__ctx_target()); },
    get silent() { return __ctx_silent(); },
    block: (message) => __ctx_block(String(message ?? '')),
    message: (code, params) => __ctx_message(String(code ?? ''), JSON.stringify(params ?? {})),
    search(query, opts) {
      return read(__ctx_search(String(query ?? ''), JSON.stringify(opts ?? {})));
    },
    settings: {
      get(key) { return unwrapSetting(read(__ctx_settings(String(key ?? '')))); },
    },
    email(input) {
      const asked = input ?? {};
      __ctx_email(JSON.stringify({
        to: asked.to, subject: asked.subject, text: asked.text, html: asked.html,
      }));
    },
    webhook(input) {
      const asked = input ?? {};
      __ctx_webhook(JSON.stringify({
        url: String(asked.url ?? ''),
        header: asked.header == null ? null : String(asked.header),
        token: httpValue(asked.token ?? null),
        event: asked.event == null ? null : String(asked.event),
        payload: asked.payload ?? {},
      }));
    },
    i18n(key, params) { return __ctx_i18n(String(key ?? ''), JSON.stringify(params ?? {})); },
    http: {
      request(method, url, options) {
        const opts = options ?? {};
        const headers = {};
        for (const [name, value] of Object.entries(opts.headers ?? {})) {
          headers[String(name)] = httpValue(value);
        }
        const query = {};
        for (const [name, value] of Object.entries(opts.query ?? {})) {
          query[String(name)] = httpValue(value);
        }
        let auth = null;
        if (opts.auth != null) {
          auth = {};
          if (opts.auth.bearer != null) {
            auth.bearer = httpValue(opts.auth.bearer);
          }
          if (opts.auth.basic != null) {
            auth.basic = {
              user: String(opts.auth.basic.user ?? ''),
              password: httpValue(opts.auth.basic.password ?? opts.auth.basic.pass),
            };
          }
        }
        let body = null;
        if (opts.body != null) {
          if (opts.body.json !== undefined) body = { json: opts.body.json };
          else if (opts.body.form !== undefined) {
            const form = {};
            for (const [name, value] of Object.entries(opts.body.form ?? {})) {
              form[String(name)] = httpValue(value);
            }
            body = { form };
          } else if (opts.body.multipart !== undefined) {
            body = { multipart: opts.body.multipart };
          } else if (opts.body.text !== undefined) {
            body = { text: String(opts.body.text) };
          }
        }
        return read(__ctx_http(JSON.stringify({
          method: String(method ?? 'GET'),
          url: (url !== null && url !== undefined && typeof url === 'object'
                && typeof url.__secret === 'string')
            ? { $secret: url.__secret } : String(url ?? ''),
          headers, query, auth, body,
          timeout: opts.timeout == null ? null : Number(opts.timeout),
        })));
      },
    },
  };
  // What a scheduled rule's `query` is computed from (§7.1): no issue is known yet.
  return { rule, run: {
    get project() {
      const data = read(__ctx_project());
      if (data === null || data === undefined) return data;
      // The time domain of the attached project (step 2.4 §12), asked of the host when read and
      // kept out of what a payload of the rule serializes.
      Object.defineProperties(data, {
        timeTracking: { get() { return read(__ctx_time_tracking()); }, enumerable: false },
        workTypes: { value: () => read(__ctx_work_types()) ?? [], enumerable: false },
        timeAttributes: { value: () => read(__ctx_time_attributes()) ?? [], enumerable: false },
      });
      return data;
    },
    get user() { return mkUser(read(__ctx_actor())); },
    settings: {
      get(key) { return unwrapSetting(read(__ctx_settings(String(key ?? '')))); },
    },
    i18n(key, params) { return __ctx_i18n(String(key ?? ''), JSON.stringify(params ?? {})); },
    name(alias) { return read(__ctx_requirement_name(String(alias ?? ''))); },
  } };
})()
",
    )
}

/// The `ctx` object one run hands the rule: the issue, the field lookups, the journal view and
/// what a rule says, over the natives. The JSON text crossing is the shim's business; the rule
/// sees plain values.
fn make_ctx<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>, rquickjs::Error> {
    shims(ctx)?.get::<_, Object<'js>>("rule")
}

/// The context a scheduled rule's `query` function runs with (§7.1): the attached project, the
/// account, the set's settings and its catalogs.
fn make_run_ctx<'js>(ctx: &Ctx<'js>) -> Result<Object<'js>, rquickjs::Error> {
    shims(ctx)?.get::<_, Object<'js>>("run")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile::{Package, SourceModule, compile as compile_package};
    use crate::host::Level;
    use crate::limits::Limits;
    use prostor_domain::automation::ModuleKind;
    use serde_json::json;

    /// A host with a pinned clock, a small issue over JSON, and no console.
    struct RunHost;

    impl Host for RunHost {
        fn now_ms(&self) -> i64 {
            1_800_000_000_000
        }

        fn random(&self) -> f64 {
            0.5
        }

        fn log(&self, _module: &str, _level: Level, _message: &str) {}

        fn issue_get(&self, key: &str) -> Option<Json> {
            match key {
                "id" => Some(json!(42)),
                "summary" => Some(json!("A summary")),
                "draft" => Some(json!(false)),
                _ => None,
            }
        }

        fn issue_set(&self, key: &str, _value: &Json) -> Result<(), String> {
            Err(format!("no writing {key} in the test host"))
        }

        fn field_find(&self, name: &str) -> Option<Json> {
            (name == "Stage").then(|| json!({ "name": "Stage", "kind": "enum", "multi": false }))
        }

        fn field_get(&self, name: &str) -> Result<Option<Json>, String> {
            if name.eq_ignore_ascii_case("stage") {
                Ok(Some(json!("Open")))
            } else {
                Err(format!("no field named {name}"))
            }
        }

        fn field_set(&self, _name: &str, _value: &Json, _mode: &str) -> Result<(), String> {
            Ok(())
        }

        fn journal_get(&self, key: &str, was: bool) -> Option<Json> {
            Some(json!(
                if was { "was " } else { "becomes " }.to_owned() + key
            ))
        }

        fn flags(&self) -> Json {
            json!({ "new": true })
        }

        fn settings_get(&self, key: &str) -> Option<Json> {
            (key == "token").then(|| json!({ "__secret": "token" }))
        }
    }

    fn compiled(module: &str) -> Compiled {
        let outcome = compile_package(
            Rc::new(RunHost),
            &Package {
                modules: vec![SourceModule {
                    name: "watch".to_owned(),
                    kind: ModuleKind::OnChange,
                    text: module.to_owned(),
                }],
            },
            Limits::default().with_execution(std::time::Duration::from_secs(5)),
        );
        outcome.compiled.expect("the rule compiles")
    }

    fn run(module: &str) -> Ran {
        execute(
            Rc::new(RunHost),
            &compiled(module),
            "watch",
            Limits::default().with_execution(std::time::Duration::from_secs(5)),
        )
    }

    #[test]
    fn a_rule_runs_with_the_ctx_over_the_host() {
        let ran = run("import { onChange } from 'prostor';
export default onChange({
  title: 'Watches',
  run(ctx) {
    console.log('id', ctx.issue.id, ctx.issue.summary, ctx.issue.draft);
    console.log('stage', ctx.issue.get('Stage'), ctx.issue.get('stage'));
    console.log('def', ctx.field('Stage').kind, ctx.field('Nope'));
    console.log('was', ctx.was('summary'), 'becomes', ctx.becomes('summary'));
    console.log('flags', ctx.flags.new);
    ctx.issue.set('Stage', 'Fixed');
    ctx.issue.remove('Stage', 'Fixed');
    ctx.message('said', { what: 'hello' });
  },
});
");
        assert!(ran.problems.is_empty(), "{:?}", ran.problems);
        assert!(ran.blocked.is_none());
        assert_eq!(ran.messages.len(), 1);
        assert_eq!(ran.messages[0].0, "said");
        assert_eq!(ran.messages[0].1, json!({ "what": "hello" }));
    }

    #[test]
    fn a_false_guard_skips_the_run() {
        let ran = run("import { onChange } from 'prostor';
let ran = 0;
export default onChange({
  title: 'Guarded',
  guard(ctx) { return ctx.issue.id === 43; },
  run(ctx) { ran = 1; },
});
");
        assert!(ran.problems.is_empty());
        assert!(ran.messages.is_empty());
    }

    #[test]
    fn a_blocking_check_is_carried_out() {
        let ran = run("import { onChange } from 'prostor';
export default onChange({
  title: 'Blocks',
  run(ctx) { ctx.block('not this one'); ctx.block('the real message'); },
});
");
        assert_eq!(ran.blocked.as_deref(), Some("not this one"));
    }

    #[test]
    fn an_unhandled_error_is_a_problem_with_its_line() {
        let ran = run("import { onChange } from 'prostor';
export default onChange({
  title: 'Throws',
  run(ctx) { const nothing = null; nothing.name; },
});
");
        assert_eq!(ran.problems.len(), 1);
        assert_eq!(ran.problems[0].module, "watch");
        assert!(ran.problems[0].line.is_some(), "{:?}", ran.problems);
        assert!(
            ran.problems[0].message.contains("null"),
            "{}",
            ran.problems[0].message
        );
    }

    #[test]
    fn a_host_write_error_throws_in_the_rule() {
        let ran = run("import { onChange } from 'prostor';
export default onChange({
  title: 'Writes',
  run(ctx) { ctx.issue.summary = 'Rewritten'; },
});
");
        assert_eq!(ran.problems.len(), 1);
        assert!(
            ran.problems[0].message.contains("no writing summary"),
            "{}",
            ran.problems[0].message
        );
    }

    #[test]
    fn the_wall_clock_limit_stops_a_run() {
        let compiled = compiled(
            "import { onChange } from 'prostor';
export default onChange({
  title: 'Endless',
  run(ctx) { while (true) {} },
});
",
        );
        let ran = execute(
            Rc::new(RunHost),
            &compiled,
            "watch",
            Limits::default().with_execution(std::time::Duration::from_millis(100)),
        );
        assert!(
            ran.problems
                .iter()
                .any(|problem| problem.message.contains("wall-clock limit")),
            "{:?}",
            ran.problems
        );
    }

    #[test]
    fn every_dates_binding_carries_a_doc_string() {
        let foreign = crate::foreign_name();
        for (name, doc) in crate::declare::DATES_BINDINGS {
            assert!(
                doc.len() > 40,
                "the dates binding {name} needs a doc string the typings can generate from"
            );
            assert!(!doc.contains(foreign.as_str()), "our vocabulary is ours");
        }
    }

    #[test]
    fn periods_parse_and_print_in_the_dates_module() {
        let ran = run("import { onChange } from 'prostor';
import { period, periodText } from 'prostor/dates';
export default onChange({
  title: 'Periods',
  run(ctx) {
    ctx.message('two', { ms: period('2w4d3h15m'), fifteen: periodText(15 * 60_000 + 30_000),
                         back: periodText(period('1h30m')), none: periodText(0) });
  },
});
");
        assert!(ran.problems.is_empty(), "{:?}", ran.problems);
        assert_eq!(
            ran.messages[0].1,
            json!({ "ms": 1_566_900_000, "fifteen": "15m30s", "back": "1h30m", "none": "0s" })
        );
    }

    #[test]
    fn a_secret_setting_never_becomes_text() {
        let ran = run("import { onChange } from 'prostor';
export default onChange({
  title: 'Secrets',
  run(ctx) {
    const token = ctx.settings.get('token');
    ctx.message('mask', { text: '' + token, joined: `bearer ${token}` });
  },
});
");
        assert!(ran.problems.is_empty(), "{:?}", ran.problems);
        assert_eq!(
            ran.messages[0].1,
            json!({ "text": "***", "joined": "bearer ***" })
        );
    }

    #[test]
    fn every_ctx_binding_carries_a_doc_string() {
        assert!(!CTX_BINDINGS.is_empty());
        let foreign = crate::foreign_name();
        for (name, doc) in CTX_BINDINGS {
            assert!(!name.is_empty(), "a ctx binding without a name");
            assert!(
                doc.len() > 40,
                "the ctx binding {name} needs a doc string the typings can generate from"
            );
            assert!(!doc.contains(foreign.as_str()), "our vocabulary is ours");
        }
    }
}
