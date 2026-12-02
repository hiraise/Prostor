//! The on-change engine (§6.2, AUT-002, AUT-032, AUT-034–AUT-036): runs the attached, enabled
//! on-change rules of the projects the transaction touched, over the journal it accumulated, to
//! a fixpoint. One pass runs the projects' rules in their stored order; a rule re-runs only on
//! changes since its last run; writes a rule makes go through [`write`] — the same store calls
//! as the field use case, no rights check, `origin = rule`, the triggering actor as author —
//! and feed the journal for the next pass. Caps end everything: 10 passes, 200 executions, the
//! sandbox's 3 minutes per execution; over them the transaction rolls back, the first blocking
//! message reaches the client and the chain lands in the rule log (on a connection of its own,
//! so a rollback cannot take it).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use prostor_domain::FieldId;
use prostor_domain::IssueId;
use prostor_domain::ProjectId;
use prostor_domain::access::Access;
use prostor_domain::access::permission::Permission;
use prostor_domain::automation::names;
use prostor_domain::automation::requirements::Resolution;
use prostor_domain::comments as comment_rules;
use prostor_domain::fields::FieldKind;
use prostor_domain::files as file_rules;
use prostor_domain::issues::history::{ChangeKind, CommentEvent, Origin, Record};
use prostor_domain::issues::values::{self as domain_values, Input, Value};
use prostor_markup::Profile;
use prostor_script::Host as ScriptHost;
use prostor_script::Level as LogLevel;
use prostor_script::{self as script, Limits};
use prostor_store::PgPool;
use prostor_store::attachments as store_attachments;
use prostor_store::automation as store;
use prostor_store::boards::{self as store_boards};
use prostor_store::comments as store_comments;
use prostor_store::groups as store_groups;
use prostor_store::issue_history::Author;
use prostor_store::issues::{self, Issue};
use prostor_store::links as store_links;
use prostor_store::projects::{self as store_projects, Project};
use prostor_store::roles as store_roles;
use prostor_store::saved_searches as store_searches;
use prostor_store::sessions as store_sessions;
use prostor_store::settings as store_settings;
use prostor_store::tags as store_tags;
use prostor_store::time as store_time;
use prostor_store::time::entries as store_time_entries;
use prostor_store::users;
use prostor_store::value_sets;
use serde_json::Value as Json;
use serde_json::json;
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::Error;
use crate::issues::values::{self as issue_values, ProjectField, ProjectFields};
use crate::live::Batch;
use crate::rules::{Message, SaidBy};
use crate::time::entries::{self as time_entries, Named, RuleAdd, RuleEdit};

use super::journal::{self, Flags, Journal};
use super::webhooks::{WebhookQueued, WebhookToken};

/// The fixpoint's caps (§6.2): over either is a full rollback with a diagnostic.
pub const MAX_PASSES: usize = 10;
pub const MAX_EXECUTIONS: usize = 200;

/// How much of a file's content a rule may read: per file and per run (§4.3). Past the per-file
/// cap the read answers `tooLarge`; past the run's, the rest does too.
const CONTENT_EACH: i64 = 256 * 1024;
const CONTENT_TOTAL: i64 = 1024 * 1024;

/// The most bytes a script may attach at once (§4.3): the web's upload ceiling.
const SCRIPT_FILE_MAX: usize = 10 * 1024 * 1024;

/// One buffered console line of an execution, waiting for the rule log.
pub(super) type Line = (String, String);

/// Runs the engine over the journal inside the caller's transaction. The zero-rule path is one
/// indexed read per touched project (`store::on_change_modules`); a journal nothing fed walks
/// away without touching the database. `messages` collects what the rules said into the use
/// case's answer (the D-048 shape).
pub async fn run(
    pool: &PgPool,
    conn: &mut PgConnection,
    batch: &mut Batch,
    journal: &mut Journal,
    actor: &Access,
    messages: &mut Vec<Message>,
) -> Result<(), Error> {
    let mut state = Run {
        pool,
        ran_at: HashMap::new(),
        noted: HashMap::new(),
        modules_of: HashMap::new(),
        machines_of: HashMap::new(),
        rows_of: HashMap::new(),
        outcomes: HashMap::new(),
        resolutions: HashMap::new(),
        mailed: std::collections::BTreeSet::new(),
        executions: 0,
    };
    let mut passes = 0;
    loop {
        let pending = state.pending(conn, journal).await?;
        if pending.is_empty() {
            return Ok(());
        }
        passes += 1;
        if passes > MAX_PASSES {
            return Err(state.capped(pool, pending.len()).await);
        }
        for item in pending {
            state.executions += 1;
            if state.executions > MAX_EXECUTIONS {
                return Err(state.capped(pool, 1).await);
            }
            match item {
                Item::Change(pending) => {
                    state
                        .one(conn, batch, journal, actor, messages, pending)
                        .await?;
                }
                Item::Machine(machine) => {
                    state
                        .one_machine(conn, batch, journal, actor, messages, machine)
                        .await?;
                }
            }
        }
    }
}

/// One pass item: an on-change rule over an issue, or the hooks of a machine transition that
/// landed (§7.3) — the machines run first, before the on-change rules of the same change.
enum Item {
    Change(Pending),
    Machine(MachinePending),
}

/// One machine transition the journal noted: which module's machine made it, over which issue,
/// the step itself and its ordinal among that module's notes of the issue (what `noted`
/// counts, so a step runs once).
struct MachinePending {
    module: i64,
    issue: IssueId,
    project: ProjectId,
    ordinal: usize,
    step: super::journal::MachineStep,
}

/// What one pending execution is: a module of a project's order and the issue whose journal
/// entry grew past the module's last run.
struct Pending {
    module: store::OnChangeModule,
    issue: IssueId,
    /// The issue's project, carried so the requirements resolve without the journal at hand.
    project: ProjectId,
    version: u64,
}

/// The engine's per-run state: what each module last saw, the modules and compile snapshots it
/// loaded, and the execution count.
struct Run<'a> {
    pool: &'a PgPool,
    ran_at: HashMap<(i64, IssueId), u64>,
    noted: HashMap<(i64, IssueId), usize>,
    modules_of: HashMap<ProjectId, Vec<store::OnChangeModule>>,
    machines_of: HashMap<ProjectId, Vec<super::machines::Attached>>,
    rows_of: HashMap<i64, Vec<store::ModuleRow>>,
    outcomes: HashMap<i64, std::sync::Arc<script::Outcome>>,
    /// Requirements resolved per module and project (AUT-018): a rule with unmet requirements
    /// is enabled but inactive there, and never runs.
    resolutions: HashMap<(i64, ProjectId), Resolution>,
    /// The addresses already mailed about an issue this run (AUT-051): one email per address
    /// per issue, whatever the passes re-run.
    mailed: std::collections::BTreeSet<(String, IssueId)>,
    executions: usize,
}

impl Run<'_> {
    /// The rules to run in this pass: the machine transitions the journal noted first (§6.2's
    /// order), then the on-change rules in the projects' stored order. A step runs once — the
    /// pass counts what it already handled per module and issue, in note order.
    async fn pending(
        &mut self,
        conn: &mut PgConnection,
        journal: &Journal,
    ) -> crate::Result<Vec<Item>> {
        let mut pending = Vec::new();
        for (issue, entry) in journal.issues() {
            let mut counts: HashMap<i64, usize> = HashMap::new();
            for step in entry.machine_steps() {
                let ordinal = counts.entry(step.module).or_insert(0);
                let seen = self.noted.get(&(step.module, issue)).copied().unwrap_or(0);
                if *ordinal >= seen {
                    pending.push(Item::Machine(MachinePending {
                        module: step.module,
                        issue,
                        project: entry.project,
                        ordinal: *ordinal,
                        step: step.clone(),
                    }));
                }
                *ordinal += 1;
            }
            let modules = self.modules(conn, entry.project).await?.to_vec();
            for module in &modules {
                // AUT-004: a removal fires only the rules that opted in (`onRemove`); the
                // default is change-only. A removal notes no machine step of its own — only
                // a field change before it in the same transaction does.
                if entry.flags.removed {
                    let outcome = self.outcome(conn, module.set_id).await?;
                    let opted = outcome
                        .declarations
                        .get(&module.module_name)
                        .is_some_and(|declaration| declaration.on_remove);
                    if !opted {
                        continue;
                    }
                }
                let seen = self.ran_at.get(&(module.module_id, issue));
                if seen.is_none_or(|seen| *seen < entry.version) {
                    pending.push(Item::Change(Pending {
                        module: module.clone(),
                        issue,
                        project: entry.project,
                        version: entry.version,
                    }));
                }
            }
        }
        Ok(pending)
    }

    /// One project's attached, enabled on-change modules, read once per run.
    async fn modules(
        &mut self,
        conn: &mut PgConnection,
        project: ProjectId,
    ) -> Result<&[store::OnChangeModule], Error> {
        // Not `entry`: the load awaits, and the borrowed entry would cross it.
        match self.modules_of.entry(project) {
            std::collections::hash_map::Entry::Occupied(_) => {}
            std::collections::hash_map::Entry::Vacant(slot) => {
                let found = store::on_change_modules(&mut *conn, project).await?;
                slot.insert(found);
            }
        }
        Ok(self.modules_of[&project].as_slice())
    }

    /// One project's attached machines, read once per run (§7.3).
    async fn machines(
        &mut self,
        conn: &mut PgConnection,
        project: ProjectId,
    ) -> Result<&[super::machines::Attached], Error> {
        match self.machines_of.entry(project) {
            std::collections::hash_map::Entry::Occupied(_) => {}
            std::collections::hash_map::Entry::Vacant(slot) => {
                let found = super::machines::of(&mut *conn, project).await?;
                slot.insert(found);
            }
        }
        Ok(self.machines_of[&project].as_slice())
    }

    /// The hooks of one machine transition the journal noted (§7.3): exit → transition
    /// action → enter, their writes applying as the rule writes do; then the transition
    /// timers follow the state the issue now holds. The machine may be gone or inactive —
    /// detached, switched off, its governed field no longer there — in which case nothing
    /// runs and the note stays handled.
    async fn one_machine(
        &mut self,
        conn: &mut PgConnection,
        batch: &mut Batch,
        journal: &mut Journal,
        actor: &Access,
        messages: &mut Vec<Message>,
        pending: MachinePending,
    ) -> Result<(), Error> {
        let MachinePending {
            module,
            issue,
            project,
            ordinal,
            step,
        } = pending;
        let machines = self.machines(conn, project).await?.to_vec();
        self.noted.insert((module, issue), ordinal + 1);
        let Some(attached) = machines.iter().find(|found| found.rule.module == module) else {
            return Ok(());
        };
        let Some(compiled) = attached.outcome.compiled.as_ref() else {
            return Ok(());
        };
        let fields = issue_values::of_project(&mut *conn, project).await?;
        if !fields
            .0
            .iter()
            .any(|field| super::machines::governs(&attached.machine, field))
        {
            return Ok(());
        }
        let resolution = Resolution::default();
        let snapshot =
            Snapshot::build(conn, attached.rule.set, issue, journal, &resolution, actor).await?;
        let held = super::machines::held_names(&mut *conn, &snapshot.issue, &fields).await?;
        let picks = super::machines::picks_of(&attached.machine, &held);
        let rule = Rule {
            set: attached.rule.set,
            module,
            name: attached.rule.name.clone(),
            project: None,
            label: Label {
                set: attached.rule.label.set.clone(),
                module: attached.rule.label.module.clone(),
            },
        };
        let call = Call::Hooks {
            picks,
            exit: step.from.clone(),
            action: step.name.clone(),
            enter: step.to.clone(),
        };
        fire(
            self.pool,
            conn,
            batch,
            journal,
            actor,
            messages,
            &rule,
            compiled,
            snapshot,
            &call,
            &mut self.mailed,
        )
        .await?;
        super::machines::rearm(
            conn,
            attached,
            issue,
            project,
            step.from.as_deref(),
            &step.to,
            &held,
        )
        .await?;
        Ok(())
    }

    /// The set's compiled snapshot through the service's cache (2.3a-2's `compile_of`).
    async fn outcome(
        &mut self,
        conn: &mut PgConnection,
        set: i64,
    ) -> Result<std::sync::Arc<script::Outcome>, Error> {
        if let Some(hit) = self.outcomes.get(&set) {
            return Ok(std::sync::Arc::clone(hit));
        }
        let rows = self.rows(conn, set).await?;
        let outcome = super::compile_of(set, rows);
        self.outcomes.insert(set, std::sync::Arc::clone(&outcome));
        Ok(outcome)
    }

    async fn rows(
        &mut self,
        conn: &mut PgConnection,
        set: i64,
    ) -> Result<&[store::ModuleRow], Error> {
        match self.rows_of.entry(set) {
            std::collections::hash_map::Entry::Occupied(_) => {}
            std::collections::hash_map::Entry::Vacant(slot) => {
                let found = store::modules(&mut *conn, set).await?;
                slot.insert(found);
            }
        }
        Ok(self.rows_of[&set].as_slice())
    }

    /// The module's requirements in the issue's project, resolved once per run. A module
    /// without declarations resolves to nothing.
    async fn requirements(
        &mut self,
        conn: &mut PgConnection,
        declarations: &BTreeMap<String, script::Declaration>,
        module: &store::OnChangeModule,
        project: ProjectId,
    ) -> Result<&Resolution, Error> {
        let key = (module.module_id, project);
        if let std::collections::hash_map::Entry::Vacant(slot) = self.resolutions.entry(key) {
            let resolved = match declarations.get(&module.module_name) {
                Some(declaration) if !declaration.requirements.is_empty() => {
                    super::needs::one(conn, &declaration.requirements, project).await?
                }
                _ => Resolution::default(),
            };
            slot.insert(resolved);
        }
        Ok(&self.resolutions[&key])
    }

    /// One execution: snapshot, run, log, then apply what the rule wrote. A blocking check
    /// (AUT-034), an unhandled error or a crossed limit ends the transaction with the message;
    /// the chain goes to the rule log on the pool's own connection first.
    async fn one(
        &mut self,
        conn: &mut PgConnection,
        batch: &mut Batch,
        journal: &mut Journal,
        actor: &Access,
        messages: &mut Vec<Message>,
        item: Pending,
    ) -> Result<(), Error> {
        let outcome = self.outcome(conn, item.module.set_id).await?;
        let Some(compiled) = outcome.compiled.as_ref() else {
            // Attach and enabling refuse a set that does not compile (AUT-014); a save that
            // broke it after that leaves nothing to run.
            self.ran_at
                .insert((item.module.module_id, item.issue), item.version);
            return Ok(());
        };
        // AUT-018: a rule whose requirements the project does not meet is enabled but inactive
        // there — skipped without a run, its needs on show in the tab and the admin area.
        let resolution = self
            .requirements(conn, &outcome.declarations, &item.module, item.project)
            .await?;
        if !resolution.unmet.is_empty() {
            self.ran_at
                .insert((item.module.module_id, item.issue), item.version);
            return Ok(());
        }
        let snapshot = Snapshot::build(
            conn,
            item.module.set_id,
            item.issue,
            journal,
            resolution,
            actor,
        )
        .await?;
        let rule = Rule {
            set: item.module.set_id,
            module: item.module.module_id,
            name: item.module.module_name.clone(),
            project: None,
            label: Label {
                set: item.module.set_machine_name.clone(),
                module: item.module.module_name.clone(),
            },
        };
        fire(
            self.pool,
            conn,
            batch,
            journal,
            actor,
            messages,
            &rule,
            compiled,
            snapshot,
            &Call::Script,
            &mut self.mailed,
        )
        .await?;
        self.ran_at
            .insert((item.module.module_id, item.issue), item.version);
        Ok(())
    }

    /// The diagnostic of a crossed cap (AUT-036): the client sees what crossed; the log keeps
    /// the count.
    async fn capped(&self, pool: &PgPool, left: usize) -> Error {
        for (set, rows) in &self.rows_of {
            for row in rows {
                persist(
                    pool,
                    *set,
                    row.id,
                    vec![(
                        "error".to_owned(),
                        format!(
                            "the automation loop crossed its limits: {} executions, {} changes \
                             still pending — everything rolled back",
                            self.executions, left
                        ),
                    )],
                )
                .await;
            }
        }
        Error::Refused(
            format!(
                "the automation rules crossed their loop limits ({} passes, {} executions): \
                 everything was rolled back",
                MAX_PASSES, self.executions
            )
            .into(),
        )
    }
}

/// Writes the buffered lines of a failed execution to the rule log on the pool's own
/// connection: the transaction is rolling back, and the chain must stay (§6.2). Best effort —
/// a logging failure never hides the real one.
async fn persist(pool: &PgPool, set: i64, module: i64, lines: Vec<Line>) {
    let Ok(mut conn) = pool.acquire().await else {
        return;
    };
    for (level, message) in lines {
        let _ = store::append_log(&mut conn, set, module, None, &level, &message).await;
    }
}

/// Who a rule's records speak of: the rule acted, the triggering actor is named (§3.12, §6.2).
fn rule_author(actor: &Access) -> Author {
    Author {
        user: actor.user(),
        origin: Origin::Rule,
        silent: false,
    }
}

/// A rule's identity in messages and refusals.
#[derive(Debug, Clone)]
pub(crate) struct Label {
    pub set: String,
    pub module: String,
}

impl std::fmt::Display for Label {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.set, self.module)
    }
}

/// One rule as the executions speak of it: the set and the module by id, the label the log
/// and the refusals name, and the project the log lines belong to — `None` for the engine's
/// passes, whose journal spans the projects a transaction touched.
#[derive(Debug, Clone)]
pub(crate) struct Rule {
    pub set: i64,
    pub module: i64,
    pub name: String,
    pub project: Option<ProjectId>,
    pub label: Label,
}

/// What one sandbox visit runs: the rule's own `guard`/`run`, or the hooks of a machine
/// transition that landed (§7.3) — exit → transition action → enter.
pub(super) enum Call {
    Script,
    /// An action rule's run (§7.4): the value the dialog collected reaches `ctx.input`, the
    /// entity it runs over `ctx.target`.
    Action {
        input: Option<Json>,
        target: Json,
        silent: bool,
    },
    Hooks {
        /// The selector value that picked the machine's shape.
        picks: Option<String>,
        exit: Option<String>,
        action: Option<String>,
        enter: String,
    },
}

/// One rule over one issue on a built snapshot: the run in the sandbox, its verdict, its
/// console lines and what it wrote. A blocking check (AUT-034), an unhandled error or a
/// crossed limit ends the transaction with the message, the chain in the rule log on the
/// pool's own connection first; what the rule wrote applies inside the transaction, as
/// trusted writes, and feeds the journal for the next pass. The engine's passes and the
/// scheduled runs of §7.2 both come here.
#[allow(clippy::too_many_arguments)]
async fn fire(
    pool: &PgPool,
    conn: &mut PgConnection,
    batch: &mut Batch,
    journal: &mut Journal,
    actor: &Access,
    messages: &mut Vec<Message>,
    rule: &Rule,
    compiled: &script::Compiled,
    snapshot: Snapshot,
    call: &Call,
    mailed: &mut std::collections::BTreeSet<(String, IssueId)>,
) -> Result<bool, Error> {
    let label = &rule.label;
    // The sandbox and its host are single-threaded (`Rc`): everything they own is taken back
    // before the first await, so the engine's future stays `Send`. The people, projects,
    // tags and boards domains (§4.4) ask the database from inside the run, over a pooled
    // connection of the host's own — legal only inside `block_in_place`, which parks the
    // worker so the queries the host drives cannot deadlock the runtime. Rules without
    // those calls wait on nothing; the connection returns to the pool with the host.
    let bridge = pool.acquire().await.map_err(|error| {
        Error::Internal(format!(
            "the automation bridge could not get a database connection: {error}"
        ))
    })?;
    let (ran, lines, queue, snapshot) = tokio::task::block_in_place(|| {
        let host = Rc::new(match call {
            Call::Action {
                input,
                target,
                silent,
            } => RunHost::new(
                snapshot,
                OffsetDateTime::now_utc(),
                bridge,
                tokio::runtime::Handle::current(),
            )
            .of_action(input.clone(), target.clone(), *silent),
            _ => RunHost::new(
                snapshot,
                OffsetDateTime::now_utc(),
                bridge,
                tokio::runtime::Handle::current(),
            ),
        });
        let ran = match call {
            // An action runs as any rule does: the guard first, then the run — its extras
            // reach the ctx through the host.
            Call::Script | Call::Action { .. } => script::exec::execute(
                Rc::clone(&host) as Rc<dyn ScriptHost>,
                compiled,
                &rule.name,
                Limits::default(),
            ),
            Call::Hooks {
                picks,
                exit,
                action,
                enter,
            } => script::exec::transition(
                Rc::clone(&host) as Rc<dyn ScriptHost>,
                compiled,
                &rule.name,
                picks.as_deref(),
                exit.as_deref(),
                action.as_deref(),
                enter,
                Limits::default(),
            ),
        };
        let lines = host.take_lines();
        let queue = host.take_queue();
        let snapshot = match Rc::try_unwrap(host) {
            Ok(host) => host.into_snapshot(),
            Err(_) => unreachable!("the execution held the only reference"),
        };
        (ran, lines, queue, snapshot)
    });
    if let Some(blocked) = &ran.blocked {
        let mut chain = lines.clone();
        chain.push(("error".to_owned(), format!("blocked by {label}: {blocked}")));
        persist(pool, rule.set, rule.module, chain).await;
        return Err(Error::Refused(blocked.clone().into()));
    }
    if ran.skipped {
        // The guard answered false (§7.4): nothing ran, nothing applies — the console lines
        // of the attempt still land, for what the guard itself printed.
        for (level, message) in &lines {
            store::append_log(
                &mut *conn,
                rule.set,
                rule.module,
                rule.project,
                level,
                message,
            )
            .await?;
        }
        return Ok(true);
    }
    if let Some(problem) = ran.problems.first() {
        let mut chain = lines.clone();
        chain.push((
            "error".to_owned(),
            format!(
                "the rule {label} failed at line {:?}: {}",
                problem.line, problem.message
            ),
        ));
        persist(pool, rule.set, rule.module, chain).await;
        return Err(Error::Refused(
            format!(
                "the rule {} of the set {} failed: {}",
                rule.name, rule.label.set, problem.message
            )
            .into(),
        ));
    }
    // The run went well: its console lines land in the log inside the transaction.
    for (level, message) in &lines {
        store::append_log(
            &mut *conn,
            rule.set,
            rule.module,
            rule.project,
            level,
            message,
        )
        .await?;
    }
    for (code, params) in &ran.messages {
        messages.push(Message {
            by: SaidBy::Script {
                set: label.set.clone(),
                module: label.module.clone(),
            },
            code: code.clone(),
            params: params
                .as_object()
                .map(|map| {
                    map.iter()
                        .map(|(key, value)| (key.clone(), param_text(value)))
                        .collect()
                })
                .unwrap_or_default(),
        });
    }
    // What the rule wrote applies inside the same transaction, as trusted writes.
    apply(
        pool,
        conn,
        batch,
        journal,
        actor,
        rule,
        &snapshot,
        &queue,
        &mut Sink {
            label,
            mailed,
            messages,
        },
    )
    .await?;
    Ok(false)
}

/// One action run (§7.4, 2.3c-3) over a built snapshot: the same fire, with the input and the
/// target the action's ctx answers, and whether its command was silent. Answers whether the
/// guard skipped the run.
#[allow(clippy::too_many_arguments)]
pub(super) async fn fire_action(
    pool: &PgPool,
    conn: &mut PgConnection,
    batch: &mut Batch,
    journal: &mut Journal,
    actor: &Access,
    messages: &mut Vec<Message>,
    rule: &Rule,
    compiled: &script::Compiled,
    snapshot: Snapshot,
    input: Option<Json>,
    target: Json,
    silent: bool,
    mailed: &mut std::collections::BTreeSet<(String, IssueId)>,
) -> Result<bool, Error> {
    // Boxed: an action's writes can queue a command whose apply runs another action, and the
    // cycle needs one boxed link to stay a finite future (the `write_once` idiom).
    Box::pin(fire(
        pool,
        conn,
        batch,
        journal,
        actor,
        messages,
        rule,
        compiled,
        snapshot,
        &Call::Action {
            input,
            target,
            silent,
        },
        mailed,
    ))
    .await
}

/// Runs only an action's guard over a built snapshot (AUT-007): offering the word must not run
/// the rule. The bridge the host asks of the pool mirrors `fire`.
pub(super) async fn guard_of(
    pool: &PgPool,
    compiled: &script::Compiled,
    module: &str,
    snapshot: Snapshot,
) -> Result<script::Guarded, Error> {
    let bridge = pool.acquire().await.map_err(|error| {
        Error::Internal(format!(
            "the automation bridge could not get a database connection: {error}"
        ))
    })?;
    let verdict = tokio::task::block_in_place(|| {
        let host = Rc::new(RunHost::new(
            snapshot,
            OffsetDateTime::now_utc(),
            bridge,
            tokio::runtime::Handle::current(),
        ));
        script::exec::guard(
            Rc::clone(&host) as Rc<dyn ScriptHost>,
            compiled,
            module,
            Limits::default(),
        )
    });
    Ok(verdict)
}

/// One scheduled execution (§7.1–§7.2, AUT-005): the rule over the issue as the automation
/// account, then the on-change rules of the project over what it wrote — one transaction, the
/// issue's own, under the run's traces (AUT-006). A failure rolls that issue back and comes
/// back as the text for the job's results; the console lines reached the log already. An
/// issue that moved out of the project, or whose project is archived, is left alone.
pub(super) async fn scheduled(
    pool: &PgPool,
    rule: &Rule,
    project: ProjectId,
    outcome: &script::Outcome,
    issue: IssueId,
    system: &Access,
    traces: super::traces::Traces,
) -> Result<(), String> {
    fn rollback(error: impl std::fmt::Display) -> String {
        error.to_string()
    }
    super::traces::with(traces, async move {
        let mut tx = pool.begin().await.map_err(rollback)?;
        let mut batch = Batch::new();
        let walked = within_scheduled(
            pool, &mut tx, &mut batch, rule, project, outcome, issue, system,
        )
        .await;
        match walked {
            Ok(()) => {
                batch.publish(&mut tx).await.map_err(rollback)?;
                tx.commit().await.map_err(rollback)?;
                Ok(())
            }
            Err(error) => Err(error.to_string()),
        }
    })
    .await
}

#[allow(clippy::too_many_arguments)]
async fn within_scheduled(
    pool: &PgPool,
    conn: &mut PgConnection,
    batch: &mut Batch,
    rule: &Rule,
    project: ProjectId,
    outcome: &script::Outcome,
    issue: IssueId,
    system: &Access,
) -> Result<(), Error> {
    let Some(row) = issues::lock(conn, issue).await? else {
        return Ok(());
    };
    // Listed by the walk and gone from the project since, or in an archived one (PRJ-062's
    // guard, the same as every rule write): nothing to run.
    if row.project_id != project
        || store_projects::get(&mut *conn, project)
            .await?
            .is_some_and(|found| found.is_archived())
    {
        return Ok(());
    }
    let Some(compiled) = outcome.compiled.as_ref() else {
        return Err(Error::Internal(
            "a scheduled rule ran from a set that does not compile".to_owned(),
        ));
    };
    // AUT-018: a rule whose requirements the project does not meet is enabled but inactive
    // there — the run passes it by, as the engine's passes do.
    let resolution = match outcome.declarations.get(&rule.name) {
        Some(declaration) if !declaration.requirements.is_empty() => {
            super::needs::one(conn, &declaration.requirements, project).await?
        }
        _ => Resolution::default(),
    };
    if !resolution.unmet.is_empty() {
        return Ok(());
    }
    let mut journal = Journal::new();
    let mut messages = Vec::new();
    let mut mailed = std::collections::BTreeSet::new();
    let snapshot = Snapshot::build(conn, rule.set, row.id, &journal, &resolution, system).await?;
    fire(
        pool,
        conn,
        batch,
        &mut journal,
        system,
        &mut messages,
        rule,
        compiled,
        snapshot,
        &Call::Script,
        &mut mailed,
    )
    .await?;
    // What the rule wrote feeds the on-change rules of the project, to a fixpoint (§6.2).
    crate::automation::run(pool, conn, batch, &mut journal, system, &mut messages).await?;
    // What the rules said has no answer to ride in a scheduled run: the log keeps it.
    for message in &messages {
        let params: Vec<String> = message
            .params
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        store::append_log(
            conn,
            rule.set,
            rule.module,
            rule.project,
            "info",
            &format!("{} says {}: {}", rule.label, message.code, params.join(" ")),
        )
        .await?;
    }
    Ok(())
}

fn param_text(value: &Json) -> String {
    match value {
        Json::String(text) => text.clone(),
        Json::Null => String::new(),
        other => other.to_string(),
    }
}

// --- the trusted writes (AUT-035, §6.2) ---

/// Changes one field of an issue the way a rule does (§6.2): the same store calls as the field
/// use case and [`crate::rules::write`], but no rights check — rules act for the project — and
/// with the rule, not the person, as the origin; the triggering actor is the author. A field
/// that may not be empty is never cleared: for a script that is an error, not a skip —
/// required-field assertions roll back (§6.2).
#[allow(clippy::too_many_arguments)]
pub async fn write(
    pool: &PgPool,
    conn: &mut PgConnection,
    batch: &mut Batch,
    journal: &mut Journal,
    actor: &Access,
    issue: &Issue,
    field: &ProjectField,
    new: Option<&Value>,
    label: &Label,
) -> Result<Vec<Record>, Error> {
    let records = write_once(pool, conn, batch, journal, actor, issue, field, new, label).await?;
    // A rule's selector change resets foreign states like a user's (§7.3, AUT-012).
    if !records.is_empty() {
        super::machines::reselect(pool, conn, batch, journal, actor, issue, field).await?;
    }
    Ok(records)
}

/// [`write`] without the selector reset — the reset itself writes through here, so the
/// recursion a machine selecting on its own governed field would try stays a plain error
/// instead of an unboxed cycle.
#[allow(clippy::too_many_arguments)]
pub(super) async fn write_once(
    pool: &PgPool,
    conn: &mut PgConnection,
    batch: &mut Batch,
    journal: &mut Journal,
    actor: &Access,
    issue: &Issue,
    field: &ProjectField,
    new: Option<&Value>,
    label: &Label,
) -> Result<Vec<Record>, Error> {
    if new.is_none() && !field.attached.can_be_empty {
        return Err(Error::Refused(
            format!(
                "the rule {label} cannot clear the field {}, which may not be empty",
                field.field.name
            )
            .into(),
        ));
    }
    // A field computed from the time entries is never a rule's write (TIME-039): skipped, as
    // the behaviors skip it; `apply` says so in the rule log for a script's write.
    if field.kind.kind == FieldKind::Duration
        && crate::time::tracking::is_computed(
            &mut *conn,
            issue.project_id,
            field.id(),
            field.field.builtin.as_deref(),
        )
        .await?
    {
        return Ok(Vec::new());
    }
    // A governed field takes only declared transitions, from a rule like from anyone (§7.3).
    let governed = !issue.is_draft()
        && !field.kind.multi
        && matches!(field.kind.kind, FieldKind::State | FieldKind::Enum);
    if governed {
        let fields = issue_values::of_project(&mut *conn, issue.project_id).await?;
        let held_now = issue_values::of_issue(&mut *conn, issue, &fields).await?;
        let names = issue_values::value_names(
            &mut *conn,
            field.kind.kind,
            &[held_now.get(&field.id()), new],
        )
        .await?;
        let name_of = |value: Option<&Value>| -> Option<String> {
            value
                .and_then(|value| value.refs().first())
                .and_then(|id| names.get(id).cloned())
        };
        let held = super::machines::held_names(&mut *conn, issue, &fields).await?;
        let verdict = super::machines::gate(
            pool,
            conn,
            actor,
            issue,
            field,
            name_of(held_now.get(&field.id())).as_deref(),
            name_of(new).as_deref(),
            &held,
        )
        .await?;
        for step in verdict.steps {
            journal.note(issue, step);
        }
    }
    // PRJ-062's guard, the same as the built-in behaviors': an archived project is read-only.
    if store_projects::get(&mut *conn, issue.project_id)
        .await?
        .is_some_and(|project| project.is_archived())
    {
        return Ok(Vec::new());
    }
    let fields = issue_values::of_project(&mut *conn, issue.project_id).await?;
    let held = issue_values::of_issue(&mut *conn, issue, &fields).await?;
    let old = held.get(&field.id()).cloned();
    let mut records = Vec::new();
    let Some(record) = issue_values::write(&mut *conn, issue.id, field, old.as_ref(), new).await?
    else {
        return Ok(records);
    };
    records.push(record);
    let mut held = held;
    match new {
        Some(value) => {
            held.insert(field.id(), value.clone());
        }
        None => {
            held.remove(&field.id());
        }
    }
    if field.kind.kind == FieldKind::State {
        records.extend(
            issue_values::settle_resolution(
                &mut *conn,
                issue,
                &fields,
                &held,
                OffsetDateTime::now_utc(),
            )
            .await?,
        );
    }
    if !records.is_empty() {
        crate::issues::finish_change(
            &mut *conn,
            batch,
            issue,
            rule_author(actor),
            &records,
            &[],
            journal,
        )
        .await?;
    }
    Ok(records)
}

/// Applies what one rule's run queued, in the order the rule wrote it. Each write joins the
/// transaction with its own history record and live event, and feeds the journal for the next
/// pass.
/// What applying one rule's queue collects into: the set's name for messages, the dedupe of
/// the letters, and the answer's message list.
struct Sink<'a> {
    label: &'a Label,
    mailed: &'a mut std::collections::BTreeSet<(String, IssueId)>,
    messages: &'a mut Vec<Message>,
}

#[allow(clippy::too_many_arguments)]
async fn apply(
    pool: &PgPool,
    conn: &mut PgConnection,
    batch: &mut Batch,
    journal: &mut Journal,
    actor: &Access,
    rule: &Rule,
    snapshot: &Snapshot,
    queue: &[Queued],
    sink: &mut Sink<'_>,
) -> Result<(), Error> {
    let Sink {
        label,
        mailed,
        messages,
    } = sink;
    // A duration a rule writes is read with the instance's schedule: one read per run.
    let schedule = crate::time::schedule(&mut *conn).await?;
    for queued in queue {
        match queued {
            Queued::Summary(text) => {
                let new = prostor_domain::issues::summary(text, !snapshot.issue.is_draft())
                    .map_err(|r| refused(label, "summary", &r.message))?;
                if let Some(record) =
                    Record::text(ChangeKind::Summary, &snapshot.issue.summary, &new)
                {
                    // The description stands: re-render it, as `set_texts` writes the whole
                    // rendered column set with the summary.
                    let rendered = crate::text::prepare(
                        &mut *conn,
                        &snapshot.issue.description,
                        Profile::Full,
                    )
                    .await?;
                    issues::set_texts(
                        &mut *conn,
                        snapshot.issue.id,
                        &new,
                        &snapshot.issue.description,
                        &rendered,
                    )
                    .await?;
                    crate::issues::finish_change(
                        &mut *conn,
                        batch,
                        &snapshot.issue,
                        rule_author(actor),
                        std::slice::from_ref(&record),
                        &[],
                        journal,
                    )
                    .await?;
                }
            }
            Queued::Description(text) => {
                let new = prostor_domain::issues::description(text)
                    .map_err(|r| refused(label, "description", &r.message))?;
                if let Some(record) =
                    Record::text(ChangeKind::Description, &snapshot.issue.description, &new)
                {
                    let rendered = crate::text::prepare(&mut *conn, &new, Profile::Full).await?;
                    issues::set_texts(
                        &mut *conn,
                        snapshot.issue.id,
                        &snapshot.issue.summary,
                        &new,
                        &rendered,
                    )
                    .await?;
                    crate::issues::finish_change(
                        &mut *conn,
                        batch,
                        &snapshot.issue,
                        rule_author(actor),
                        std::slice::from_ref(&record),
                        &[],
                        journal,
                    )
                    .await?;
                }
            }
            Queued::Field { field, mode, value } => {
                let Some(project_field) = snapshot.fields.get(*field).cloned() else {
                    continue;
                };
                let input = resolve(
                    conn,
                    &project_field,
                    value,
                    snapshot.value_aliases_of(&project_field),
                )
                .await
                .map_err(|message| Error::Refused(format!("the rule {label}: {message}").into()))?;
                let held =
                    issue_values::of_issue(&mut *conn, &snapshot.issue, &snapshot.fields).await?;
                let old = held.get(field).cloned();
                let new = match mode {
                    Mode::Set => domain_values::parse(project_field.kind, input, schedule)
                        .map_err(|r| refused(label, &project_field.field.name, &r.message))?,
                    Mode::Add | Mode::Remove => {
                        let ids = input
                            .map(|input| match input {
                                Input::Ids(ids) => ids,
                                _ => Vec::new(),
                            })
                            .unwrap_or_default();
                        let changed = match mode {
                            Mode::Add => domain_values::add(old.as_ref(), &ids),
                            _ => domain_values::remove(old.as_ref(), &ids),
                        };
                        changed.or_else(|| old.clone())
                    }
                };
                // A field computed from the time entries is never a script's write (TIME-039):
                // the write is skipped and the rule log says so.
                if project_field.kind.kind == FieldKind::Duration
                    && crate::time::tracking::is_computed(
                        &mut *conn,
                        snapshot.issue.project_id,
                        project_field.id(),
                        project_field.field.builtin.as_deref(),
                    )
                    .await?
                {
                    store::append_log(
                        &mut *conn,
                        rule.set,
                        rule.module,
                        rule.project,
                        "info",
                        &format!(
                            "the rule {label} skipped the field {}: it is computed from the time entries",
                            project_field.field.name
                        ),
                    )
                    .await?;
                } else {
                    write(
                        pool,
                        &mut *conn,
                        batch,
                        journal,
                        actor,
                        &snapshot.issue,
                        &project_field,
                        new.as_ref(),
                        label,
                    )
                    .await?;
                }
            }
            Queued::IssueField {
                issue,
                name,
                mode,
                value,
            } => {
                // The write lands on another issue's rows, inside this transaction (aut_050's
                // rule): its journal entry grows, so the fixpoint runs that issue's own rules
                // too — the inheritance the subtask sets stand on.
                let target = issues::get(&mut *conn, *issue).await?.ok_or_else(|| {
                    Error::Refused(format!("the rule {label} writes an issue that is gone").into())
                })?;
                let fields = issue_values::of_project(&mut *conn, target.project_id).await?;
                // A declared alias stands for the field of the rule's own project (§4.2: "fields
                // by name or alias"), whatever the project spells it — it is the same row only
                // where the target lies in that project.
                let aliased = snapshot.find_field(name.trim()).map(|field| field.id());
                let field = fields
                    .0
                    .iter()
                    .find(|field| {
                        names::eq_own(field.field.name.trim(), name.trim())
                            || field
                                .field
                                .builtin
                                .as_deref()
                                .is_some_and(|key| names::eq_own(key, name.trim()))
                            || aliased == Some(field.id())
                    })
                    .cloned()
                    .ok_or_else(|| {
                        Error::Refused(
                            format!(
                                "the rule {label}: the project of {} has no field named {name}",
                                target
                                    .number
                                    .map(|number| number.to_string())
                                    .unwrap_or_else(|| target.id.to_string()),
                            )
                            .into(),
                        )
                    })?;
                let set_ids = field.attached.set_id.into_iter().collect::<Vec<_>>();
                let aliases: HashMap<i64, String> = value_sets::get_values(&mut *conn, &set_ids)
                    .await?
                    .into_iter()
                    .map(|value| (value.id, value.name))
                    .collect();
                let input = resolve(
                    conn,
                    &field,
                    value,
                    if aliases.is_empty() {
                        None
                    } else {
                        Some(&aliases)
                    },
                )
                .await
                .map_err(|message| Error::Refused(format!("the rule {label}: {message}").into()))?;
                let held = issue_values::of_issue(&mut *conn, &target, &fields).await?;
                let old = held.get(&field.id()).cloned();
                let new = match mode {
                    Mode::Set => domain_values::parse(field.kind, input, schedule)
                        .map_err(|r| refused(label, &field.field.name, &r.message))?,
                    Mode::Add | Mode::Remove => {
                        let ids = input
                            .map(|input| match input {
                                Input::Ids(ids) => ids,
                                _ => Vec::new(),
                            })
                            .unwrap_or_default();
                        let changed = match mode {
                            Mode::Add => domain_values::add(old.as_ref(), &ids),
                            _ => domain_values::remove(old.as_ref(), &ids),
                        };
                        changed.or_else(|| old.clone())
                    }
                };
                write(
                    pool,
                    &mut *conn,
                    batch,
                    journal,
                    actor,
                    &target,
                    &field,
                    new.as_ref(),
                    label,
                )
                .await?;
            }
            Queued::Link {
                direction,
                added,
                refs,
            } => {
                let kind = snapshot.find_link_type(direction).cloned().ok_or_else(|| {
                    Error::Refused(
                        format!("the rule {label} names no link direction {direction}").into(),
                    )
                })?;
                let side = if names::same(direction, &kind.source_name) {
                    prostor_domain::links::Side::Source
                } else {
                    prostor_domain::links::Side::Target
                };
                for value in refs {
                    let other = resolve_issue(conn, snapshot, value)
                        .await
                        .map_err(|message| {
                            Error::Refused(format!("the rule {label}: {message}").into())
                        })?;
                    if *added {
                        crate::issue_links::add_locked(
                            &mut *conn,
                            batch,
                            actor,
                            Origin::Rule,
                            &snapshot.issue,
                            crate::issue_links::NewLinks {
                                link_type: kind.id,
                                side,
                                issues: vec![other],
                            },
                            false,
                            journal,
                        )
                        .await
                        .map_err(|error| link_error(label, error))?;
                    } else {
                        unlink(
                            conn,
                            batch,
                            journal,
                            actor,
                            &snapshot.issue,
                            kind.id,
                            other,
                            label,
                        )
                        .await?;
                    }
                }
            }
            Queued::CommentAdd { text, author } => {
                let text = comment_rules::text(text, false)
                    .map_err(|r| refused(label, "comment", &r.message))?;
                let who = match author.as_deref() {
                    None => actor.user(),
                    Some(login) => users::find_by_login(&mut *conn, login)
                        .await
                        .map_err(Error::Database)?
                        .map(|found| found.user.id)
                        .ok_or_else(|| {
                            Error::Refused(
                                format!("the rule {label} names no account {login}").into(),
                            )
                        })?,
                };
                let rendered = crate::text::prepare(&mut *conn, &text, Profile::Full).await?;
                let id = store_comments::insert(
                    &mut *conn,
                    &store_comments::NewComment {
                        issue: snapshot.issue.id,
                        author: who,
                        text: &text,
                        rendered: &rendered,
                        audience_users: &[],
                        audience_groups: &[],
                    },
                )
                .await?;
                batch.comment(id, prostor_domain::live::Change::Created);
                let records = vec![Record::comment(CommentEvent::Posted, id)];
                crate::issues::finish_change(
                    &mut *conn,
                    batch,
                    &snapshot.issue,
                    rule_author(actor),
                    &records,
                    &rendered.users,
                    journal,
                )
                .await?;
            }
            Queued::TimeAdd { author, record } => {
                // The rule acts for the project — no rights check. The author is the account
                // it named, an active person, or the system one.
                let who = match author.as_deref() {
                    None => users::find_by_login(&mut *conn, super::SYSTEM_LOGIN)
                        .await?
                        .map(|found| found.user.id)
                        .ok_or_else(|| Error::Internal("the system account is gone".to_owned()))?,
                    Some(login) => {
                        let named = users::find_by_login(&mut *conn, login)
                            .await
                            .map_err(Error::Database)?
                            .map(|found| found.user)
                            .ok_or_else(|| {
                                Error::Refused(
                                    format!("the rule {label} names no account {login}").into(),
                                )
                            })?;
                        if named.is_deleted()
                            || named.is_guest()
                            || named.is_automation()
                            || named.disabled_at.is_some()
                        {
                            return Err(Error::Refused(
                                format!("the rule {label} names no active person {login}").into(),
                            ));
                        }
                        named.id
                    }
                };
                let tracking =
                    tracking_for_rule(&mut *conn, label, snapshot.issue.project_id).await?;
                let added = time_entries::add_as_rule(
                    &mut *conn,
                    actor.user(),
                    Origin::Rule,
                    &snapshot.issue,
                    &tracking,
                    who,
                    record.clone(),
                )
                .await
                .map_err(|error| refused(label, "entry", &time_entries::words(&error)))?;
                time_entries::finish_rule(
                    &mut *conn,
                    batch,
                    actor.user(),
                    &snapshot.issue,
                    std::slice::from_ref(&Record::time_added(added.id)),
                    &added.mentions,
                    &[(added.id, prostor_domain::live::Change::Created)],
                    &added.balances,
                    journal,
                )
                .await?;
            }
            Queued::TimeSet { id, change } => {
                tracking_for_rule(&mut *conn, label, snapshot.issue.project_id).await?;
                let (record, mentions) =
                    time_entries::set_as_rule(&mut *conn, &snapshot.issue, *id, change.clone())
                        .await
                        .map_err(|error| refused(label, "entry", &time_entries::words(&error)))?;
                let records: Vec<Record> = record.into_iter().collect();
                time_entries::finish_rule(
                    &mut *conn,
                    batch,
                    actor.user(),
                    &snapshot.issue,
                    &records,
                    &mentions,
                    &[],
                    &[],
                    journal,
                )
                .await?;
            }
            Queued::TimeRemove { id } => {
                tracking_for_rule(&mut *conn, label, snapshot.issue.project_id).await?;
                if time_entries::remove_as_rule(&mut *conn, actor.user(), &snapshot.issue, *id)
                    .await?
                {
                    time_entries::finish_rule(
                        &mut *conn,
                        batch,
                        actor.user(),
                        &snapshot.issue,
                        std::slice::from_ref(&Record::time_deleted(*id)),
                        &[],
                        &[],
                        &[],
                        journal,
                    )
                    .await?;
                }
            }
            Queued::CommentSet { id, what, value } => {
                let comment = store_comments::lock(&mut *conn, *id)
                    .await?
                    .filter(|comment| {
                        comment.issue_id == snapshot.issue.id && !comment.is_deleted()
                    })
                    .ok_or_else(|| {
                        Error::Refused(
                            format!("the rule {label} names no comment {id} of the issue").into(),
                        )
                    })?;
                match what.as_str() {
                    "text" => {
                        let text = value.as_str().unwrap_or_default();
                        let text = comment_rules::text(text, true)
                            .map_err(|r| refused(label, "comment", &r.message))?;
                        let rendered =
                            crate::text::prepare(&mut *conn, &text, Profile::Full).await?;
                        let record =
                            Record::comment_edited(comment.id, Some((&comment.text, &text)), None);
                        store_comments::update(
                            &mut *conn,
                            comment.id,
                            &text,
                            &rendered,
                            (&comment.audience_users, &comment.audience_groups),
                            actor.user(),
                        )
                        .await?;
                        batch.comment(comment.id, prostor_domain::live::Change::Updated);
                        if let Some(record) = record {
                            crate::issues::finish_change(
                                &mut *conn,
                                batch,
                                &snapshot.issue,
                                rule_author(actor),
                                std::slice::from_ref(&record),
                                &[],
                                journal,
                            )
                            .await?;
                        }
                    }
                    "audience" => {
                        let (users_list, groups_list) =
                            resolve_audience(conn, value).await.map_err(|message| {
                                Error::Refused(format!("the rule {label}: {message}").into())
                            })?;
                        let record = Record::comment_edited(
                            comment.id,
                            None,
                            Some((
                                (&comment.audience_users, &comment.audience_groups),
                                (&users_list, &groups_list),
                            )),
                        );
                        let rendered = prostor_store::content::Rendered {
                            html: comment.html.clone(),
                            users: comment.mentioned_users.clone(),
                            issue_tokens: comment.issue_tokens.clone(),
                            files: comment.file_names.clone(),
                            version: comment.render_version,
                        };
                        store_comments::update(
                            &mut *conn,
                            comment.id,
                            &comment.text,
                            &rendered,
                            (&users_list, &groups_list),
                            actor.user(),
                        )
                        .await?;
                        batch.comment(comment.id, prostor_domain::live::Change::Updated);
                        if let Some(record) = record {
                            crate::issues::finish_change(
                                &mut *conn,
                                batch,
                                &snapshot.issue,
                                rule_author(actor),
                                std::slice::from_ref(&record),
                                &[],
                                journal,
                            )
                            .await?;
                        }
                    }
                    _ => {
                        // `deleted`: a placeholder stays, as the interface's delete leaves one.
                        store_comments::mark_deleted(&mut *conn, comment.id, actor.user()).await?;
                        batch.comment(comment.id, prostor_domain::live::Change::Updated);
                        let record = Record::comment(CommentEvent::Deleted, comment.id);
                        crate::issues::finish_change(
                            &mut *conn,
                            batch,
                            &snapshot.issue,
                            rule_author(actor),
                            std::slice::from_ref(&record),
                            &[],
                            journal,
                        )
                        .await?;
                    }
                }
            }
            Queued::AttachmentAdd {
                name,
                bytes,
                content_type,
                comment,
            } => {
                let files = super::file_store().ok_or_else(|| {
                    Error::Internal("the file store is not configured for automation".to_owned())
                })?;
                // The named comment must be this issue's, and a living one.
                let comment = match comment {
                    Some(id) => {
                        let found = store_comments::lock(&mut *conn, *id)
                            .await?
                            .filter(|comment| {
                                comment.issue_id == snapshot.issue.id && !comment.is_deleted()
                            })
                            .ok_or_else(|| {
                                Error::Refused(
                                    format!("the rule {label} names no comment {id} of the issue")
                                        .into(),
                                )
                            })?;
                        Some(found.id)
                    }
                    None => None,
                };
                let sniffed = file_rules::sniff(bytes);
                let kind = file_rules::Kind::of_content_type(
                    content_type
                        .as_deref()
                        .unwrap_or_else(|| sniffed.content_type()),
                );
                let owned =
                    store_attachments::names_of_issue(&mut *conn, snapshot.issue.id).await?;
                let mut names: Vec<&str> = owned.iter().map(String::as_str).collect();
                let name = file_rules::unique_name(&names, name);
                let extension = name.rsplit_once('.').map(|(_, tail)| tail.to_owned());
                let sha256 = {
                    use sha2::Digest as _;
                    let mut hasher = sha2::Sha256::new();
                    hasher.update(bytes.as_slice());
                    hasher.finalize().to_vec()
                };
                let secret = crate::files::new_secret()?;
                let key = files
                    .put(bytes.as_slice(), extension.as_deref().unwrap_or("bin"))
                    .await
                    .map_err(|error| {
                        Error::Internal(format!("cannot store the rule's file: {error}"))
                    })?;
                let id = store_attachments::insert(
                    &mut *conn,
                    &store_attachments::NewAttachment {
                        issue: snapshot.issue.id,
                        comment,
                        author: actor.user(),
                        name: &name,
                        size: bytes.len() as i64,
                        content_type: kind.content_type(),
                        sha256: &sha256,
                        storage_key: &key,
                        secret: &secret,
                    },
                )
                .await?;
                if kind.is_image() && (bytes.len() as i64) <= crate::attachments::INSPECT_MAX_BYTES
                {
                    prostor_store::jobs::enqueue(
                        &mut *conn,
                        &crate::attachments::ImageInspection { attachment: id },
                        prostor_store::jobs::Enqueue::default(),
                    )
                    .await?;
                }
                names.push(&name);
                batch.attachment(id, prostor_domain::live::Change::Created);
                let records = Record::attachments(&[], &[(id, name.as_str())])
                    .into_iter()
                    .collect::<Vec<_>>();
                crate::issues::finish_change(
                    &mut *conn,
                    batch,
                    &snapshot.issue,
                    rule_author(actor),
                    &records,
                    &[],
                    journal,
                )
                .await?;
            }
            Queued::AttachmentSet { id, what, value } => {
                if what == "deleted" && value.as_str() == Some("all") {
                    let every = store_attachments::of_issue(&mut *conn, snapshot.issue.id).await?;
                    let removed: Vec<(i64, String)> = every
                        .iter()
                        .map(|file| (file.id, file.name.clone()))
                        .collect();
                    for file in &every {
                        store_attachments::mark_deleted(&mut *conn, file.id, actor.user()).await?;
                        batch.attachment(file.id, prostor_domain::live::Change::Updated);
                    }
                    let pairs: Vec<(i64, &str)> = removed
                        .iter()
                        .map(|(id, name)| (*id, name.as_str()))
                        .collect();
                    let records = Record::attachments(&pairs, &[])
                        .into_iter()
                        .collect::<Vec<_>>();
                    if !records.is_empty() {
                        crate::issues::finish_change(
                            &mut *conn,
                            batch,
                            &snapshot.issue,
                            rule_author(actor),
                            &records,
                            &[],
                            journal,
                        )
                        .await?;
                    }
                    continue;
                }
                let file = store_attachments::lock(&mut *conn, *id)
                    .await?
                    .filter(|file| file.issue_id == snapshot.issue.id && !file.is_deleted())
                    .ok_or_else(|| {
                        Error::Refused(
                            format!("the rule {label} names no file {id} of the issue").into(),
                        )
                    })?;
                if what == "audience" {
                    let (users_list, groups_list) =
                        resolve_audience(conn, value).await.map_err(|message| {
                            Error::Refused(format!("the rule {label}: {message}").into())
                        })?;
                    store_attachments::update(
                        &mut *conn,
                        file.id,
                        &file.name,
                        (&users_list, &groups_list),
                        actor.user(),
                    )
                    .await?;
                    batch.attachment(file.id, prostor_domain::live::Change::Updated);
                } else {
                    store_attachments::mark_deleted(&mut *conn, file.id, actor.user()).await?;
                    batch.attachment(file.id, prostor_domain::live::Change::Updated);
                    let records = Record::attachments(&[(file.id, file.name.as_str())], &[])
                        .into_iter()
                        .collect::<Vec<_>>();
                    crate::issues::finish_change(
                        &mut *conn,
                        batch,
                        &snapshot.issue,
                        rule_author(actor),
                        &records,
                        &[],
                        journal,
                    )
                    .await?;
                }
            }
            Queued::Tag { name, on } => {
                // AUT-043: the first tag the actor can see by that name, theirs first — a
                // name nobody can see becomes a private tag of theirs.
                let tag = match find_visible_tag(conn, actor, name).await? {
                    Some(tag) => tag,
                    None if !*on => {
                        return Err(Error::Refused(
                            format!("the rule {label} names no tag {name}").into(),
                        ));
                    }
                    None => {
                        let id = store_tags::insert(&mut *conn, actor.user(), name, None)
                            .await
                            .map_err(Error::Database)?;
                        store_tags::get(&mut *conn, id).await?.ok_or_else(|| {
                            Error::Internal("the tag vanished as it was created".to_owned())
                        })?
                    }
                };
                let changed = if *on {
                    store_tags::add(&mut *conn, snapshot.issue.id, tag.id).await?
                } else {
                    store_tags::remove(&mut *conn, snapshot.issue.id, tag.id).await?
                };
                if changed {
                    let records = if *on {
                        Record::tags(&[], &[tag.id])
                    } else {
                        Record::tags(&[tag.id], &[])
                    }
                    .into_iter()
                    .collect::<Vec<_>>();
                    crate::issues::finish_change(
                        &mut *conn,
                        batch,
                        &snapshot.issue,
                        rule_author(actor),
                        &records,
                        &[],
                        journal,
                    )
                    .await?;
                }
            }
            Queued::Sprint { board, sprint, on } => {
                // The board command's own writer (step 2.1 §4.3): the same checks and writes
                // as the interface's add and remove, on this transaction.
                let board_id = find_board(conn, actor, board).await?.ok_or_else(|| {
                    Error::Refused(format!("the rule {label} names no board {board}").into())
                })?;
                let sprint_id = match sprint.as_deref() {
                    None => None,
                    Some(name) => {
                        let sprints = store_boards::sprints::of_board(&mut *conn, board_id).await?;
                        Some(
                            sprints
                                .into_iter()
                                .find(|found| {
                                    !found.internal && names::eq_own(found.name.trim(), name)
                                })
                                .map(|found| found.id)
                                .ok_or_else(|| {
                                    Error::Refused(
                                        format!(
                                            "the rule {label} names no sprint {name} of {board}"
                                        )
                                        .into(),
                                    )
                                })?,
                        )
                    }
                };
                let mut ctx = crate::rules::Ctx::new(actor);
                let outcome = crate::boards::cards::membership(
                    pool,
                    conn,
                    batch,
                    &mut ctx,
                    actor,
                    Origin::Rule,
                    board_id,
                    sprint_id,
                    &snapshot.issue,
                    *on,
                )
                .await
                .map_err(|error| match error {
                    Error::Refused(reason) => {
                        Error::Refused(format!("the rule {label}: {reason}").into())
                    }
                    other => other,
                })?;
                match outcome {
                    crate::boards::cards::Membership::Done => {
                        journal.absorb(ctx.journal);
                    }
                    crate::boards::cards::Membership::NoSprints => {
                        return Err(Error::Refused(
                            format!(
                                "the rule {label}: the board {board} has no sprint to {}",
                                if *on { "add to" } else { "remove from" }
                            )
                            .into(),
                        ));
                    }
                }
            }
            Queued::Vote { login, up } => {
                let who = resolve_who(conn, login.clone(), Some(actor.user()))
                    .await
                    .map_err(|message| {
                        Error::Refused(format!("the rule {label}: {message}").into())
                    })?;
                if let Some(account) = users::get(&mut *conn, who).await? {
                    let access = crate::access::compile(&mut *conn, &account).await?;
                    crate::issues::set_vote_conn(
                        &mut *conn,
                        &access,
                        &snapshot.issue,
                        *up,
                        journal,
                    )
                    .await?;
                }
            }
            Queued::Watch { login, on } => {
                let who = resolve_who(conn, login.clone(), Some(actor.user()))
                    .await
                    .map_err(|message| {
                        Error::Refused(format!("the rule {label}: {message}").into())
                    })?;
                crate::issues::set_star_conn(&mut *conn, &snapshot.issue, *on, who).await?;
            }
            Queued::Command { text, as_login } => {
                // The plan resolves anew on the transaction's own connection — what it sees
                // includes this run's writes — and plays inside the transaction, feeding the
                // journal for the next pass (AUT-050).
                let acting = command_access(&mut *conn, Some(actor.user()), as_login.as_deref())
                    .await
                    .map_err(|message| {
                        Error::Refused(format!("the rule {label}: {message}").into())
                    })?;
                let input = crate::commands::ApplyInput {
                    text: text.clone(),
                    issues: vec![snapshot.issue.id],
                    ..crate::commands::ApplyInput::default()
                };
                let names =
                    crate::commands::dictionary::load(&mut *conn, &acting, &input.issues).await?;
                let clock =
                    crate::search::clock(&mut *conn, &crate::search::SearchInput::default())
                        .await?;
                let resolved = crate::commands::resolve::resolve(
                    &mut *conn,
                    &input.text,
                    &names,
                    &acting,
                    &input,
                    &clock,
                )
                .await?;
                if !resolved.has_errors() {
                    let applying = crate::commands::apply::Applying {
                        actor: &acting,
                        origin: Origin::Rule,
                        input: &input,
                    };
                    let mut command_ctx = crate::rules::Ctx::new(&acting);
                    // A rule's command line may carry an action word: the issue's project
                    // decides which apply, as the dialog's own path does.
                    let line_actions = if resolved.operations.iter().any(|planned| {
                        matches!(planned.operation, crate::commands::Operation::Action { .. })
                    }) {
                        super::action::of(&mut *conn, snapshot.issue.project_id).await?
                    } else {
                        Vec::new()
                    };
                    crate::commands::apply::within(
                        pool,
                        &mut *conn,
                        batch,
                        &mut command_ctx,
                        &applying,
                        snapshot.issue.id,
                        &resolved.operations,
                        &line_actions,
                    )
                    .await
                    .map_err(|problem| {
                        Error::Refused(
                            format!(
                                "the rule {label}: the command line no longer applies: {:?}",
                                problem.code
                            )
                            .into(),
                        )
                    })?;
                    journal.absorb(command_ctx.journal);
                    messages.extend(command_ctx.messages);
                }
            }
            Queued::Email {
                to,
                subject,
                text,
                html,
                sender,
            } => {
                // One email per address per issue this run (AUT-051): whatever the fixpoint
                // re-runs, the outbox sees the letter once.
                if !mailed.insert((to.clone(), snapshot.issue.id)) {
                    continue;
                }
                let mail = crate::mail::Mail {
                    to: to.clone(),
                    subject: subject.clone(),
                    text: text.clone(),
                    html: html.clone().unwrap_or_default(),
                    threading: None,
                    sender_name: (!sender.is_empty()).then(|| sender.clone()),
                };
                crate::mail::queue(&mut *conn, &mail, prostor_domain::Actor::System).await?;
            }
            Queued::Webhook(queued) => {
                // The outbox of §8.5: one job per address on the transaction's connection.
                // A fixpoint re-run re-builds the same delivery from the same journal; the
                // job's unique key collapses the copies while the transaction is still open,
                // and the runner's retries own every repetition after it.
                super::webhooks::enqueue(
                    &mut *conn,
                    queued,
                    rule.set,
                    rule.module,
                    snapshot.issue.id,
                    snapshot.issue.project_id,
                )
                .await
                .map_err(Error::Database)?;
            }
        }
    }
    Ok(())
}

/// The first tag the actor can see by this name — theirs first (AUT-043): for the sandbox's
/// find-or-create semantics of `addTag`.
async fn find_visible_tag(
    conn: &mut PgConnection,
    actor: &Access,
    name: &str,
) -> Result<Option<store_tags::Tag>, Error> {
    let folded = prostor_query::words::fold(name);
    let entries =
        prostor_store::search::catalog::tags(&mut *conn, actor.user(), actor.groups(), &[folded])
            .await
            .map_err(Error::Database)?;
    if entries.is_empty() {
        return Ok(None);
    }
    let ids: Vec<i64> = entries.iter().map(|entry| entry.id).collect();
    let mut tags = store_tags::get_many(&mut *conn, &ids)
        .await
        .map_err(Error::Database)?;
    let mine = tags
        .iter()
        .position(|tag| tag.owner_id == actor.user())
        .map(|at| tags.swap_remove(at));
    Ok(mine.or_else(|| tags.into_iter().next()))
}

/// The board with this name among the ones the actor can view (§4.4).
async fn find_board(
    conn: &mut PgConnection,
    actor: &Access,
    name: &str,
) -> Result<Option<prostor_domain::BoardId>, Error> {
    let read = actor.projects_with(Permission::IssueRead);
    let viewer = store_boards::Viewer {
        me: actor.user(),
        groups: actor.groups(),
        read: &read,
    };
    let entries = prostor_store::search::catalog::boards(&mut *conn, &viewer, &[], true)
        .await
        .map_err(Error::Database)?;
    Ok(entries
        .into_iter()
        .find(|entry| names::eq_own(entry.name.trim(), name))
        .map(|entry| entry.id))
}

/// Resolves a script's issue reference to an id: a number, a login-like readable id of any
/// project (`KEY-12`), or an `{id}` / `{number}` object.
async fn resolve_issue(
    conn: &mut PgConnection,
    snapshot: &Snapshot,
    value: &Json,
) -> Result<IssueId, String> {
    if let Some(known) = snapshot.known_ref(value) {
        return Ok(known);
    }
    let text = match value {
        Json::String(text) => text.trim().to_owned(),
        Json::Object(map) => match map.get("number").and_then(Json::as_str) {
            Some(number) => number.trim().to_owned(),
            None => return Err("the issue is an id or a readable number".to_owned()),
        },
        _ => return Err("the issue is an id or a readable number".to_owned()),
    };
    let (key, number) = text
        .rsplit_once('-')
        .and_then(|(key, number)| number.parse::<i64>().ok().map(|number| (key, number)))
        .ok_or_else(|| format!("no issue is called {text}"))?;
    let project = store_projects::by_key(&mut *conn, key)
        .await
        .map_err(|e| Error::Database(e).to_string())?
        .ok_or_else(|| format!("no project is called {key}"))?;
    issues::by_number(&mut *conn, project.id, number)
        .await
        .map_err(|e| Error::Database(e).to_string())?
        .ok_or_else(|| format!("no issue is called {text}"))
}

/// Resolves an audience value to ids: logins to accounts, names to groups.
async fn resolve_audience(
    conn: &mut PgConnection,
    value: &Json,
) -> Result<(Vec<i64>, Vec<i64>), String> {
    let mut users_list = Vec::new();
    if let Some(items) = value.get("users").and_then(Json::as_array) {
        for item in items {
            let login = item.as_str().map(str::trim).unwrap_or_default();
            if login.is_empty() {
                continue;
            }
            let found = users::find_by_login(&mut *conn, login)
                .await
                .map_err(|e| Error::Database(e).to_string())?;
            users_list.push(
                found
                    .map(|found| found.user.id)
                    .ok_or_else(|| format!("no account named {login}"))?,
            );
        }
    }
    let mut groups_list = Vec::new();
    if let Some(items) = value.get("groups").and_then(Json::as_array) {
        for item in items {
            let name = item.as_str().map(str::trim).unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let found = store_groups::find_by_name(&mut *conn, name)
                .await
                .map_err(|e| Error::Database(e).to_string())?;
            groups_list.push(found.ok_or_else(|| format!("no group named {name}"))?);
        }
    }
    Ok((users_list, groups_list))
}

/// Unlinks one issue from another by type, the engine's way (§4.3).
#[allow(clippy::too_many_arguments)]
async fn unlink(
    conn: &mut PgConnection,
    batch: &mut Batch,
    journal: &mut Journal,
    actor: &Access,
    from: &Issue,
    link_type: i64,
    target: IssueId,
    label: &Label,
) -> Result<(), Error> {
    let end = store_links::of_issue(&mut *conn, from.id)
        .await?
        .into_iter()
        .find(|end| end.type_id == link_type && end.other.id == target);
    let Some(end) = end else {
        return Ok(());
    };
    issues::lock_many(&mut *conn, &[target]).await?;
    let Some(link) = store_links::get(&mut *conn, end.link).await? else {
        return Ok(());
    };
    crate::issue_links::remove_checked(
        &mut *conn,
        batch,
        actor,
        Origin::Rule,
        from,
        &link,
        false,
        journal,
    )
    .await
    .map_err(|error| link_error(label, error))
}

/// A link write's refusal, in the rule's name.
fn link_error(label: &Label, error: Error) -> Error {
    match error {
        Error::Refused(reason) => {
            Error::Refused(format!("the rule {label} cannot link: {reason}").into())
        }
        other => other,
    }
}

/// Tracking with a spent field, as a rule's time write needs it (the plan's §12): a rule acts
/// for the project, but nobody logs time where tracking is off.
async fn tracking_for_rule(
    conn: &mut PgConnection,
    label: &Label,
    project: ProjectId,
) -> Result<store_time::Tracking, Error> {
    let tracking = store_time::tracking(conn, project).await?;
    if !tracking.enabled || tracking.spent_field_id.is_none() {
        return Err(Error::Refused(
            format!("the rule {label} cannot write time: tracking is off in the project").into(),
        ));
    }
    Ok(tracking)
}

/// The calendar day a rule named (§12): the day of a timestamp in the instance's zone, or a
/// `YYYY-MM-DD`.
fn day_of(value: &Json, zone: &str) -> Result<time::Date, String> {
    let outside = || "the date is outside the calendar".to_owned();
    let day = match value {
        Json::Number(number) => {
            let zone = jiff::tz::TimeZone::get(zone)
                .map_err(|_| format!("{zone} is no time zone this instance knows"))?;
            let ms = number
                .as_i64()
                .ok_or("the date is a timestamp in milliseconds or YYYY-MM-DD")?;
            jiff::Timestamp::from_millisecond(ms)
                .map_err(|error| format!("the moment is outside the calendar: {error}"))?
                .to_zoned(zone)
                .datetime()
                .date()
        }
        Json::String(text) => text
            .trim()
            .parse::<jiff::civil::Date>()
            .map_err(|_| format!("{} is no calendar day (YYYY-MM-DD)", text.trim()))?,
        _ => return Err("the date is a timestamp in milliseconds or YYYY-MM-DD".to_owned()),
    };
    let month = u8::try_from(day.month())
        .ok()
        .and_then(|month| time::Month::try_from(month).ok())
        .ok_or_else(outside)?;
    let number = u8::try_from(day.day()).map_err(|_| outside())?;
    time::Date::from_calendar_date(i32::from(day.year()), month, number)
        .map_err(|error| format!("{}: {error}", outside()))
}

/// The minutes a rule gave: a whole number that fits an entry.
fn minutes_of(value: &Json) -> Result<i32, String> {
    value
        .as_i64()
        .and_then(|minutes| i32::try_from(minutes).ok())
        .ok_or_else(|| "the duration is a whole number of minutes".to_owned())
}

/// The entries of an issue as `ctx.issue.time` answers them (the plan's §12): `[{id, date,
/// minutes, type, description, author, attributes, deleted}]` — the type and the lists by
/// their names, the author by login. One query for the names of the types the entries carry.
async fn time_entries_json(
    conn: &mut PgConnection,
    rows: &[store_time_entries::Entry],
    values: &[store_time_entries::EntryValue],
    logins: &HashMap<i64, String>,
) -> Result<Vec<Json>, Error> {
    let typed: Vec<i64> = rows
        .iter()
        .filter_map(|entry| entry.type_id)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut types = HashMap::new();
    if !typed.is_empty() {
        for value in store_time::values_by_ids(&mut *conn, &typed).await? {
            types.insert(value.id, value.name);
        }
    }
    Ok(rows
        .iter()
        .map(|entry| {
            let attributes: Vec<Json> = values
                .iter()
                .filter(|value| value.entry_id == entry.id)
                .map(
                    |value| json!({ "attribute": value.attribute_name, "value": value.value_name }),
                )
                .collect();
            json!({
                "id": entry.id,
                "date": entry.date.to_string(),
                "minutes": entry.minutes,
                "type": entry.type_id.and_then(|id| types.get(&id)).map(String::as_str),
                "description": entry.description,
                "author": logins.get(&entry.author_id),
                "attributes": attributes,
                "deleted": entry.is_deleted(),
            })
        })
        .collect())
}

fn refused(label: &Label, what: &str, message: &str) -> Error {
    Error::Refused(format!("the rule {label} wrote an invalid {what}: {message}").into())
}

/// What a rule's run queued, in order.
#[derive(Debug, Clone)]
pub enum Queued {
    Summary(String),
    Description(String),
    Field {
        field: FieldId,
        mode: Mode,
        value: Json,
    },
    /// A field write on another issue (§8.4's linked sets): the issue's id, the field's name
    /// resolved in that issue's project at apply time. Applied on the transaction's own
    /// connection through the trusted write path, so the write feeds the journal and the other
    /// issue's rules hear it in the same cascade.
    IssueField {
        issue: IssueId,
        name: String,
        mode: Mode,
        value: Json,
    },
    /// A link write of §4.3: the direction name, whether it adds, and the issue references.
    Link {
        direction: String,
        added: bool,
        refs: Vec<Json>,
    },
    CommentAdd {
        text: String,
        author: Option<String>,
    },
    /// One comment change: `text`, `audience` or `deleted`.
    CommentSet {
        id: i64,
        what: String,
        value: Json,
    },
    /// A file added from bytes the script gave (§4.3): base64 decoded while queueing; the
    /// comment it lands on when the script named one.
    AttachmentAdd {
        name: String,
        bytes: Vec<u8>,
        content_type: Option<String>,
        comment: Option<i64>,
    },
    /// One file change: `audience`, or `deleted` (the value `all` clears every file).
    AttachmentSet {
        id: i64,
        what: String,
        value: Json,
    },
    /// A tag write of §4.4: the tag's name, on or off the issue.
    Tag {
        name: String,
        on: bool,
    },
    /// A board write of §4.4: the board's name, the sprint's (the current one when `None`),
    /// on or off every sprint of the board.
    Sprint {
        board: String,
        sprint: Option<String>,
        on: bool,
    },
    /// A vote of §4.4: the account's login, the triggering one when `None`.
    Vote {
        login: Option<String>,
        up: bool,
    },
    /// A watcher write of §4.4: the account's login, the triggering one when `None`.
    Watch {
        login: Option<String>,
        on: bool,
    },
    /// A command line of §4.5 (AUT-050, CMD-036): the plan was resolved read-only while the
    /// rule ran; the apply step plays it inside the transaction, on the issue's own rows.
    Command {
        text: String,
        as_login: Option<String>,
    },
    /// An entry a rule logged on the issue (§12, AUT-042): the record as the rule named it —
    /// its type and lists by id or by name, read at the apply step — and the login of the
    /// author it named; the system account otherwise.
    TimeAdd {
        author: Option<String>,
        record: RuleAdd,
    },
    /// One entry change of a rule: what it sets — `None` inside clears the type or the
    /// description.
    TimeSet {
        id: i64,
        change: RuleEdit,
    },
    /// A rule's deletion of an entry, to a placeholder.
    TimeRemove {
        id: i64,
    },
    /// An email of §4.5 (AUT-051): queued on the transaction's connection, so a rollback
    /// drops it; `sender` names the set in the letter's sender line.
    Email {
        to: String,
        subject: String,
        text: String,
        html: Option<String>,
        sender: String,
    },
    /// One outgoing webhook delivery of §8.5 (AUT-102): enqueued as a job on the
    /// transaction's connection — the outbox — and delivered with retries after the commit.
    Webhook(super::webhooks::WebhookQueued),
}

/// The shape an audience value takes: `{users: [login], groups: [name]}`, either side optional.
fn audience_ids(value: &Json) -> Result<(), String> {
    let list = |key: &str| -> Result<(), String> {
        match value.get(key) {
            None | Some(Json::Null) => Ok(()),
            Some(Json::Array(items)) => {
                for item in items {
                    item.as_str()
                        .map(|_| ())
                        .ok_or_else(|| format!("{key} are names (strings)"))?;
                }
                Ok(())
            }
            Some(_) => Err(format!("{key} is a list of names")),
        }
    };
    if !value.is_object() {
        return Err("the audience is an object".to_owned());
    }
    list("users")?;
    list("groups")?;
    Ok(())
}

/// Decodes a `data:` URI (§4.3): base64 payloads only, the media type comes back when it names
/// one.
fn decode_data_uri(uri: &str) -> Result<(Vec<u8>, Option<String>), String> {
    let (head, payload) = uri
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(','))
        .ok_or("a data URI reads data:type,base64,content")?;
    let mut parts = head.split(';');
    let media = parts.next().filter(|media| !media.is_empty());
    let base64 = parts.any(|part| part.eq_ignore_ascii_case("base64"));
    if !base64 {
        return Err("only base64 data URIs are supported".to_owned());
    }
    let bytes = BASE64
        .decode(payload.trim())
        .map_err(|_| "the data URI does not decode".to_owned())?;
    Ok((bytes, media.map(str::to_owned)))
}

/// How a field write lands: replace (or clear), or the multi-value set semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Set,
    Add,
    Remove,
}

/// Resolves the value a script gave into the input the field's use case speaks: names of set
/// values and logins become ids; text kinds take the text as it came (the domain's `parse`
/// reads numbers and moments from text too); `null` clears.
async fn resolve(
    conn: &mut PgConnection,
    field: &ProjectField,
    value: &Json,
    aliases: Option<&HashMap<i64, String>>,
) -> Result<Option<Input>, String> {
    if value.is_null() {
        return Ok(None);
    }
    if field.kind.kind.set_kind().is_some() || field.kind.kind == FieldKind::User {
        let items: Vec<&Json> = match value {
            Json::Array(items) if field.kind.multi => items.iter().collect(),
            Json::Array(_) => {
                return Err(format!("the field {} holds one value", field.field.name));
            }
            one => vec![one],
        };
        let mut ids = Vec::with_capacity(items.len());
        for item in items {
            if let Some(id) = resolve_one(conn, field, item, aliases).await? {
                ids.push(id);
            }
        }
        return Ok((!ids.is_empty()).then_some(Input::Ids(ids)));
    }
    match value {
        Json::String(text) => {
            let text = text.trim();
            Ok((!text.is_empty()).then(|| Input::Text(text.to_owned())))
        }
        Json::Number(number) => {
            if let Some(int) = number.as_i64() {
                Ok(Some(Input::Integer(int)))
            } else {
                Ok(number.as_f64().map(Input::Float))
            }
        }
        _ => Err(format!(
            "the value of {} is a string or a number",
            field.field.name
        )),
    }
}

/// One scalar of a reference: an id as a number, or a name — of a set value, or an account's
/// login.
async fn resolve_one(
    conn: &mut PgConnection,
    field: &ProjectField,
    item: &Json,
    aliases: Option<&HashMap<i64, String>>,
) -> Result<Option<i64>, String> {
    match item {
        Json::Null => Ok(None),
        Json::Number(number) => number
            .as_i64()
            .map(Some)
            .ok_or_else(|| format!("the value of {} is not a whole id", field.field.name)),
        Json::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                return Ok(None);
            }
            if let Ok(id) = text.parse::<i64>() {
                return Ok(Some(id));
            }
            match field.kind.kind {
                FieldKind::User => users::find_by_login(&mut *conn, text)
                    .await
                    .map_err(|e| Error::Database(e).to_string())?
                    .map(|found| Ok(Some(found.user.id)))
                    .unwrap_or_else(|| Err(format!("no account named {text}"))),
                FieldKind::Group => Err(format!(
                    "the field {} wants a group id (groups by name arrive with the people \
                     domain)",
                    field.field.name
                )),
                _ => {
                    // A declared alias names the value whatever it is really called.
                    if let Some(id) = aliases.and_then(|aliases| {
                        aliases
                            .iter()
                            .find(|(_, alias)| names::eq_own(alias, text))
                            .map(|(id, _)| *id)
                    }) {
                        return Ok(Some(id));
                    }
                    let set = field.attached.set_id.ok_or_else(|| {
                        format!("the field {} has no value set", field.field.name)
                    })?;
                    let values = value_sets::values_of(&mut *conn, &[set])
                        .await
                        .map_err(|e| Error::Database(e).to_string())?;
                    values
                        .iter()
                        .find(|value| names::eq_own(&value.name, text))
                        .map(|value| Ok(Some(value.id)))
                        .unwrap_or_else(|| {
                            Err(format!("no value {text} in the field {}", field.field.name))
                        })
                }
            }
        }
        _ => Ok(None),
    }
}

// --- the snapshot and the run's host (§4.2's core) ---

/// The next random value of a seed (xorshift64*): a run's seed comes from its time.
fn seeded(seed: &std::cell::Cell<u64>) -> f64 {
    let mut state = seed.get();
    state ^= state >> 12;
    state ^= state << 25;
    state ^= state >> 27;
    seed.set(state);
    ((state.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64) / (1u64 << 53) as f64
}

/// A console level as the rule log keeps it: the log has nothing below `info`.
fn level_key(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Log => "info",
        other => other.key(),
    }
}

/// What a run needs of the set whatever the issue (§4.5): its title, its settings for the
/// project — a secret key as the `{__secret}` marker, the opened values host-side — its message
/// catalogs, and the instance's language and default zone.
pub(super) struct Facts {
    pub title: String,
    pub settings: BTreeMap<String, Json>,
    pub secrets: BTreeMap<String, String>,
    pub messages: BTreeMap<String, BTreeMap<String, String>>,
    pub language: String,
    pub zone: String,
}

impl Facts {
    /// A sealed secret opens only when the instance keeps a key, and stays host-side. One this
    /// instance cannot open answers nothing at all: no marker, no injection — the setting
    /// reads as unset.
    pub(super) async fn load(
        conn: &mut PgConnection,
        set: i64,
        project: ProjectId,
    ) -> Result<Self, Error> {
        let row = store::by_id(&mut *conn, set)
            .await?
            .ok_or_else(|| Error::Internal("a rule ran in a gone set".to_owned()))?;
        let text = |value: Option<Json>, fallback: &'static str| {
            value
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_else(|| fallback.to_owned())
        };
        let language = text(
            store_settings::value(&mut *conn, "system_language").await?,
            "en",
        );
        let zone = text(
            store_settings::value(&mut *conn, "default_time_zone").await?,
            "UTC",
        );
        let mut settings = BTreeMap::new();
        let mut secrets = BTreeMap::new();
        for setting in store::settings_all(&mut *conn, set, project).await? {
            match setting.sealed {
                Some((scope, sealed)) => {
                    let opened = super::secret_key().and_then(|key| {
                        key.open(&super::setting_name(set, scope, &setting.key), &sealed)
                    });
                    if let Some(secret) = opened {
                        settings.insert(setting.key.clone(), json!({ "__secret": setting.key }));
                        secrets.insert(setting.key, secret);
                    }
                }
                None => {
                    settings.insert(setting.key, setting.value);
                }
            }
        }
        Ok(Self {
            title: row.title,
            settings,
            secrets,
            messages: serde_json::from_value(row.messages).unwrap_or_default(),
            language,
            zone,
        })
    }
}

/// One message of the set's catalogs in a language, `{param}` placeholders filled from the
/// params (AUT-057's mechanism); the key itself when no catalog speaks it.
fn translate(
    catalogs: &BTreeMap<String, BTreeMap<String, String>>,
    language: &str,
    key: &str,
    params: &Json,
) -> String {
    let text: &str = catalogs
        .get(language)
        .or_else(|| catalogs.get("en"))
        .and_then(|catalog| catalog.get(key))
        .map(String::as_str)
        .unwrap_or(key);
    // `{param}` placeholders fill from the params; a missing one stays written.
    let mut filled = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        filled.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('}') {
            Some(end) => {
                let name = &after[..end];
                let value = params.get(name);
                match value {
                    Some(Json::String(text)) => filled.push_str(text),
                    Some(other) => filled.push_str(&other.to_string()),
                    None => filled.push_str(&format!("{{{name}}}")),
                }
                rest = &after[end + 1..];
            }
            None => {
                filled.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    filled.push_str(rest);
    filled
}

/// The host of a scheduled rule's `query` call (§7.1): the set's facts, the run's project and
/// its account answer; nothing else is asked before an issue is known.
pub(super) struct QueryHost {
    facts: Facts,
    project: Json,
    actor: Option<Json>,
    /// What the project calls the fields and values the rule's requirements alias, by alias.
    names: HashMap<String, String>,
    now: i64,
    seed: std::cell::Cell<u64>,
    lines: RefCell<Vec<Line>>,
}

impl QueryHost {
    pub(super) fn new(
        facts: Facts,
        project: &Project,
        leader: Option<String>,
        actor: Option<Json>,
        names: HashMap<String, String>,
        at: OffsetDateTime,
    ) -> Self {
        Self {
            project: json!({
                "key": project.key,
                "name": project.name,
                "description": project.description,
                "leader": leader,
                "archived": project.is_archived(),
            }),
            facts,
            actor,
            names,
            now: (at.unix_timestamp_nanos() / 1_000_000) as i64,
            seed: std::cell::Cell::new(at.unix_timestamp_nanos() as u64 | 1),
            lines: RefCell::new(Vec::new()),
        }
    }

    /// The console lines of the call, with the levels the rule log keeps.
    pub(super) fn take_lines(&self) -> Vec<Line> {
        self.lines.borrow_mut().drain(..).collect()
    }
}

impl ScriptHost for QueryHost {
    fn now_ms(&self) -> i64 {
        self.now
    }

    fn random(&self) -> f64 {
        seeded(&self.seed)
    }

    fn log(&self, _module: &str, level: LogLevel, message: &str) {
        self.lines
            .borrow_mut()
            .push((level_key(level).to_owned(), message.to_owned()));
    }

    fn actor(&self) -> Option<Json> {
        self.actor.clone()
    }

    fn project(&self) -> Option<Json> {
        Some(self.project.clone())
    }

    fn settings_get(&self, key: &str) -> Option<Json> {
        self.facts.settings.get(key).cloned()
    }

    fn requirement_name(&self, alias: &str) -> Option<String> {
        self.names.get(alias).cloned()
    }

    fn i18n(&self, key: &str, params: &Json) -> Result<String, String> {
        Ok(translate(
            &self.facts.messages,
            &self.facts.language,
            key,
            params,
        ))
    }
}

/// What one execution sees of the issue: the row, the project's fields, the values held, the
/// names its references answer by, and the journal's pre-transaction view. Built with the
/// database before the sandbox runs; the run itself never waits.
pub struct Snapshot {
    pub issue: Issue,
    pub project: Project,
    pub fields: ProjectFields,
    held: BTreeMap<FieldId, Value>,
    names: BTreeMap<i64, String>,
    reporter: Option<String>,
    /// The project leader's login, as `ctx.project.leader` answers it.
    leader: Option<String>,
    was_fields: BTreeMap<FieldId, Json>,
    was_system: BTreeMap<&'static str, Json>,
    flags: Flags,
    /// The rule's requirement aliases (§4.1): a field alias stands for the field, a value
    /// alias for the set's value — reads answer the alias where one is declared, so a rule's
    /// words survive renames, and writes accept them.
    field_aliases: HashMap<String, FieldId>,
    value_aliases: HashMap<FieldId, HashMap<i64, String>>,
    /// The issue's links with the issues at their other ends, and every live link type (§4.3).
    links: Vec<store_links::End>,
    link_types: Vec<store_links::LinkType>,
    /// Where the linked issues live: their project keys and numbers, for readable ids.
    places: HashMap<IssueId, (String, Option<i64>, String)>,
    /// The issue's comments and files, and the logins their authors go by (§4.3).
    comments: Vec<store_comments::Comment>,
    attachments: Vec<store_attachments::Attachment>,
    logins: HashMap<i64, String>,
    /// The base64 of the files small enough to read (`None` past the caps), by attachment id.
    contents: HashMap<i64, Option<String>>,
    /// The journal's collection deltas of this transaction (§4.3): what left and arrived.
    tracked: HashMap<&'static str, (Vec<Json>, Vec<Json>)>,
    /// The issue's time entries as `ctx.issue.time` answers them (§12), deleted ones included.
    time_entries: Vec<Json>,
    /// The triggering account as a user object (§4.4, AUT-015's current user): `None` for the
    /// system actor. Its groups and read scope answer the visibility questions the §4.4
    /// lookups ask with the actor's eyes.
    actor: Option<Json>,
    actor_groups: Vec<prostor_domain::GroupId>,
    actor_read: prostor_domain::access::Projects,
    /// The issue's tags as `[{name, owner}]` and the boards holding it as `[{name, sprint}]`
    /// (§4.4) — every one, trusted rules decide themselves.
    tags: Vec<Json>,
    boards: Vec<Json>,
    /// The journal's tag ids this transaction touched, as `[{name, owner}]` (§4.4).
    tracked_tags: HashMap<i64, Json>,
    /// The set's own facts the §4.5 domains read: its title, its settings for this project
    /// (a secret key as the `{__secret}` marker — the value never crosses), the unsealed
    /// secrets themselves (host-only), its message catalogs, and the instance's language and
    /// default zone.
    set_title: String,
    settings: BTreeMap<String, Json>,
    secrets: BTreeMap<String, String>,
    messages: BTreeMap<String, BTreeMap<String, String>>,
    language: String,
    zone: String,
}

impl Snapshot {
    pub(super) async fn build(
        conn: &mut PgConnection,
        set: i64,
        issue: IssueId,
        journal: &Journal,
        resolution: &Resolution,
        actor: &Access,
    ) -> Result<Self, Error> {
        let issue = issues::get(&mut *conn, issue)
            .await?
            .ok_or_else(|| Error::Internal("a rule ran on a gone issue".to_owned()))?;
        let Facts {
            title: set_title,
            settings,
            secrets,
            messages,
            language,
            zone,
        } = Facts::load(conn, set, issue.project_id).await?;

        let project = store_projects::get(&mut *conn, issue.project_id)
            .await?
            .ok_or_else(|| Error::Internal("a rule ran in a gone project".to_owned()))?;
        let fields = issue_values::of_project(&mut *conn, issue.project_id).await?;
        let held = issue_values::of_issue(&mut *conn, &issue, &fields).await?;
        let entry = journal.entry(issue.id);
        // Names for every reference the issue holds: set values by name, accounts by login.
        let mut names: BTreeMap<i64, String> = BTreeMap::new();
        let mut set_ids: Vec<i64> = Vec::new();
        let mut user_ids: Vec<i64> = Vec::new();
        for field in &fields.0 {
            let Some(value) = held.get(&field.id()) else {
                continue;
            };
            match field.kind.kind {
                FieldKind::User => user_ids.extend_from_slice(value.refs()),
                kind if kind.set_kind().is_some() => set_ids.extend_from_slice(value.refs()),
                _ => {}
            }
        }
        // The values that left count too: `ctx.was` speaks their names (the subtask sets
        // compare the old assignee with the new one).
        if let Some(entry) = entry {
            for (field, delta) in entry.field_deltas() {
                let Some(found) = fields.get(field) else {
                    continue;
                };
                let Some(old) = &delta.old else {
                    continue;
                };
                match found.kind.kind {
                    FieldKind::User => user_ids.extend(json_refs(old)),
                    kind if kind.set_kind().is_some() => set_ids.extend(json_refs(old)),
                    _ => {}
                }
            }
        }
        for value in value_sets::get_values(&mut *conn, &set_ids).await? {
            names.insert(value.id, value.name);
        }
        for user in users::get_many(&mut *conn, &user_ids).await? {
            names.insert(user.id, user.username);
        }
        let reporter = users::get(&mut *conn, issue.reporter_id)
            .await?
            .map(|user| user.username);
        let leader = users::get(&mut *conn, project.owner_id)
            .await?
            .map(|user| user.username);
        // The aliases of the requirements this project meets: field aliases to the fields,
        // value aliases read back in place of the values' real names — the was values below
        // speak them, so both sides of the journal answer one vocabulary.
        let mut field_aliases = HashMap::new();
        let mut value_aliases: HashMap<FieldId, HashMap<i64, String>> = HashMap::new();
        for (alias, used) in &resolution.fields {
            if let Some(field) = fields.get(used.field) {
                field_aliases.insert(alias.clone(), field.id());
                let names_of = value_aliases.entry(field.id()).or_default();
                for (value_alias, value) in &used.values {
                    names_of.insert(*value, value_alias.clone());
                }
            }
        }
        let mut was_fields = BTreeMap::new();
        let mut was_system = BTreeMap::new();
        if let Some(entry) = entry {
            for (field, delta) in entry.field_deltas() {
                let Some(found) = fields.get(field) else {
                    continue;
                };
                let multi = found.kind.multi;
                if let Some(old) = &delta.old {
                    // A set-holding field's old answers as `ctx.becomes` would: ids become the
                    // names (`names` holds set values and logins alike), the alias in its place.
                    let external = if found.kind.kind.set_kind().is_some() {
                        named_external(old, multi, &names, value_aliases.get(&field))
                    } else {
                        logged_to_external(old, multi)
                    };
                    was_fields.insert(field, external);
                }
            }
            for key in ["summary", "description", "project", "visibility"] {
                if let Some(old) = entry.system(key).and_then(|delta| delta.old.as_ref()) {
                    was_system.insert(key, old.clone());
                }
            }
        }
        // The links, comments and files of §4.3: one query each, plus the places of the linked
        // issues and the logins of everyone named. File content waits under the read caps.
        let links = store_links::of_issue(&mut *conn, issue.id).await?;
        let mut project_ids: Vec<ProjectId> =
            links.iter().map(|end| end.other.project_id).collect();
        project_ids.push(issue.project_id);
        project_ids.sort_unstable();
        project_ids.dedup();
        let found_projects = store_projects::get_many(&mut *conn, &project_ids).await?;
        let mut places = HashMap::new();
        for end in &links {
            let key = found_projects
                .iter()
                .find(|project| project.id == end.other.project_id)
                .map(|project| project.key.clone())
                .unwrap_or_default();
            places.insert(
                end.other.id,
                (key, end.other.number, end.other.summary.clone()),
            );
        }
        let link_types = store_links::all_types(&mut *conn)
            .await?
            .into_iter()
            .filter(|kind| !kind.is_deleted())
            .collect();
        let comments = store_comments::of_issue(&mut *conn, issue.id).await?;
        let attachments = store_attachments::of_issue(&mut *conn, issue.id).await?;
        // The issue's time entries (§12): one query; their values another when there are any.
        let time_rows =
            store_time_entries::entries_of_issue(&mut *conn, issue.id, None, None, i64::MAX)
                .await?;
        let mut time_values = Vec::new();
        if !time_rows.is_empty() {
            let ids: Vec<i64> = time_rows.iter().map(|entry| entry.id).collect();
            time_values = store_time_entries::entry_values(&mut *conn, &ids).await?;
        }
        let mut author_ids: Vec<i64> = comments.iter().map(|comment| comment.author_id).collect();
        author_ids.extend(attachments.iter().map(|file| file.author_id));
        author_ids.extend(time_rows.iter().map(|entry| entry.author_id));
        author_ids.sort_unstable();
        author_ids.dedup();
        let mut logins = HashMap::new();
        for user in users::get_many(&mut *conn, &author_ids).await? {
            logins.insert(user.id, user.username);
        }
        let time_entries = time_entries_json(conn, &time_rows, &time_values, &logins).await?;
        let mut contents = HashMap::new();
        if let Some(files) = super::file_store() {
            let mut budget = CONTENT_TOTAL;
            for file in &attachments {
                let readable = file.size <= CONTENT_EACH && budget > 0;
                let base64 = if readable && let Ok(bytes) = files.read(&file.storage_key).await {
                    budget -= file.size;
                    Some(BASE64.encode(bytes))
                } else {
                    None
                };
                contents.insert(file.id, base64);
            }
        }
        let mut tracked = HashMap::new();
        let mut tracked_tag_ids: Vec<i64> = Vec::new();
        if let Some(entry) = journal.entry(issue.id) {
            for key in [
                "links",
                "comments",
                "attachments",
                "tags",
                "boards",
                "votes",
                "time_entries",
            ] {
                if let Some((removed, added)) = entry.collection(key) {
                    tracked.insert(key, (removed.clone(), added.clone()));
                }
            }
            if let Some((removed, added)) = entry.collection("tags") {
                for side in [removed, added] {
                    for id in side.iter().filter_map(Json::as_i64) {
                        if !tracked_tag_ids.contains(&id) {
                            tracked_tag_ids.push(id);
                        }
                    }
                }
            }
        }
        // The people, tag and board reads of §4.4: the actor's own account, the issue's tags
        // and the boards holding it. Everything else those domains answer asks the database
        // over the run's bridge.
        let actor_json = if actor.user() != 0 {
            match users::get(&mut *conn, actor.user()).await? {
                Some(account) => Some(
                    user_json(&mut *conn, &account)
                        .await
                        .map_err(Error::Internal)?,
                ),
                None => None,
            }
        } else {
            None
        };
        let tag_rows = store_tags::all_on_issues(&mut *conn, &[issue.id]).await?;
        let mut tag_names: Vec<(i64, String, prostor_domain::UserId)> = tag_rows
            .iter()
            .map(|(_, tag)| (tag.id, tag.name.clone(), tag.owner_id))
            .collect();
        for id in &tracked_tag_ids {
            if !tag_names.iter().any(|(known, _, _)| known == id)
                && let Some(tag) = store_tags::get(&mut *conn, *id).await?
            {
                tag_names.push((tag.id, tag.name, tag.owner_id));
            }
        }
        let mut tag_owners: Vec<prostor_domain::UserId> =
            tag_names.iter().map(|(_, _, owner)| *owner).collect();
        tag_owners.sort_unstable();
        tag_owners.dedup();
        let mut tag_logins = HashMap::new();
        for account in users::get_many(&mut *conn, &tag_owners).await? {
            tag_logins.insert(account.id, account.username);
        }
        let tag_of = |id: i64, name: &str, owner: prostor_domain::UserId| {
            json!({
                "id": id,
                "name": name,
                "owner": tag_logins.get(&owner).cloned().unwrap_or_default(),
            })
        };
        let tags = tag_rows
            .iter()
            .map(|(_, tag)| tag_of(tag.id, &tag.name, tag.owner_id))
            .collect();
        let mut tracked_tags = HashMap::new();
        for (id, name, owner) in &tag_names {
            let json = tag_of(*id, name, *owner);
            if tracked_tag_ids.contains(id) {
                tracked_tags.insert(*id, json);
            }
        }
        let held_boards = store_boards::cards::of_issue(&mut *conn, issue.id).await?;
        let mut board_ids: Vec<prostor_domain::BoardId> =
            held_boards.iter().map(|place| place.board_id).collect();
        board_ids.sort_unstable();
        board_ids.dedup();
        let found_boards = store_boards::get_many(&mut *conn, &board_ids).await?;
        let boards = held_boards
            .iter()
            .map(|place| {
                let name = found_boards
                    .iter()
                    .find(|board| board.id == place.board_id)
                    .map(|board| board.name.clone())
                    .unwrap_or_default();
                json!({
                    "name": name,
                    "sprint": (!place.internal)
                        .then(|| json!({ "id": place.sprint_id, "name": place.sprint_name })),
                })
            })
            .collect();
        Ok(Self {
            flags: entry.map(|entry| entry.flags).unwrap_or_default(),
            was_fields,
            was_system,
            reporter,
            leader,
            names,
            held,
            fields,
            project,
            issue,
            field_aliases,
            value_aliases,
            links,
            link_types,
            places,
            comments,
            attachments,
            logins,
            contents,
            tracked,
            time_entries,
            actor: actor_json,
            actor_groups: actor.groups().to_vec(),
            actor_read: actor.projects_with(Permission::IssueRead),
            tags,
            boards,
            tracked_tags,
            set_title,
            settings,
            secrets,
            messages,
            language,
            zone,
        })
    }

    /// The field with this display name (spaces allowed, case-insensitive), its built-in key,
    /// or a declared requirement alias (§4.2: "fields by name or alias").
    fn find_field(&self, name: &str) -> Option<&ProjectField> {
        let needle = name.trim().to_lowercase();
        self.fields
            .0
            .iter()
            .find(|field| {
                field.field.name.trim().to_lowercase() == needle
                    || field.field.builtin.as_deref() == Some(name.trim())
            })
            .or_else(|| {
                self.field_aliases
                    .get(name.trim())
                    .and_then(|id| self.fields.get(*id))
            })
    }

    /// The value aliases declared for one field: value id → the alias the script reads it by.
    fn value_aliases_of(&self, field: &ProjectField) -> Option<&HashMap<i64, String>> {
        self.value_aliases.get(&field.id())
    }

    /// A link type by its own name or either direction name (§4.3), case-insensitive — a shipped
    /// name in either language (`names`).
    fn find_link_type(&self, name: &str) -> Option<&store_links::LinkType> {
        self.link_types.iter().find(|kind| {
            names::same(name, &kind.name)
                || names::same(name, &kind.source_name)
                || kind
                    .target_name
                    .as_deref()
                    .is_some_and(|side| names::same(name, side))
        })
    }

    /// The direction name a link of this type has from this issue's side.
    fn direction_name<'a>(&self, kind: &'a store_links::LinkType, is_source: bool) -> &'a str {
        if is_source {
            &kind.source_name
        } else {
            kind.target_name.as_deref().unwrap_or(&kind.source_name)
        }
    }

    /// An issue at a link's other end as the script sees it.
    fn linked_json(&self, id: i64) -> Json {
        match self.places.get(&id) {
            Some((key, number, summary)) => json!({
                "id": id,
                "number": number.map(|number| format!("{key}-{number}")),
                "summary": summary,
            }),
            None => json!({ "id": id, "number": null, "summary": null }),
        }
    }

    /// Resolves a script's issue reference against what the snapshot knows: an id, a readable
    /// number of a linked issue, or an `{id}` / `{number}` object. Numbers of issues the run has
    /// not seen wait for the apply step.
    fn known_ref(&self, value: &Json) -> Option<IssueId> {
        let scalar = |value: &Json| -> Option<IssueId> {
            match value {
                Json::Number(number) => number.as_i64(),
                Json::String(text) => {
                    let text = text.trim();
                    if let Ok(id) = text.parse::<i64>() {
                        return Some(id);
                    }
                    self.places.iter().find_map(|(id, (key, number, _))| {
                        number
                            .is_some_and(|number| {
                                text.eq_ignore_ascii_case(&format!("{key}-{number}"))
                            })
                            .then_some(*id)
                    })
                }
                _ => None,
            }
        };
        match value {
            Json::Object(map) => map
                .get("id")
                .and_then(scalar)
                .or_else(|| map.get("number").and_then(scalar)),
            other => scalar(other),
        }
    }

    /// A value as the script sees it: names for references, text for texts, numbers for the
    /// numeric kinds, ISO strings for moments.
    fn value_json(&self, field: &ProjectField, value: Option<&Value>) -> Option<Json> {
        let value = value?;
        Some(match value {
            Value::Refs(ids) => {
                // A declared value alias stands in for the real name (§4.1: the alias survives
                // renames), so a rule's comparisons hold whatever the field is called.
                let aliases = self.value_aliases.get(&field.id());
                let items: Vec<Json> = ids
                    .iter()
                    .map(|id| match aliases.and_then(|aliases| aliases.get(id)) {
                        Some(alias) => json!(alias),
                        None => match self.names.get(id) {
                            Some(name) => json!(name),
                            None => json!(id),
                        },
                    })
                    .collect();
                if field.kind.multi {
                    Json::Array(items)
                } else {
                    items.into_iter().next().unwrap_or(Json::Null)
                }
            }
            Value::String(text) | Value::Text(text) => json!(text),
            Value::Integer(number) | Value::Duration(number) => json!(number),
            Value::Float(number) => serde_json::Number::from_f64(*number)
                .map(Json::Number)
                .unwrap_or(Json::Null),
            Value::Date(date) => json!(date.to_string()),
            Value::DateTime(at) => date_time_json(*at),
        })
    }
}

/// A date-time as the script reads it: RFC 3339 in UTC, the form a write reads back
/// (`parse_date_time`) and `dates.fromIso` parses — the same the history and the API give.
fn date_time_json(at: OffsetDateTime) -> Json {
    at.format(&time::format_description::well_known::Rfc3339)
        .map(Json::String)
        .unwrap_or(Json::Null)
}

/// The ids a logged field value carries: bare numbers or `{id, …}` objects, one or a list.
fn json_refs(logged: &Json) -> Vec<i64> {
    let items: Vec<&Json> = match logged {
        Json::Array(items) => items.iter().collect(),
        one => vec![one],
    };
    items
        .into_iter()
        .filter_map(|item| match item {
            Json::Number(number) => number.as_i64(),
            Json::Object(map) => map.get("id").and_then(Json::as_i64),
            _ => None,
        })
        .collect()
}

/// The logged old of a set-holding field, as the run speaks it: ids become the names the
/// snapshot's `names` map holds (set values by name, accounts by login) — the declared value
/// alias in its place, so `ctx.was` answers what `ctx.becomes` would.
fn named_external(
    logged: &Json,
    multi: bool,
    names: &BTreeMap<i64, String>,
    aliases: Option<&HashMap<i64, String>>,
) -> Json {
    let named = |item: &Json| -> Json {
        let id = match item {
            Json::Number(number) => number.as_i64(),
            // The logged form keeps `{id, name}` objects.
            Json::Object(map) => map.get("id").and_then(Json::as_i64),
            _ => None,
        };
        id.and_then(|id| {
            aliases
                .and_then(|aliases| aliases.get(&id))
                .or_else(|| names.get(&id))
                .map(|name| json!(name))
        })
        .unwrap_or_else(|| logged_item(item))
    };
    let items: Vec<Json> = match logged {
        Json::Array(items) => items.iter().map(&named).collect(),
        one => vec![named(one)],
    };
    if multi {
        Json::Array(items)
    } else {
        items.into_iter().next().unwrap_or(Json::Null)
    }
}

/// One item of a logged value, as the external form shows it.
fn logged_item(item: &Json) -> Json {
    match item {
        Json::Object(map) => match (map.get("name"), map.get("id")) {
            (Some(name), _) => name.clone(),
            (_, Some(id)) => id.clone(),
            _ => Json::Null,
        },
        other => other.clone(),
    }
}

/// The history record's logged form, back to the external form: `{id, name}` objects and bare
/// ids become their names or numbers, arrays collapse for single-value fields.
fn logged_to_external(logged: &Json, multi: bool) -> Json {
    let items: Vec<Json> = match logged {
        Json::Array(items) => items
            .iter()
            .map(|item| match item {
                Json::Object(map) => match (map.get("name"), map.get("id")) {
                    (Some(name), _) => name.clone(),
                    (_, Some(id)) => id.clone(),
                    _ => Json::Null,
                },
                other => other.clone(),
            })
            .collect(),
        other => vec![other.clone()],
    };
    if multi {
        Json::Array(items)
    } else {
        items.into_iter().next().unwrap_or(Json::Null)
    }
}

/// This run's own time writes (§12), applied over the snapshot's reads: an add as the pending
/// entry the script named, a change or a deletion by the entry's id.
#[derive(Debug, Clone)]
enum TimeWrite {
    Add(Json),
    Set(i64),
    Removed(i64),
}

/// The execution host (§4.2's core): the snapshot answers reads, the overlay keeps the run's
/// own writes in front of them, and the queue waits for the apply step. Console lines buffer
/// here; the engine flushes them to the rule log.
pub struct RunHost {
    snapshot: Snapshot,
    now: i64,
    seed: std::cell::Cell<u64>,
    lines: RefCell<Vec<Line>>,
    overlay: RefCell<BTreeMap<FieldId, Json>>,
    summary: RefCell<Option<String>>,
    description: RefCell<Option<String>>,
    /// This run's own link writes, applied over the snapshot's reads: direction, added, ref.
    link_writes: RefCell<Vec<(String, bool, Json)>>,
    /// This run's own comments: the adds the reads show, and the ids it changed.
    comment_adds: RefCell<Vec<(String, Option<String>)>>,
    comment_touch: RefCell<Vec<i64>>,
    /// This run's own files: the adds the reads show, and the ids it changed.
    file_adds: RefCell<Vec<(String, String, Option<i64>)>>,
    file_touch: RefCell<Vec<i64>>,
    /// This run's own tag, board, vote and watch writes (§4.4): what the reads show.
    tag_writes: RefCell<Vec<(String, bool)>>,
    board_writes: RefCell<Vec<(String, bool)>>,
    vote_writes: RefCell<Vec<(Option<String>, bool)>>,
    watch_writes: RefCell<Vec<(Option<String>, bool)>>,
    /// This run's own time writes (§12), applied over the snapshot's reads.
    time_writes: RefCell<Vec<TimeWrite>>,
    /// The action extras of §7.4: the asked value and the target entity.
    input: Option<Json>,
    target: Json,
    silent: bool,
    queue: RefCell<Vec<Queued>>,
    /// The HTTP caps of this execution (§4.5): calls made and response bytes spent.
    http_calls: std::cell::Cell<usize>,
    http_bytes: std::cell::Cell<usize>,
    /// The cookie jar (§4.5): cookies by host, kept across this execution's calls.
    cookies: RefCell<BTreeMap<String, Vec<(String, String)>>>,
    /// A connection of the pool the §4.4 domains ask their questions on (§4.4): the run sits
    /// inside `block_in_place`, so `block_on` here cannot deadlock the runtime. Reads ride it
    /// outside the transaction — the catalogs and checks a rule reads do not change inside
    /// one — while every write applies on the transaction's own connection, which does see
    /// them; an `addTag` whose name an earlier pass created still converges there. The
    /// sandbox's natives must be `'static` to live inside QuickJS, so the connection crosses
    /// owned, not borrowed.
    bridge: RefCell<Option<sqlx::pool::PoolConnection<sqlx::Postgres>>>,
    handle: tokio::runtime::Handle,
}

impl RunHost {
    /// An action's extras (§7.4): the value the dialog collected, the entity the rule runs
    /// over, and whether the command was silent. Only an action run sets these; every other run keeps the defaults.
    pub(super) fn of_action(mut self, input: Option<Json>, target: Json, silent: bool) -> Self {
        self.input = input;
        self.target = target;
        self.silent = silent;
        self
    }

    pub(super) fn new(
        snapshot: Snapshot,
        at: OffsetDateTime,
        bridge: sqlx::pool::PoolConnection<sqlx::Postgres>,
        handle: tokio::runtime::Handle,
    ) -> Self {
        Self {
            snapshot,
            now: (at.unix_timestamp_nanos() / 1_000_000) as i64,
            seed: std::cell::Cell::new(at.unix_timestamp_nanos() as u64 | 1),
            lines: RefCell::new(Vec::new()),
            http_calls: std::cell::Cell::new(0),
            http_bytes: std::cell::Cell::new(0),
            cookies: RefCell::new(BTreeMap::new()),
            overlay: RefCell::new(BTreeMap::new()),
            summary: RefCell::new(None),
            description: RefCell::new(None),
            link_writes: RefCell::new(Vec::new()),
            comment_adds: RefCell::new(Vec::new()),
            comment_touch: RefCell::new(Vec::new()),
            file_adds: RefCell::new(Vec::new()),
            file_touch: RefCell::new(Vec::new()),
            tag_writes: RefCell::new(Vec::new()),
            board_writes: RefCell::new(Vec::new()),
            vote_writes: RefCell::new(Vec::new()),
            watch_writes: RefCell::new(Vec::new()),
            time_writes: RefCell::new(Vec::new()),
            queue: RefCell::new(Vec::new()),
            input: None,
            target: json!({ "type": "issue" }),
            silent: false,
            bridge: RefCell::new(Some(bridge)),
            handle,
        }
    }

    fn take_lines(&self) -> Vec<Line> {
        self.lines.borrow_mut().drain(..).collect()
    }

    fn take_queue(&self) -> Vec<Queued> {
        self.queue.borrow_mut().drain(..).collect()
    }

    /// The entry of this issue a rule named, as the snapshot holds it.
    fn time_entry(&self, id: i64) -> Result<Json, String> {
        if id <= 0 {
            return Err("name the entry by its id".to_owned());
        }
        self.snapshot
            .time_entries
            .iter()
            .find(|entry| entry["id"] == id)
            .cloned()
            .ok_or_else(|| format!("the issue has no entry {id}"))
    }

    fn into_snapshot(self) -> Snapshot {
        self.snapshot
    }

    /// Runs one question of the §4.4 domains over the bridge connection, which sits in the
    /// host for exactly the rule's run.
    fn ask<R>(&self, question: impl FnOnce(&mut PgConnection, tokio::runtime::Handle) -> R) -> R {
        let handle = self.handle.clone();
        let mut slot = self.bridge.borrow_mut();
        let Some(conn) = slot.as_deref_mut() else {
            unreachable!("the bridge connection sits in the host while the rule runs");
        };
        question(conn, handle)
    }

    fn field_json(&self, field: &ProjectField) -> Option<Json> {
        if let Some(overlay) = self.overlay.borrow().get(&field.id()) {
            return Some(overlay.clone());
        }
        self.snapshot
            .value_json(field, self.snapshot.held.get(&field.id()))
    }

    /// The triggering account's id, when the change carries one.
    fn actor_id(&self) -> Option<i64> {
        self.snapshot
            .actor
            .as_ref()
            .and_then(|actor| actor.get("id").and_then(Json::as_i64))
            .filter(|id| *id != 0)
    }
}

/// A login argument trimmed: `None` for empty and absent alike.
fn trimmed(login: Option<&str>) -> Option<String> {
    login
        .map(str::trim)
        .filter(|login| !login.is_empty())
        .map(str::to_owned)
}

/// The access a queued command applies under (CMD-036): the named account's rights — the
/// history keeps the triggering account, as `Access::reattributed` says; without a name, the
/// triggering account's own.
async fn command_access(
    conn: &mut PgConnection,
    actor: Option<i64>,
    as_login: Option<&str>,
) -> Result<prostor_domain::access::Access, String> {
    match as_login.map(str::trim).filter(|login| !login.is_empty()) {
        Some(login) => {
            let account = users::find_by_login(&mut *conn, login)
                .await
                .map_err(|error| db(&error))?
                .ok_or_else(|| format!("no account goes by {login}"))?;
            let access = crate::access::compile(&mut *conn, &account.user)
                .await
                .map_err(|error| error.to_string())?;
            Ok(match actor {
                Some(actor) => access.reattributed(actor),
                None => access,
            })
        }
        None => {
            let actor = actor.ok_or("this run has no account to apply as")?;
            let account = users::get(&mut *conn, actor)
                .await
                .map_err(|error| db(&error))?
                .ok_or("the account is gone")?;
            crate::access::compile(&mut *conn, &account)
                .await
                .map_err(|error| error.to_string())
        }
    }
}

/// Whom a vote or watch is about: the login given, else the triggering account.
async fn resolve_who(
    conn: &mut PgConnection,
    login: Option<String>,
    actor: Option<i64>,
) -> Result<i64, String> {
    match login.as_deref() {
        None => actor.ok_or("this run has no account to ask about".to_owned()),
        Some(login) => users::find_by_login(&mut *conn, login)
            .await
            .map_err(|error| db(&error))?
            .map(|found| found.user.id)
            .ok_or_else(|| format!("no account goes by {login}")),
    }
}

/// A database problem as a rule's error: the message the rule's author reads.
fn db<E: std::fmt::Display>(error: E) -> String {
    format!("the database answered: {error}")
}

/// A user object of §4.4: the account's data, its groups and teams by name, and whether it was
/// seen in the last five minutes.
pub(super) async fn user_json(
    conn: &mut PgConnection,
    account: &users::User,
) -> Result<Json, String> {
    let groups = store_groups::of_user(&mut *conn, account.id, account.is_guest())
        .await
        .map_err(|error| db(&error))?;
    let rows = store_groups::get_many(&mut *conn, &groups)
        .await
        .map_err(|error| db(&error))?;
    let mut group_names = Vec::new();
    let mut teams = Vec::new();
    for group in rows {
        if group.is_team() {
            teams.push(group.name);
        } else {
            group_names.push(group.name);
        }
    }
    let online = store_sessions::online(
        &mut *conn,
        account.id,
        OffsetDateTime::now_utc() - time::Duration::minutes(5),
    )
    .await
    .map_err(|error| db(&error))?;
    Ok(json!({
        "id": account.id,
        "login": account.username,
        "name": account.full_name,
        "email": account.email,
        "emailVerified": account.email_verified_at.is_some(),
        "banned": account.disabled_at.is_some(),
        "online": online,
        "system": account.is_automation(),
        "created": (account.created_at.unix_timestamp_nanos() / 1_000_000) as i64,
        "groups": group_names,
        "teams": teams,
    }))
}

impl ScriptHost for RunHost {
    fn now_ms(&self) -> i64 {
        self.now
    }

    fn random(&self) -> f64 {
        seeded(&self.seed)
    }

    fn log(&self, _module: &str, level: LogLevel, message: &str) {
        self.lines
            .borrow_mut()
            .push((level_key(level).to_owned(), message.to_owned()));
    }

    fn issue_get(&self, key: &str) -> Option<Json> {
        let snapshot = &self.snapshot;
        Some(match key {
            "id" => json!(snapshot.issue.id),
            "number" => snapshot
                .issue
                .number
                .map(|number| json!(format!("{}-{}", snapshot.project.key, number)))
                .unwrap_or(Json::Null),
            "summary" => json!(
                self.summary
                    .borrow()
                    .clone()
                    .unwrap_or_else(|| snapshot.issue.summary.clone())
            ),
            "description" => json!(
                self.description
                    .borrow()
                    .clone()
                    .unwrap_or_else(|| snapshot.issue.description.clone())
            ),
            "reporter" => json!(
                self.snapshot
                    .reporter
                    .clone()
                    .unwrap_or_else(|| snapshot.issue.reporter_id.to_string())
            ),
            "project" => json!(snapshot.project.key),
            "created" => json!(snapshot.issue.created_at.unix_timestamp_nanos() / 1_000_000),
            "updated" => json!(snapshot.issue.updated_at.unix_timestamp_nanos() / 1_000_000),
            "resolved" => snapshot
                .issue
                .resolved_at
                .map(|at| json!(at.unix_timestamp_nanos() / 1_000_000))
                .unwrap_or(Json::Null),
            "draft" => json!(snapshot.issue.is_draft()),
            _ => return None,
        })
    }

    fn issue_set(&self, key: &str, value: &Json) -> Result<(), String> {
        match key {
            "summary" => {
                let text = value.as_str().ok_or("the summary is a string")?.to_owned();
                *self.summary.borrow_mut() = Some(text.clone());
                self.queue.borrow_mut().push(Queued::Summary(text));
                Ok(())
            }
            "description" => {
                let text = value
                    .as_str()
                    .ok_or("the description is a string")?
                    .to_owned();
                *self.description.borrow_mut() = Some(text.clone());
                self.queue.borrow_mut().push(Queued::Description(text));
                Ok(())
            }
            _ => Err(format!(
                "only the summary and description are writable here; {key} is not (moving the \
                 project and the visibility arrive with the later domains)"
            )),
        }
    }

    fn links_get(&self, direction: &str) -> Option<Json> {
        let snapshot = &self.snapshot;
        let kind = snapshot.find_link_type(direction)?;
        let mut items: Vec<Json> = snapshot
            .links
            .iter()
            .filter(|end| end.type_id == kind.id)
            .filter(|end| names::same(snapshot.direction_name(kind, end.is_source), direction))
            .map(|end| snapshot.linked_json(end.other.id))
            .collect();
        // This run's own writes sit in front of the snapshot's reads.
        for (own, added, value) in self.link_writes.borrow().iter() {
            if !names::eq_own(own.trim(), direction) {
                continue;
            }
            if *added {
                if let Some(id) = snapshot.known_ref(value) {
                    let json = snapshot.linked_json(id);
                    if !items.contains(&json) {
                        items.push(json);
                    }
                }
            } else if let Some(id) = snapshot.known_ref(value) {
                items.retain(|item| item.get("id").and_then(Json::as_i64) != Some(id));
            }
        }
        Some(Json::Array(items))
    }

    fn links_set(&self, direction: &str, value: &Json, mode: &str) -> Result<(), String> {
        let direction = direction.trim();
        if direction.is_empty() {
            return Err("name the direction of the link".to_owned());
        }
        if self.snapshot.find_link_type(direction).is_none() {
            return Err(format!("no link direction is called {direction}"));
        }
        let mode = match mode {
            "add" => true,
            "remove" => false,
            _ => return Err("links take add and remove".to_owned()),
        };
        let refs: Vec<Json> = match value {
            Json::Array(items) => items.clone(),
            one => vec![one.clone()],
        };
        if refs.is_empty() {
            return Err("name the issue to link".to_owned());
        }
        for value in &refs {
            self.link_writes
                .borrow_mut()
                .push((direction.to_owned(), mode, value.clone()));
        }
        self.queue.borrow_mut().push(Queued::Link {
            direction: direction.to_owned(),
            added: mode,
            refs,
        });
        Ok(())
    }

    fn link_type_find(&self, name: &str) -> Option<Json> {
        let kind = self.snapshot.find_link_type(name)?;
        Some(json!({
            "name": kind.name,
            "outward": kind.source_name,
            "inward": kind.target_name.as_deref().unwrap_or(&kind.source_name),
            "directed": kind.target_name.is_some(),
        }))
    }

    fn time_entries(&self) -> Option<Json> {
        let mut items = self.snapshot.time_entries.clone();
        // The run's own adds show as pending: their id waits for the apply step.
        items.extend(
            self.time_writes
                .borrow()
                .iter()
                .filter_map(|write| match write {
                    TimeWrite::Add(pending) => Some(pending.clone()),
                    _ => None,
                }),
        );
        Some(Json::Array(items))
    }

    fn time_add(&self, record: &Json) -> Result<(), String> {
        let record = record.as_object().ok_or("the record is an object")?;
        let zone = &self.snapshot.zone;
        let date = day_of(record.get("date").ok_or("the record needs a date")?, zone)?;
        let minutes = minutes_of(
            record
                .get("duration")
                .ok_or("the record needs a duration in minutes")?,
        )?;
        let author = match record.get("author") {
            None | Some(Json::Null) => None,
            Some(Json::String(login)) => {
                Some(login.trim().to_owned()).filter(|login| !login.is_empty())
            }
            Some(_) => return Err("the author is a login".to_owned()),
        };
        let r#type = match record.get("type") {
            None | Some(Json::Null) => None,
            Some(value) => Some(Named::read(value, "the type")?),
        };
        let attributes = match record.get("attributes") {
            None | Some(Json::Null) => Vec::new(),
            Some(Json::Array(items)) => items
                .iter()
                .map(|item| {
                    let item = item
                        .as_object()
                        .ok_or("each attribute of a record is {attribute, value}")?;
                    let attribute = Named::read(
                        item.get("attribute").ok_or("an attribute names its list")?,
                        "the attribute",
                    )?;
                    let value = Named::read(
                        item.get("value").ok_or("an attribute names its value")?,
                        "the value",
                    )?;
                    Ok((attribute, value))
                })
                .collect::<Result<Vec<_>, String>>()?,
            Some(_) => return Err("the attributes are a list of {attribute, value}".to_owned()),
        };
        let description = match record.get("description") {
            None | Some(Json::Null) => None,
            Some(Json::String(text)) => Some(text.clone()),
            Some(_) => return Err("the description is a text".to_owned()),
        };
        // The rules that need no database, so a script's `catch` sees what it wrote wrong.
        time_entries::check_rule_record(Some(date), Some(minutes), description.as_deref())?;
        let shown: Vec<Json> = attributes
            .iter()
            .map(|(attribute, value)| {
                json!({ "attribute": attribute.name(), "value": value.name() })
            })
            .collect();
        self.time_writes.borrow_mut().push(TimeWrite::Add(json!({
            "id": null,
            "date": date.to_string(),
            "minutes": minutes,
            "type": r#type.as_ref().and_then(Named::name),
            "description": description,
            "author": author.clone().unwrap_or_else(|| super::SYSTEM_LOGIN.to_owned()),
            "attributes": shown,
            "deleted": false,
            "pending": true,
        })));
        self.queue.borrow_mut().push(Queued::TimeAdd {
            author,
            record: RuleAdd {
                date,
                minutes,
                r#type,
                attributes,
                description,
            },
        });
        Ok(())
    }

    fn time_set(&self, id: i64, change: &Json) -> Result<(), String> {
        if self.time_entry(id)?["deleted"] == true {
            return Err(format!("the entry {id} is deleted"));
        }
        let object = change
            .as_object()
            .ok_or("the change is an object of duration, type, description and date")?;
        let mut change = RuleEdit {
            date: None,
            minutes: None,
            r#type: None,
            description: None,
        };
        for (key, value) in object {
            match (key.as_str(), value) {
                ("duration", minutes) => change.minutes = Some(minutes_of(minutes)?),
                ("type", Json::Null) => change.r#type = Some(None),
                ("type", named) => change.r#type = Some(Some(Named::read(named, "the type")?)),
                ("description", Json::Null) => change.description = Some(None),
                ("description", Json::String(text)) => {
                    change.description = Some(Some(text.clone()));
                }
                ("description", _) => return Err("the description is a text".to_owned()),
                ("date", date) => change.date = Some(day_of(date, &self.snapshot.zone)?),
                (other, _) => {
                    return Err(format!(
                        "an entry takes duration, type, description and date, not {other}"
                    ));
                }
            }
        }
        if change.date.is_none()
            && change.minutes.is_none()
            && change.r#type.is_none()
            && change.description.is_none()
        {
            return Err("the change names duration, type, description or date".to_owned());
        }
        time_entries::check_rule_record(
            change.date,
            change.minutes,
            change.description.as_ref().and_then(|text| text.as_deref()),
        )?;
        self.time_writes.borrow_mut().push(TimeWrite::Set(id));
        self.queue.borrow_mut().push(Queued::TimeSet { id, change });
        Ok(())
    }

    fn time_remove(&self, id: i64) -> Result<(), String> {
        if self.time_entry(id)?["deleted"] == true {
            return Err(format!("the entry {id} is deleted"));
        }
        self.time_writes.borrow_mut().push(TimeWrite::Removed(id));
        self.queue.borrow_mut().push(Queued::TimeRemove { id });
        Ok(())
    }

    fn project_time_tracking(&self) -> Result<Json, String> {
        let project = self.snapshot.project.id;
        let name_of = |field: Option<FieldId>| {
            field
                .and_then(|field| self.snapshot.fields.get(field))
                .map(|field| field.field.name.clone())
        };
        self.ask(move |conn, handle| {
            handle.block_on(async {
                let tracking = store_time::tracking(&mut *conn, project)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(json!({
                    "enabled": tracking.enabled,
                    "estimation": name_of(tracking.estimation_field_id),
                    "spent": name_of(tracking.spent_field_id),
                }))
            })
        })
    }

    fn project_work_types(&self) -> Result<Json, String> {
        let project = self.snapshot.project.id;
        self.ask(move |conn, handle| {
            handle.block_on(async {
                time_entries::Lists::load(&mut *conn, project)
                    .await
                    .map(|lists| Json::Array(lists.work_types()))
                    .map_err(|error| error.to_string())
            })
        })
    }

    fn project_time_attributes(&self) -> Result<Json, String> {
        let project = self.snapshot.project.id;
        self.ask(move |conn, handle| {
            handle.block_on(async {
                time_entries::Lists::load(&mut *conn, project)
                    .await
                    .map(|lists| Json::Array(lists.time_attributes()))
                    .map_err(|error| error.to_string())
            })
        })
    }

    fn working_minutes(&self, start_ms: i64, end_ms: i64) -> Result<Json, String> {
        let zone = self.snapshot.zone.clone();
        self.ask(move |conn, handle| {
            handle.block_on(async {
                let zone = jiff::tz::TimeZone::get(&zone)
                    .map_err(|_| format!("{zone} is no time zone this instance knows"))?;
                let moment = |ms: i64, what: &str| {
                    jiff::Timestamp::from_millisecond(ms)
                        .map(|at| at.to_zoned(zone.clone()))
                        .map_err(|error| format!("the {what} is outside the calendar: {error}"))
                };
                let start = moment(start_ms, "start")?;
                let end = moment(end_ms, "end")?;
                let schedule = crate::time::work_schedule(&mut *conn)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(json!(prostor_domain::time::working_minutes(
                    &schedule, &start, &end
                )))
            })
        })
    }

    fn comments_get(&self) -> Option<Json> {
        let snapshot = &self.snapshot;
        let mut items: Vec<Json> = snapshot
            .comments
            .iter()
            .map(|comment| {
                json!({
                    "id": comment.id,
                    "author": snapshot.logins.get(&comment.author_id)
                        .map(String::as_str)
                        .unwrap_or(&comment.author_id.to_string()),
                    "text": comment.text,
                    "created": comment.created_at.unix_timestamp_nanos() / 1_000_000,
                    "updated": comment.updated_at
                        .map(|at| json!(at.unix_timestamp_nanos() / 1_000_000))
                        .unwrap_or(Json::Null),
                    "deleted": comment.is_deleted(),
                    "restricted": !comment.audience_users.is_empty()
                        || !comment.audience_groups.is_empty(),
                })
            })
            .collect();
        // The run's own adds show as pending: their id waits for the apply step.
        for (text, author) in self.comment_adds.borrow().iter() {
            items.push(json!({
                "id": null,
                "author": author.clone().unwrap_or_default(),
                "text": text,
                "created": self.now,
                "updated": null,
                "deleted": false,
                "restricted": false,
                "pending": true,
            }));
        }
        Some(Json::Array(items))
    }

    fn comment_add(&self, text: &str, author: Option<&str>) -> Result<(), String> {
        comment_rules::text(text, false).map_err(|r| r.message)?;
        let author = author
            .map(str::trim)
            .filter(|login| !login.is_empty())
            .map(str::to_owned);
        self.comment_adds
            .borrow_mut()
            .push((text.to_owned(), author.clone()));
        self.queue.borrow_mut().push(Queued::CommentAdd {
            text: text.to_owned(),
            author,
        });
        Ok(())
    }

    fn comment_set(&self, id: i64, what: &str, value: &Json) -> Result<(), String> {
        if id <= 0 {
            return Err("name the comment by its id".to_owned());
        }
        match what {
            "text" => {
                let text = value.as_str().ok_or("the text is a string")?;
                comment_rules::text(text, true).map_err(|r| r.message)?;
            }
            "audience" => audience_ids(value)?,
            "deleted" => {
                value.as_bool().ok_or("deleted is true or false")?;
            }
            _ => return Err("a comment takes text, audience or deleted".to_owned()),
        }
        self.comment_touch.borrow_mut().push(id);
        self.queue.borrow_mut().push(Queued::CommentSet {
            id,
            what: what.to_owned(),
            value: value.clone(),
        });
        Ok(())
    }

    fn attachments_get(&self) -> Option<Json> {
        let snapshot = &self.snapshot;
        let mut items: Vec<Json> = snapshot
            .attachments
            .iter()
            .map(|file| {
                json!({
                    "id": file.id,
                    "name": file.name,
                    "size": file.size,
                    "contentType": file.content_type,
                    "author": snapshot.logins.get(&file.author_id)
                        .map(String::as_str)
                        .unwrap_or(&file.author_id.to_string()),
                    "created": file.created_at.unix_timestamp_nanos() / 1_000_000,
                    "width": file.width,
                    "height": file.height,
                    "comment": file.comment_id,
                })
            })
            .collect();
        for (name, content_type, comment) in self.file_adds.borrow().iter() {
            items.push(json!({
                "id": null,
                "name": name,
                "size": null,
                "contentType": content_type,
                "author": null,
                "created": self.now,
                "width": null,
                "height": null,
                "comment": comment,
                "pending": true,
            }));
        }
        Some(Json::Array(items))
    }

    fn attachment_content(&self, id: i64) -> Option<Json> {
        let file = self
            .snapshot
            .attachments
            .iter()
            .find(|file| file.id == id)?;
        Some(match self.snapshot.contents.get(&id) {
            Some(Some(base64)) => json!({ "base64": base64 }),
            _ => json!({ "tooLarge": file.size > CONTENT_EACH }),
        })
    }

    fn attachment_add(&self, input: &Json) -> Result<(), String> {
        let object = input.as_object().ok_or("the file is an object")?;
        let name = object
            .get("name")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .ok_or("name the file")?;
        file_rules::name(name).map_err(|r| r.message)?;
        let (bytes, from_uri) = if let Some(data_uri) = object.get("dataUri").and_then(Json::as_str)
        {
            decode_data_uri(data_uri)?
        } else if let Some(base64) = object.get("base64").and_then(Json::as_str) {
            (
                BASE64
                    .decode(base64.trim())
                    .map_err(|_| "the base64 content does not decode".to_owned())?,
                None,
            )
        } else {
            return Err("give the content as base64 or a data URI".to_owned());
        };
        if bytes.is_empty() {
            return Err("the file is empty".to_owned());
        }
        if bytes.len() > SCRIPT_FILE_MAX {
            return Err("the file is too large".to_owned());
        }
        let sniffed = file_rules::sniff(&bytes);
        let content_type = match (object.get("contentType").and_then(Json::as_str), from_uri) {
            (Some(given), _) => given.trim().to_owned(),
            (None, Some(from_uri)) => from_uri,
            (None, None) => sniffed.content_type().to_owned(),
        };
        // The comment the file lands on, when the script names one of this issue's.
        let comment = match object.get("comment") {
            None | Some(Json::Null) => None,
            Some(value) => {
                let id = value
                    .as_i64()
                    .filter(|id| *id > 0)
                    .ok_or("comment is a comment's id")?;
                Some(id)
            }
        };
        self.file_adds
            .borrow_mut()
            .push((name.to_owned(), content_type.clone(), comment));
        self.queue.borrow_mut().push(Queued::AttachmentAdd {
            name: name.to_owned(),
            bytes,
            content_type: (!content_type.is_empty()).then_some(content_type),
            comment,
        });
        Ok(())
    }

    fn attachment_set(&self, id: i64, what: &str, value: &Json) -> Result<(), String> {
        match what {
            "audience" => {
                if id <= 0 {
                    return Err("name the file by its id".to_owned());
                }
                audience_ids(value)?;
            }
            "deleted" => {
                if value.as_str() != Some("all") && !value.is_boolean() {
                    return Err("deleted is true, false or 'all'".to_owned());
                }
            }
            _ => return Err("a file takes audience or deleted".to_owned()),
        }
        if id > 0 {
            self.file_touch.borrow_mut().push(id);
        }
        self.queue.borrow_mut().push(Queued::AttachmentSet {
            id,
            what: what.to_owned(),
            value: value.clone(),
        });
        Ok(())
    }

    fn tracked(&self, key: &str) -> Option<Json> {
        let snapshot = &self.snapshot;
        let journal_of = |key: &str| snapshot.tracked.get(key).cloned();
        let (removed, added) = if let Some(direction) = key.strip_prefix("links:") {
            let kind = snapshot.find_link_type(direction)?;
            let matches = |item: &Json| {
                item.get("type").and_then(Json::as_i64) == Some(kind.id)
                    && item.get("side").and_then(Json::as_str).is_some_and(|side| {
                        let is_source = side == "source";
                        names::same(snapshot.direction_name(kind, is_source), direction)
                    })
            };
            let into = |items: Vec<Json>| {
                items
                    .into_iter()
                    .map(|item| {
                        item.get("issue")
                            .and_then(Json::as_i64)
                            .map(|id| snapshot.linked_json(id))
                            .unwrap_or(Json::Null)
                    })
                    .collect::<Vec<Json>>()
            };
            let sides = journal_of("links")?;
            (
                into(sides.0.into_iter().filter(matches).collect()),
                into(sides.1.into_iter().filter(matches).collect()),
            )
        } else if key == "time_entries" {
            let own = self.time_writes.borrow();
            let (removed, added) = journal_of(key)
                .or_else(|| (!own.is_empty()).then_some((Vec::new(), Vec::new())))?;
            // The journal keeps ids, an edited entry with a mark; the answer carries the
            // entries. The run's own writes show as the journal's would.
            let of = |items: &[Json], edited: bool| -> Vec<Json> {
                items
                    .iter()
                    .filter_map(|item| {
                        let id = item.get("id").and_then(Json::as_i64)?;
                        let mut entry = self
                            .snapshot
                            .time_entries
                            .iter()
                            .find(|entry| entry["id"] == id)?
                            .clone();
                        let marked =
                            edited || item.get("edited").and_then(Json::as_bool).unwrap_or(false);
                        if marked {
                            entry["edited"] = Json::Bool(true);
                        }
                        Some(entry)
                    })
                    .collect()
            };
            let (mut gone, mut came) = (of(&removed, false), of(&added, false));
            for write in own.iter() {
                match write {
                    TimeWrite::Add(pending) => came.push(pending.clone()),
                    TimeWrite::Set(id) => came.extend(of(&[json!({ "id": *id })], true)),
                    TimeWrite::Removed(id) => gone.extend(of(&[json!({ "id": *id })], false)),
                }
            }
            (gone, came)
        } else if key == "comments" || key == "attachments" || key == "boards" || key == "votes" {
            journal_of(key)?
        } else if key == "tags" {
            // The journal keeps tag ids; the answer shows the names and owners.
            let sides = journal_of("tags")?;
            let named = |items: Vec<Json>| {
                items
                    .into_iter()
                    .map(|item| {
                        item.as_i64()
                            .and_then(|id| snapshot.tracked_tags.get(&id).cloned())
                            .unwrap_or(Json::Null)
                    })
                    .collect::<Vec<Json>>()
            };
            (named(sides.0), named(sides.1))
        } else {
            return None;
        };
        Some(json!({ "added": added, "removed": removed }))
    }

    fn field_find(&self, name: &str) -> Option<Json> {
        let field = self.snapshot.find_field(name)?;
        let mut answer = json!({
            "name": field.field.name,
            "kind": field.kind.kind.key(),
            "multi": field.kind.multi,
            "required": !field.attached.can_be_empty,
            "canBeEmpty": field.attached.can_be_empty,
        });
        if let Some(set) = field.attached.set_id {
            // The names the field's set holds — the subtask sets copy values by name — and, for
            // a user field, its allowed accounts (2.3e-1, AUT-095): the logins its user set
            // holds, so a rule checks before it names someone the field refuses.
            let set_ids = vec![set];
            let values = self
                .ask(move |conn, handle| {
                    handle.block_on(async {
                        value_sets::values_of(&mut *conn, &set_ids)
                            .await
                            .map_err(|error| db(&error))
                    })
                })
                .ok()?;
            let names: Vec<String> = values.iter().map(|value| value.name.clone()).collect();
            if !names.is_empty() {
                answer["values"] = json!(names);
            }
            if field.kind.kind == FieldKind::User {
                let logins = self
                    .ask(move |conn, handle| {
                        handle.block_on(async {
                            value_sets::allowed_logins(&mut *conn, set)
                                .await
                                .map_err(|error| db(&error))
                        })
                    })
                    .ok()?;
                answer["allowed"] = json!(logins);
            }
        }
        Some(answer)
    }

    fn field_get(&self, name: &str) -> Result<Option<Json>, String> {
        let field = self
            .snapshot
            .find_field(name)
            .ok_or_else(|| format!("no field named {name} in this project"))?;
        Ok(self.field_json(field))
    }

    fn field_set(&self, name: &str, value: &Json, mode: &str) -> Result<(), String> {
        let field = self
            .snapshot
            .find_field(name)
            .ok_or_else(|| format!("no field named {name} in this project"))?
            .clone();
        let mode = match mode {
            "set" => Mode::Set,
            "add" => Mode::Add,
            "remove" => Mode::Remove,
            _ => return Err(format!("unknown write mode {mode}")),
        };
        if mode != Mode::Set && !field.kind.multi {
            return Err(format!("the field {} holds one value", field.field.name));
        }
        if mode == Mode::Set && value.is_null() && !field.attached.can_be_empty {
            return Err(format!("the field {} may not be empty", field.field.name));
        }
        let mut overlay = self.overlay.borrow_mut();
        let current = overlay
            .get(&field.id())
            .cloned()
            .or_else(|| {
                self.snapshot
                    .value_json(&field, self.snapshot.held.get(&field.id()))
            })
            .unwrap_or(Json::Null);
        let next = match mode {
            Mode::Set => {
                if field.kind.multi {
                    match value {
                        Json::Array(_) => value.clone(),
                        Json::Null => Json::Array(Vec::new()),
                        one => Json::Array(vec![one.clone()]),
                    }
                } else {
                    value.clone()
                }
            }
            Mode::Add => {
                let mut items = match current {
                    Json::Array(items) => items,
                    Json::Null => Vec::new(),
                    one => vec![one],
                };
                let coming = match value {
                    Json::Array(items) => items.clone(),
                    one => vec![one.clone()],
                };
                for item in coming {
                    if !items.contains(&item) {
                        items.push(item);
                    }
                }
                Json::Array(items)
            }
            Mode::Remove => {
                let items = match current {
                    Json::Array(items) => items,
                    Json::Null => Vec::new(),
                    one => vec![one],
                };
                let going: Vec<Json> = match value {
                    Json::Array(items) => items.clone(),
                    one => vec![one.clone()],
                };
                Json::Array(
                    items
                        .into_iter()
                        .filter(|item| !going.contains(item))
                        .collect(),
                )
            }
        };
        overlay.insert(field.id(), next.clone());
        drop(overlay);
        self.queue.borrow_mut().push(Queued::Field {
            field: field.id(),
            mode,
            value: next,
        });
        Ok(())
    }

    fn issues_find(&self, id: i64) -> Result<Option<Json>, String> {
        let own = self.snapshot.issue.id;
        if id == own {
            // The rule's own issue keeps its own richer object, overlay included.
            return Ok(None);
        }
        self.ask(move |conn, handle| {
            handle.block_on(async {
                let Some(issue) = issues::get(&mut *conn, id)
                    .await
                    .map_err(|error| db(&error))?
                else {
                    return Ok(None);
                };
                let fields = issue_values::of_project(&mut *conn, issue.project_id)
                    .await
                    .map_err(|error| db(&error))?;
                let held = issue_values::of_issue(&mut *conn, &issue, &fields)
                    .await
                    .map_err(|error| db(&error))?;
                let project = store_projects::get(&mut *conn, issue.project_id)
                    .await
                    .map_err(|error| db(&error))?
                    .map(|project| project.key);
                // Names for every reference the issue holds, as the snapshot builds its own.
                let mut names: BTreeMap<i64, String> = BTreeMap::new();
                let mut set_ids: Vec<i64> = Vec::new();
                let mut user_ids: Vec<i64> = Vec::new();
                for field in &fields.0 {
                    let Some(value) = held.get(&field.id()) else {
                        continue;
                    };
                    match field.kind.kind {
                        FieldKind::User => user_ids.extend_from_slice(value.refs()),
                        kind if kind.set_kind().is_some() => {
                            set_ids.extend_from_slice(value.refs())
                        }
                        _ => {}
                    }
                }
                for value in value_sets::get_values(&mut *conn, &set_ids)
                    .await
                    .map_err(|error| db(&error))?
                {
                    names.insert(value.id, value.name);
                }
                for user in users::get_many(&mut *conn, &user_ids)
                    .await
                    .map_err(|error| db(&error))?
                {
                    names.insert(user.id, user.username);
                }
                let value_of = |field: &ProjectField| -> Json {
                    let Some(value) = held.get(&field.id()) else {
                        return Json::Null;
                    };
                    let items: Vec<Json> = value
                        .refs()
                        .iter()
                        .map(|id| {
                            names
                                .get(id)
                                .map(|name| json!(name))
                                .unwrap_or_else(|| json!(id))
                        })
                        .collect();
                    match value {
                        Value::Refs(_) if field.kind.multi => Json::Array(items),
                        Value::Refs(_) => items.into_iter().next().unwrap_or(Json::Null),
                        Value::String(text) | Value::Text(text) => json!(text),
                        Value::Integer(number) | Value::Duration(number) => json!(number),
                        Value::Float(number) => serde_json::Number::from_f64(*number)
                            .map(Json::Number)
                            .unwrap_or(Json::Null),
                        Value::Date(date) => json!(date.to_string()),
                        Value::DateTime(at) => date_time_json(*at),
                    }
                };
                let mut map = serde_json::Map::new();
                for field in &fields.0 {
                    let value = value_of(field);
                    if value.is_null() {
                        continue;
                    }
                    // The built-in key when the field has one, else its folded display name.
                    let key = field
                        .field
                        .builtin
                        .clone()
                        .unwrap_or_else(|| field.field.name.trim().to_lowercase());
                    map.insert(key, value);
                }
                Ok(Some(json!({
                    "id": issue.id,
                    "number": issue
                        .number
                        .zip(project.as_deref())
                        .map(|(number, key)| format!("{key}-{number}")),
                    "summary": issue.summary,
                    "project": project,
                    "resolved": issue.resolved_at.is_some(),
                    "draft": issue.is_draft(),
                    "fields": Json::Object(map),
                })))
            })
        })
    }

    fn issue_field_set(
        &self,
        issue: i64,
        name: &str,
        value: &Json,
        mode: &str,
    ) -> Result<(), String> {
        let mode = match mode {
            "set" => Mode::Set,
            "add" => Mode::Add,
            "remove" => Mode::Remove,
            _ => return Err(format!("unknown write mode {mode}").to_owned()),
        };
        self.queue.borrow_mut().push(Queued::IssueField {
            issue,
            name: name.trim().to_owned(),
            mode,
            value: value.clone(),
        });
        Ok(())
    }

    fn journal_get(&self, key: &str, was: bool) -> Option<Json> {
        let snapshot = &self.snapshot;
        if let Some(system) = journal::system_key(key) {
            return Some(if was {
                snapshot
                    .was_system
                    .get(system)
                    .cloned()
                    .unwrap_or_else(|| self.issue_get(system).unwrap_or(Json::Null))
            } else {
                match system {
                    "summary" | "description" => self.issue_get(system).unwrap_or(Json::Null),
                    other => snapshot
                        .was_system
                        .get(other)
                        .cloned()
                        .map(|_| Json::Null)
                        .unwrap_or(Json::Null),
                }
            });
        }
        let field = snapshot.find_field(key)?;
        if was {
            return Some(
                snapshot
                    .was_fields
                    .get(&field.id())
                    .cloned()
                    .unwrap_or_else(|| {
                        snapshot
                            .value_json(field, snapshot.held.get(&field.id()))
                            .unwrap_or(Json::Null)
                    }),
            );
        }
        self.field_json(field)
    }

    fn changed(&self) -> Option<Json> {
        let snapshot = &self.snapshot;
        // The journal's pre-transaction maps hold exactly the keys this transaction touched;
        // fields answer by the display name `ctx.was` would resolve for them.
        let mut names: Vec<String> = snapshot
            .was_system
            .keys()
            .copied()
            .map(str::to_owned)
            .collect();
        for field in snapshot.was_fields.keys() {
            if let Some(found) = snapshot.fields.get(*field) {
                names.push(found.field.name.clone());
            }
        }
        Some(Json::Array(names.into_iter().map(Json::String).collect()))
    }

    fn webhook(&self, input: &Json) -> Result<(), String> {
        let url = input
            .get("url")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .ok_or("webhook needs the address it posts to")?
            .to_owned();
        let header = input
            .get("header")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|header| !header.is_empty())
            .unwrap_or(super::webhooks::TOKEN_HEADER)
            .to_owned();
        // The token stays a secret reference until the delivery opens it: the queue and the
        // job's payload never carry the value, only the setting it lives in (AUT-054).
        let token = match input.get("token") {
            None | Some(Json::Null) => None,
            Some(Json::String(text)) => Some(WebhookToken::Plain(text.clone())),
            Some(value @ Json::Object(fields))
                if fields.len() == 1 && fields.contains_key("$secret") =>
            {
                let _ = value;
                let name = fields["$secret"]
                    .as_str()
                    .ok_or("$secret names the setting")?;
                Some(WebhookToken::Setting(name.to_owned()))
            }
            Some(other) => {
                return Err(format!(
                    "the token is a string or a secret setting, not {other}"
                ));
            }
        };
        let payload = input
            .get("payload")
            .cloned()
            .filter(|payload| payload.is_object())
            .ok_or("webhook needs a payload object")?;
        let event = input
            .get("event")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned();
        self.queue.borrow_mut().push(Queued::Webhook(WebhookQueued {
            url,
            header,
            token,
            event,
            payload,
        }));
        Ok(())
    }

    fn input(&self) -> Option<Json> {
        self.input.clone()
    }

    fn target(&self) -> Json {
        self.target.clone()
    }

    fn silent(&self) -> bool {
        self.silent
    }

    fn flags(&self) -> Json {
        json!({
            "new": self.snapshot.flags.new,
            "submitted": self.snapshot.flags.submitted,
            "resolved": self.snapshot.flags.resolved,
            "unresolved": self.snapshot.flags.unresolved,
            "removed": self.snapshot.flags.removed,
        })
    }

    // --- the people, projects, tags and boards domains (2.3b-2, §4.4) ---

    fn actor(&self) -> Option<Json> {
        self.snapshot.actor.clone()
    }

    fn project(&self) -> Option<Json> {
        let project = &self.snapshot.project;
        Some(json!({
            "key": project.key,
            "name": project.name,
            "description": project.description,
            "leader": self.snapshot.leader,
            "archived": project.is_archived(),
        }))
    }

    fn users_find(&self, login: &str) -> Result<Option<Json>, String> {
        let login = login.trim().to_owned();
        if login.is_empty() {
            return Ok(None);
        }
        self.ask(move |conn, handle| {
            handle.block_on(async {
                match users::find_by_login(&mut *conn, &login).await {
                    Ok(Some(found)) => user_json(conn, &found.user).await.map(Some),
                    Ok(None) => Ok(None),
                    Err(error) => Err(db(&error)),
                }
            })
        })
    }

    fn access_check(
        &self,
        login: &str,
        what: &str,
        key: &str,
        scope: Option<&str>,
    ) -> Result<Json, String> {
        let login = login.trim().to_owned();
        let what = what.to_owned();
        let key = key.trim().to_owned();
        let scope = scope.map(str::to_owned);
        self.ask(move |conn, handle| {
            handle.block_on(async {
                let found = users::find_by_login(&mut *conn, &login)
                    .await
                    .map_err(db)?
                    .ok_or_else(|| format!("no account goes by {login}"))?;
                let account = found.user;
                match what.as_str() {
                    "permission" => {
                        let permission = Permission::parse(&key)
                            .ok_or_else(|| format!("{key} is no permission key"))?;
                        let access = crate::access::compile(conn, &account)
                            .await
                            .map_err(|error| error.to_string())?;
                        let answer = match scope.as_deref() {
                            None => access.has(permission),
                            Some(project_key) => {
                                let project = store_projects::by_key(&mut *conn, project_key)
                                    .await
                                    .map_err(db)?
                                    .ok_or_else(|| format!("no project is called {project_key}"))?;
                                access.has_in(permission, project.id)
                            }
                        };
                        Ok(json!(answer))
                    }
                    "role" => {
                        let roles = store_roles::all(&mut *conn).await.map_err(db)?;
                        let role = roles
                            .into_iter()
                            .find(|role| names::eq_own(&role.name, &key))
                            .ok_or_else(|| format!("no role is called {key}"))?;
                        let scope_project = match scope.as_deref() {
                            None => None,
                            Some(project_key) => Some(
                                store_projects::by_key(&mut *conn, project_key)
                                    .await
                                    .map_err(db)?
                                    .ok_or_else(|| format!("no project is called {project_key}"))?
                                    .id,
                            ),
                        };
                        // Every assignment that reaches the account: its own and its groups'.
                        // A global grant counts in any project (ACC-063).
                        let groups =
                            store_groups::of_user(&mut *conn, account.id, account.is_guest())
                                .await
                                .map_err(db)?;
                        let mut assignments = prostor_store::access::of_holder(
                            &mut *conn,
                            prostor_store::access::Holder::User(account.id),
                        )
                        .await
                        .map_err(db)?;
                        assignments.extend(
                            prostor_store::access::of_groups(&mut *conn, &groups)
                                .await
                                .map_err(db)?,
                        );
                        let answer = assignments.iter().any(|assignment| {
                            assignment.role_id == role.id
                                && match scope_project {
                                    None => true,
                                    Some(project) => {
                                        assignment.project_id.is_none()
                                            || assignment.project_id == Some(project)
                                    }
                                }
                        });
                        Ok(json!(answer))
                    }
                    "group" => {
                        let group = store_groups::find_by_name(&mut *conn, &key)
                            .await
                            .map_err(db)?
                            .ok_or_else(|| format!("no group is called {key}"))?;
                        let access = crate::access::compile(conn, &account)
                            .await
                            .map_err(|error| error.to_string())?;
                        Ok(json!(access.in_group(group)))
                    }
                    other => Err(format!("a check is permission, role or group, not {other}")),
                }
            })
        })
    }

    fn groups_find(&self, name: &str) -> Result<Option<Json>, String> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Ok(None);
        }
        self.ask(move |conn, handle| {
            handle.block_on(async {
                let Some(id) = store_groups::find_by_name(&mut *conn, &name)
                    .await
                    .map_err(db)?
                else {
                    return Ok(None);
                };
                let Some(group) = store_groups::get(&mut *conn, id).await.map_err(db)? else {
                    return Ok(None);
                };
                // Members page by name: the built-in groups add every account implicitly.
                let mut member_ids = Vec::new();
                let mut after = (String::new(), 0i64);
                loop {
                    let cursor = (after.0.as_str(), after.1);
                    let page: Vec<i64> = if group.builtin.is_some() {
                        store_groups::builtin_members(
                            &mut *conn,
                            group.builtin.as_deref() == Some("everyone"),
                            "",
                            cursor,
                            100,
                        )
                        .await
                        .map_err(db)?
                    } else {
                        store_groups::members(&mut *conn, group.id, "", cursor, 100)
                            .await
                            .map_err(db)?
                    };
                    let complete = page.len() < 100;
                    if let Some(&last) = page.last() {
                        let name = users::get(&mut *conn, last)
                            .await
                            .map_err(db)?
                            .map(|account| account.full_name)
                            .unwrap_or_default();
                        after = (name, last);
                    }
                    member_ids.extend(page);
                    if complete {
                        break;
                    }
                }
                let mut logins = Vec::new();
                for account in users::get_many(&mut *conn, &member_ids).await.map_err(db)? {
                    logins.push(account.username);
                }
                let project = match group.team_of {
                    Some(project) => store_projects::get(&mut *conn, project)
                        .await
                        .map_err(db)?
                        .map(|project| project.key),
                    None => None,
                };
                Ok(Some(json!({
                    "name": group.name,
                    "description": group.description,
                    "members": logins,
                    "all": group.builtin.is_some(),
                    "autoJoin": group.auto_join,
                    "team": group.is_team(),
                    "project": project,
                })))
            })
        })
    }

    fn projects_find(&self, key_or_name: &str) -> Result<Option<Json>, String> {
        let needle = key_or_name.trim().to_owned();
        if needle.is_empty() {
            return Ok(None);
        }
        self.ask(move |conn, handle| {
            handle.block_on(async {
                let mut found = store_projects::by_key(&mut *conn, &needle)
                    .await
                    .map_err(db)?;
                if found.is_none() {
                    let rows = prostor_store::search::catalog::projects(&mut *conn)
                        .await
                        .map_err(db)?;
                    let by_name = rows
                        .into_iter()
                        .find(|row| names::eq_own(&row.entry.name, &needle))
                        .map(|row| row.entry.id);
                    if let Some(id) = by_name {
                        found = store_projects::get(&mut *conn, id).await.map_err(db)?;
                    }
                }
                let Some(project) = found else {
                    return Ok(None);
                };
                let leader = match users::get(&mut *conn, project.owner_id).await {
                    Ok(account) => account
                        .map(|account| account.username)
                        .unwrap_or_else(|| project.owner_id.to_string()),
                    Err(error) => return Err(db(&error)),
                };
                Ok(Some(json!({
                    "key": project.key,
                    "name": project.name,
                    "description": project.description,
                    "leader": leader,
                    "archived": project.is_archived(),
                })))
            })
        })
    }

    fn project_fields(&self, key: &str) -> Result<Json, String> {
        let key = key.trim().to_owned();
        self.ask(move |conn, handle| {
            handle.block_on(async {
                let Some(project) = store_projects::by_key(&mut *conn, &key).await.map_err(db)?
                else {
                    return Err(format!("no project is called {key}"));
                };
                let fields = issue_values::of_project(&mut *conn, project.id)
                    .await
                    .map_err(|error| error.to_string())?;
                let sets: Vec<i64> = fields
                    .0
                    .iter()
                    .filter_map(|field| field.attached.set_id)
                    .collect();
                let values = value_sets::values_of(&mut *conn, &sets)
                    .await
                    .map_err(|error| db(&error))?;
                let mut items = Vec::with_capacity(fields.0.len());
                for field in &fields.0 {
                    let mut answer = json!({
                        "name": field.field.name,
                        "kind": field.kind.kind.key(),
                        "multi": field.kind.multi,
                        "required": !field.attached.can_be_empty,
                        "canBeEmpty": field.attached.can_be_empty,
                    });
                    if let Some(set) = field.attached.set_id {
                        // What a cross-project write needs: the names the set holds, and for a
                        // user field the accounts it accepts (as `ctx.field` answers locally).
                        let names: Vec<String> = values
                            .iter()
                            .filter(|value| value.set_id == set)
                            .map(|value| value.name.clone())
                            .collect();
                        if !names.is_empty() {
                            answer["values"] = json!(names);
                        }
                        if field.kind.kind == FieldKind::User {
                            let logins = value_sets::allowed_logins(conn, set)
                                .await
                                .map_err(|error| db(&error))?;
                            answer["allowed"] = json!(logins);
                        }
                    }
                    items.push(answer);
                }
                Ok(Json::Array(items))
            })
        })
    }

    fn tags_find(&self, name: &str, owner: Option<&str>) -> Result<Option<Json>, String> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Ok(None);
        }
        let owner = owner.map(str::to_owned);
        let me = self
            .snapshot
            .actor
            .as_ref()
            .and_then(|actor| actor.get("id").and_then(Json::as_i64).filter(|id| *id != 0));
        let Some(me) = me else {
            return Ok(None);
        };
        let groups = self.snapshot.actor_groups.clone();
        self.ask(move |conn, handle| {
            handle.block_on(async {
                // The folded name is how the tag catalog matches (ё → е and case).
                let folded = prostor_query::words::fold(&name);
                let entries =
                    prostor_store::search::catalog::tags(&mut *conn, me, &groups, &[folded])
                        .await
                        .map_err(db)?;
                if entries.is_empty() {
                    return Ok(None);
                }
                let wanted_owner = match owner.as_deref() {
                    None => None,
                    Some(login) => Some(
                        users::find_by_login(&mut *conn, login)
                            .await
                            .map_err(db)?
                            .ok_or_else(|| format!("no account goes by {login}"))?
                            .user
                            .id,
                    ),
                };
                let ids: Vec<i64> = entries.iter().map(|entry| entry.id).collect();
                let tags = store_tags::get_many(&mut *conn, &ids).await.map_err(db)?;
                // The actor's own tag of the name first, then the first visible one.
                let mut candidates = tags
                    .into_iter()
                    .filter(|tag| wanted_owner.is_none_or(|owner| tag.owner_id == owner));
                let chosen = candidates
                    .clone()
                    .find(|tag| tag.owner_id == me)
                    .or_else(|| candidates.next());
                let Some(tag) = chosen else {
                    return Ok(None);
                };
                let owner_login = users::get(&mut *conn, tag.owner_id)
                    .await
                    .map_err(db)?
                    .map(|account| account.username)
                    .unwrap_or_default();
                Ok(Some(json!({
                    "name": tag.name,
                    "owner": owner_login,
                    "color": tag.color,
                    "shared": !tag.view_users.is_empty() || !tag.view_groups.is_empty(),
                })))
            })
        })
    }

    fn searches_find(&self, name: &str) -> Result<Option<Json>, String> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Ok(None);
        }
        let me = self
            .snapshot
            .actor
            .as_ref()
            .and_then(|actor| actor.get("id").and_then(Json::as_i64).filter(|id| *id != 0));
        let Some(me) = me else {
            return Ok(None);
        };
        let groups = self.snapshot.actor_groups.clone();
        let target = name.to_lowercase();
        self.ask(move |conn, handle| {
            handle.block_on(async {
                // Saved searches page by folded name; stop once past the wanted one.
                let mut after: Option<(String, i64)> = None;
                loop {
                    let page = store_searches::listed(
                        &mut *conn,
                        me,
                        &groups,
                        store_searches::Listing::All,
                        after.clone(),
                        100,
                    )
                    .await
                    .map_err(db)?;
                    if page.is_empty() {
                        return Ok(None);
                    }
                    let passed = page
                        .iter()
                        .find(|search| search.name.trim().to_lowercase() >= target);
                    let Some(first) = passed else {
                        if let Some(last) = page.last() {
                            after = Some((last.name.clone(), last.id));
                        }
                        continue;
                    };
                    if !names::eq_own(first.name.trim(), &name) {
                        return Ok(None);
                    }
                    let owner_login = users::get(&mut *conn, first.owner_id)
                        .await
                        .map_err(db)?
                        .map(|account| account.username)
                        .unwrap_or_default();
                    return Ok(Some(json!({
                        "name": first.name,
                        "owner": owner_login,
                        "query": first.query,
                    })));
                }
            })
        })
    }

    fn boards_find(&self, name: &str) -> Result<Option<Json>, String> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Ok(None);
        }
        let me = self
            .snapshot
            .actor
            .as_ref()
            .and_then(|actor| actor.get("id").and_then(Json::as_i64).filter(|id| *id != 0));
        let Some(me) = me else {
            return Ok(None);
        };
        let read = self.snapshot.actor_read.clone();
        let groups = self.snapshot.actor_groups.clone();
        self.ask(move |conn, handle| {
            handle.block_on(async {
                let viewer = store_boards::Viewer {
                    me,
                    groups: &groups,
                    read: &read,
                };
                let entries =
                    prostor_store::search::catalog::boards(&mut *conn, &viewer, &[], true)
                        .await
                        .map_err(db)?;
                let Some(entry) = entries
                    .into_iter()
                    .find(|entry| names::eq_own(entry.name.trim(), &name))
                else {
                    return Ok(None);
                };
                let Some(board) = store_boards::get(&mut *conn, entry.id).await.map_err(db)? else {
                    return Ok(None);
                };
                let mut project_ids = board.projects.clone();
                project_ids.sort_unstable();
                project_ids.dedup();
                let projects = store_projects::get_many(&mut *conn, &project_ids)
                    .await
                    .map_err(db)?;
                let keys = projects
                    .into_iter()
                    .map(|project| project.key)
                    .collect::<Vec<String>>();
                let current = match board.auto_sprint_id {
                    Some(sprint) => store_boards::sprints::of_board(&mut *conn, board.id)
                        .await
                        .map_err(db)?
                        .into_iter()
                        .find(|found| found.id == sprint && !found.internal)
                        .map(|sprint| json!({ "name": sprint.name })),
                    None => None,
                };
                Ok(Some(json!({
                    "name": board.name,
                    "projects": keys,
                    "currentSprint": current,
                })))
            })
        })
    }

    fn board_sprints(&self, board: &str) -> Result<Json, String> {
        let board = board.trim().to_owned();
        let me = self
            .snapshot
            .actor
            .as_ref()
            .and_then(|actor| actor.get("id").and_then(Json::as_i64).filter(|id| *id != 0));
        let Some(me) = me else {
            return Ok(Json::Array(Vec::new()));
        };
        let read = self.snapshot.actor_read.clone();
        let groups = self.snapshot.actor_groups.clone();
        self.ask(move |conn, handle| {
            handle.block_on(async {
                let viewer = store_boards::Viewer {
                    me,
                    groups: &groups,
                    read: &read,
                };
                let entries =
                    prostor_store::search::catalog::boards(&mut *conn, &viewer, &[], true)
                        .await
                        .map_err(db)?;
                let Some(entry) = entries
                    .into_iter()
                    .find(|entry| names::eq_own(entry.name.trim(), &board))
                else {
                    return Err(format!("no board is called {board}"));
                };
                let sprints = store_boards::sprints::of_board(&mut *conn, entry.id)
                    .await
                    .map_err(db)?
                    .into_iter()
                    .filter(|sprint| !sprint.internal)
                    .map(|sprint| {
                        json!({
                            "name": sprint.name,
                            "start": sprint.starts_on.map(|date| date.to_string()),
                            "finish": sprint.ends_on.map(|date| date.to_string()),
                            "archived": sprint.archived_at.is_some(),
                        })
                    })
                    .collect::<Vec<Json>>();
                Ok(Json::Array(sprints))
            })
        })
    }

    fn issue_tags(&self) -> Option<Json> {
        let mut items = self.snapshot.tags.clone();
        for (name, on) in self.tag_writes.borrow().iter() {
            let same = |item: &Json| {
                item.get("name")
                    .and_then(Json::as_str)
                    .is_some_and(|known| names::eq_own(known, name))
            };
            if *on {
                if !items.iter().any(same) {
                    items.push(json!({ "name": name, "owner": null, "pending": true }));
                }
            } else {
                items.retain(|item| !same(item));
            }
        }
        Some(Json::Array(items))
    }

    fn tag_set(&self, name: &str, on: bool) -> Result<(), String> {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return Err("name the tag".to_owned());
        }
        self.tag_writes.borrow_mut().push((name.clone(), on));
        self.queue.borrow_mut().push(Queued::Tag { name, on });
        Ok(())
    }

    fn issue_boards(&self) -> Option<Json> {
        let mut items = self.snapshot.boards.clone();
        for (board, on) in self.board_writes.borrow().iter() {
            let same = |item: &Json| {
                item.get("name")
                    .and_then(Json::as_str)
                    .is_some_and(|known| names::eq_own(known, board))
            };
            if *on {
                if !items.iter().any(same) {
                    items.push(json!({ "name": board, "sprint": null, "pending": true }));
                }
            } else {
                items.retain(|item| !same(item));
            }
        }
        Some(Json::Array(items))
    }

    fn sprint_set(&self, board: &str, sprint: Option<&str>, on: bool) -> Result<(), String> {
        let board = board.trim().to_owned();
        if board.is_empty() {
            return Err("name the board".to_owned());
        }
        let sprint = sprint
            .map(str::trim)
            .filter(|sprint| !sprint.is_empty())
            .map(str::to_owned);
        self.board_writes.borrow_mut().push((board.clone(), on));
        self.queue
            .borrow_mut()
            .push(Queued::Sprint { board, sprint, on });
        Ok(())
    }

    fn issue_votes(&self) -> Option<Json> {
        let queued: i64 = self
            .vote_writes
            .borrow()
            .iter()
            .map(|(_, up)| if *up { 1 } else { -1 })
            .sum();
        let me = self
            .snapshot
            .actor
            .as_ref()
            .and_then(|actor| actor.get("login").and_then(Json::as_str).map(str::to_owned));
        let mine = self
            .vote_writes
            .borrow()
            .iter()
            .rev()
            .find_map(|(login, up)| {
                let login = login.clone().or_else(|| me.clone());
                (*up).then_some(login)
            });
        let mut json = json!({ "count": self.snapshot.issue.votes as i64 + queued, "me": null });
        if let Some(mine) = mine {
            json["me"] = json!(mine);
        }
        Some(json)
    }

    fn vote_check(&self, login: Option<&str>) -> Result<Json, String> {
        let issue = self.snapshot.issue.id;
        let login = trimmed(login);
        let actor = self.actor_id();
        self.ask(move |conn, handle| {
            handle.block_on(async {
                let who = resolve_who(&mut *conn, login, actor).await?;
                let voted = issues::voted(&mut *conn, &[issue], who)
                    .await
                    .map_err(|error| db(&error))?;
                Ok(json!(voted.contains(&issue)))
            })
        })
    }

    fn vote_set(&self, login: Option<&str>, up: bool) -> Result<(), String> {
        let login = login
            .map(str::trim)
            .filter(|login| !login.is_empty())
            .map(str::to_owned);
        self.vote_writes.borrow_mut().push((login.clone(), up));
        self.queue.borrow_mut().push(Queued::Vote { login, up });
        Ok(())
    }

    fn issue_watchers(&self) -> Option<Json> {
        let issue = self.snapshot.issue.id;
        let me = self
            .snapshot
            .actor
            .as_ref()
            .and_then(|actor| actor.get("login").and_then(Json::as_str).map(str::to_owned));
        let mine = self
            .watch_writes
            .borrow()
            .iter()
            .rev()
            .find_map(|(login, on)| {
                let login = login.clone().or_else(|| me.clone());
                (*on).then_some(login)
            });
        let count = self.ask(move |conn, handle| {
            handle.block_on(async {
                issues::watcher_counts(&mut *conn, &[issue])
                    .await
                    .map(|counts| counts.first().map(|&(_, count)| count).unwrap_or(0))
                    .map_err(|error| db(&error))
            })
        });
        let count = count.ok()?;
        let mut json = json!({ "count": count, "me": null });
        if let Some(mine) = mine {
            json["me"] = json!(mine);
        }
        Some(json)
    }

    fn watch_check(&self, login: Option<&str>) -> Result<Json, String> {
        let issue = self.snapshot.issue.id;
        let login = trimmed(login);
        let actor = self.actor_id();
        self.ask(move |conn, handle| {
            handle.block_on(async {
                let who = resolve_who(&mut *conn, login, actor).await?;
                let watched = issues::watched(&mut *conn, &[issue], who)
                    .await
                    .map_err(|error| db(&error))?;
                Ok(json!(watched.contains(&issue)))
            })
        })
    }

    fn watch_set(&self, login: Option<&str>, on: bool) -> Result<(), String> {
        let login = login
            .map(str::trim)
            .filter(|login| !login.is_empty())
            .map(str::to_owned);
        self.watch_writes.borrow_mut().push((login.clone(), on));
        self.queue.borrow_mut().push(Queued::Watch { login, on });
        Ok(())
    }

    // --- the search, command, mail, HTTP, settings, message and date domains (2.3b-3, §4.5)
    // ---

    fn settings_get(&self, key: &str) -> Option<Json> {
        self.snapshot.settings.get(key).cloned()
    }

    fn search(&self, query: &str, opts: &Json) -> Result<Json, String> {
        let query = query.trim().to_owned();
        if query.is_empty() {
            return Err("a search needs its query".to_owned());
        }
        let as_login = opts.get("as").and_then(Json::as_str).map(str::to_owned);
        let project_key = opts
            .get("project")
            .and_then(Json::as_str)
            .map(str::to_owned);
        let tag_name = opts.get("tag").and_then(Json::as_str).map(str::to_owned);
        let search_name = opts
            .get("savedSearch")
            .and_then(Json::as_str)
            .map(str::to_owned);
        let limit = opts
            .get("limit")
            .and_then(Json::as_u64)
            .unwrap_or(20)
            .clamp(1, u64::from(crate::search::LIMIT_MAX));
        let actor = self.actor_id();
        let issue_project = self.snapshot.issue.project_id;
        self.ask(move |conn, handle| {
            handle.block_on(async {
                // Whose eyes the query resolves through: the named account's, else the
                // triggering one's.
                let account_id = match as_login.as_deref() {
                    Some(login) => {
                        let login = login.trim();
                        if login.is_empty() {
                            return Err("as names an account".to_owned());
                        }
                        users::find_by_login(&mut *conn, login)
                            .await
                            .map_err(|error| db(&error))?
                            .ok_or_else(|| format!("no account goes by {login}"))?
                            .user
                            .id
                    }
                    None => actor.ok_or("this run has no account to search as")?,
                };
                let account = users::get(&mut *conn, account_id)
                    .await
                    .map_err(|error| db(&error))?
                    .ok_or("the account is gone")?;
                let viewer = crate::access::compile(&mut *conn, &account)
                    .await
                    .map_err(|error| error.to_string())?;
                let project = match project_key.as_deref() {
                    Some(key) => Some(
                        store_projects::by_key(&mut *conn, key)
                            .await
                            .map_err(|error| db(&error))?
                            .ok_or_else(|| format!("no project is called {key}"))?
                            .id,
                    ),
                    None => None,
                };
                let groups = store_groups::of_user(&mut *conn, account_id, account.is_guest())
                    .await
                    .map_err(|error| db(&error))?;
                let tag = match tag_name.as_deref() {
                    Some(name) => {
                        // The folded name is how the tag catalog matches (ё → е and case).
                        let folded = prostor_query::words::fold(name);
                        let entries = prostor_store::search::catalog::tags(
                            &mut *conn,
                            account_id,
                            &groups,
                            &[folded],
                        )
                        .await
                        .map_err(|error| db(&error))?;
                        Some(
                            entries
                                .first()
                                .ok_or_else(|| format!("no tag is called {name}"))?
                                .id,
                        )
                    }
                    None => None,
                };
                let saved_search = match search_name.as_deref() {
                    Some(name) => {
                        let target = name.trim().to_lowercase();
                        let mut after: Option<(String, i64)> = None;
                        let mut found = None;
                        loop {
                            let page = store_searches::listed(
                                &mut *conn,
                                account_id,
                                &groups,
                                store_searches::Listing::All,
                                after.clone(),
                                100,
                            )
                            .await
                            .map_err(|error| db(&error))?;
                            if page.is_empty() {
                                break;
                            }
                            match page
                                .iter()
                                .find(|search| search.name.trim().to_lowercase() >= target)
                            {
                                Some(first) => {
                                    if names::eq_own(first.name.trim(), name.trim()) {
                                        found = Some(first.id);
                                    }
                                    break;
                                }
                                None => {
                                    if let Some(last) = page.last() {
                                        after = Some((last.name.clone(), last.id));
                                    }
                                }
                            }
                        }
                        Some(found.ok_or_else(|| format!("no saved search is called {name}"))?)
                    }
                    None => None,
                };
                let input = crate::search::SearchInput {
                    text: query,
                    project,
                    tag,
                    saved_search,
                    limit: u32::try_from(limit).unwrap_or(20),
                    ..crate::search::SearchInput::default()
                };
                let (ids, total) = crate::search::matching(
                    &mut *conn,
                    &viewer,
                    input,
                    u32::try_from(limit).unwrap_or(20),
                )
                .await
                .map_err(|error| error.to_string())?;
                let found = issues::get_many(&mut *conn, &ids)
                    .await
                    .map_err(|error| db(&error))?;
                let mut project_ids: Vec<ProjectId> =
                    found.iter().map(|issue| issue.project_id).collect();
                project_ids.push(issue_project);
                let projects = store_projects::get_many(&mut *conn, &project_ids)
                    .await
                    .map_err(|error| db(&error))?;
                let key_of = |id: ProjectId| -> Option<String> {
                    projects
                        .iter()
                        .find(|project| project.id == id)
                        .map(|project| project.key.clone())
                };
                let list: Vec<Json> = found
                    .iter()
                    .map(|issue| {
                        json!({
                            "id": issue.id,
                            "number": issue
                                .number
                                .and_then(|number| key_of(issue.project_id)
                                    .map(|key| format!("{key}-{number}"))),
                            "summary": issue.summary,
                            "project": key_of(issue.project_id),
                        })
                    })
                    .collect();
                Ok(json!({ "issues": list, "total": total }))
            })
        })
    }

    fn apply_command(&self, text: &str, as_login: Option<&str>) -> Result<Json, String> {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return Err("a command needs its line".to_owned());
        }
        let as_login = trimmed(as_login);
        let issue = self.snapshot.issue.id;
        let actor = self.actor_id();
        // The plan resolves read-only over the bridge (the dictionary, the clock and the
        // resolver touch nothing): the rule learns at once whether its line speaks. The write
        // itself queues — the apply step plays it inside the transaction, where the issue's
        // rows are already this run's to change (a second transaction would only wait on them).
        let queued_text = text.clone();
        let (plan, acting_login) = self.ask(move |conn, handle| {
            handle.block_on(async {
                let acting = command_access(&mut *conn, actor, as_login.as_deref()).await?;
                let input = crate::commands::ApplyInput {
                    text,
                    issues: vec![issue],
                    ..crate::commands::ApplyInput::default()
                };
                let names = crate::commands::dictionary::load(&mut *conn, &acting, &input.issues)
                    .await
                    .map_err(|error| error.to_string())?;
                let clock =
                    crate::search::clock(&mut *conn, &crate::search::SearchInput::default())
                        .await
                        .map_err(|error| error.to_string())?;
                let resolved = crate::commands::resolve::resolve(
                    &mut *conn,
                    &input.text,
                    &names,
                    &acting,
                    &input,
                    &clock,
                )
                .await
                .map_err(|error| error.to_string())?;
                let problems: Vec<String> = resolved
                    .problems
                    .iter()
                    .map(|problem| {
                        let detail = problem
                            .params
                            .iter()
                            .map(|(key, value)| format!("{key}={value}"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        if detail.is_empty() {
                            format!("{:?}", problem.code)
                        } else {
                            format!("{:?} ({detail})", problem.code)
                        }
                    })
                    .collect();
                Ok::<_, String>((problems, as_login.clone()))
            })
        })?;
        let ok = plan.is_empty();
        if ok {
            self.queue.borrow_mut().push(Queued::Command {
                text: queued_text,
                as_login: acting_login,
            });
        }
        Ok(json!({ "ok": ok, "problems": plan }))
    }

    fn email(&self, input: &Json) -> Result<(), String> {
        let to_raw = input
            .get("to")
            .map(|value| match value {
                Json::String(text) => text.trim().to_owned(),
                who => who
                    .get("login")
                    .and_then(Json::as_str)
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_owned(),
            })
            .filter(|to| !to.is_empty())
            .ok_or("email needs who it writes to")?;
        let subject = input
            .get("subject")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|subject| !subject.is_empty())
            .ok_or("email needs a subject")?
            .to_owned();
        let text = input
            .get("text")
            .and_then(Json::as_str)
            .filter(|text| !text.trim().is_empty())
            .ok_or("email needs its text")?
            .to_owned();
        let html = input
            .get("html")
            .and_then(Json::as_str)
            .filter(|html| !html.trim().is_empty())
            .map(str::to_owned);
        // An address goes as written; a login resolves to the account's address.
        let to = if to_raw.contains('@') {
            to_raw
        } else {
            let login = to_raw.clone();
            self.ask(move |conn, handle| {
                handle.block_on(async {
                    users::find_by_login(&mut *conn, &login)
                        .await
                        .map_err(|error| db(&error))?
                        .filter(|found| found.user.email.is_some())
                        .and_then(|found| found.user.email)
                        .ok_or_else(|| format!("no email is known for {login}"))
                })
            })?
        };
        let sender = self.snapshot.set_title.clone();
        self.queue.borrow_mut().push(Queued::Email {
            to,
            subject,
            text,
            html,
            sender,
        });
        Ok(())
    }

    fn http(&self, input: &Json) -> Result<Json, String> {
        const CALLS_MAX: usize = 20;
        const BYTES_MAX: usize = 1024 * 1024;
        let shared =
            super::http::shared().ok_or("this instance has no outbound HTTP client registered")?;
        let method = input
            .get("method")
            .and_then(Json::as_str)
            .unwrap_or("GET")
            .to_owned();
        // The address may itself be a secret (AUT-088's per-project URLs): the marker resolves
        // here, where the unsealed values live, and never becomes script text. A secret may
        // name several addresses — whitespace or commas — and the request goes to each; the
        // answer the script sees is the first failing one, or the last.
        let from_secret = matches!(
            input.get("url"),
            Some(Json::Object(fields)) if fields.len() == 1 && fields.contains_key("$secret")
        );
        let url_text = match input.get("url") {
            Some(Json::Object(fields)) if fields.len() == 1 && fields.contains_key("$secret") => {
                let name = fields["$secret"]
                    .as_str()
                    .ok_or("$secret names the setting")?
                    .to_owned();
                self.snapshot
                    .secrets
                    .get(&name)
                    .cloned()
                    .ok_or_else(|| format!("no secret setting answers {name}"))?
            }
            Some(Json::String(text)) => text.trim().to_owned(),
            _ => String::new(),
        };
        let addresses: Vec<String> = if from_secret {
            url_text
                .split([' ', '\t', '\r', '\n', ','])
                .map(str::trim)
                .filter(|address| !address.is_empty())
                .map(str::to_owned)
                .collect()
        } else {
            vec![url_text]
        };
        if addresses.is_empty() {
            return Err("the address is empty".to_owned());
        }
        // A `{$secret: name}` node resolves here, where the unsealed secrets live: the value
        // becomes request text and nothing else (AUT-054).
        let secret = |value: &Json| -> Result<String, String> {
            match value {
                Json::Object(fields) if fields.len() == 1 && fields.contains_key("$secret") => {
                    let name = value["$secret"]
                        .as_str()
                        .ok_or("$secret names the setting")?;
                    self.snapshot
                        .secrets
                        .get(name)
                        .cloned()
                        .ok_or_else(|| format!("no secret setting answers {name}"))
                }
                Json::String(text) => Ok(text.clone()),
                other => Err(format!(
                    "a header, query or form value is a string or a secret, not {other}"
                )),
            }
        };
        let mut headers: Vec<(String, String)> = Vec::new();
        if let Some(given) = input.get("headers").and_then(Json::as_object) {
            for (name, value) in given {
                headers.push((name.clone(), secret(value)?));
            }
        }
        let query: Vec<(String, String)> = match input.get("query").and_then(Json::as_object) {
            Some(given) => given
                .iter()
                .map(|(name, value)| Ok((name.clone(), secret(value)?)))
                .collect::<Result<Vec<_>, String>>()?,
            None => Vec::new(),
        };
        if let Some(auth) = input.get("auth").and_then(Json::as_object) {
            if let Some(bearer) = auth.get("bearer") {
                headers.push((
                    "authorization".to_owned(),
                    format!("Bearer {}", secret(bearer)?),
                ));
            } else if let Some(basic) = auth.get("basic").and_then(Json::as_object) {
                let user = basic.get("user").and_then(Json::as_str).unwrap_or_default();
                let password = basic
                    .get("password")
                    .ok_or("basic auth needs its password")?;
                let plain = format!("{user}:{}", secret(password)?);
                headers.push((
                    "authorization".to_owned(),
                    format!("Basic {}", BASE64.encode(plain.as_bytes())),
                ));
            }
        }
        let timeout = input
            .get("timeout")
            .and_then(Json::as_u64)
            .map(|ms| std::time::Duration::from_millis(ms.clamp(1, 180_000)))
            .unwrap_or(super::http::TIMEOUT_DEFAULT)
            .min(super::http::TIMEOUT_MAX);
        let mut last: Option<Json> = None;
        for address in &addresses {
            super::http::guard(&method, address, shared.allow_private)?;
            let calls = self.http_calls.get() + 1;
            if calls > CALLS_MAX {
                return Err(format!(
                    "this execution has spent its {CALLS_MAX} HTTP requests"
                ));
            }
            self.http_calls.set(calls);
            let mut url = url::Url::parse(address)
                .map_err(|error| format!("the address is not a URL: {error}"))?;
            for (name, value) in &query {
                url.query_pairs_mut().append_pair(name, value);
            }
            // The cookie jar: one per host across the execution's calls (§4.5).
            let host = url.host_str().unwrap_or_default().to_owned();
            let mut call_headers = headers.clone();
            if let Some(cookies) = self.cookies.borrow().get(&host) {
                let joined = cookies
                    .iter()
                    .map(|(name, value)| format!("{name}={value}"))
                    .collect::<Vec<_>>()
                    .join("; ");
                call_headers.push(("cookie".to_owned(), joined));
            }
            let body = match input.get("body") {
                None | Some(Json::Null) => super::http::Body::None,
                Some(body) => match super::http::render(body)? {
                    Some((content_type, bytes)) => super::http::Body::Text {
                        content_type,
                        bytes,
                    },
                    None => super::http::Body::None,
                },
            };
            let budget = BYTES_MAX.saturating_sub(self.http_bytes.get());
            if budget == 0 {
                return Err("this execution has spent its 1 MB of HTTP responses".to_owned());
            }
            let call = super::http::Call {
                method: method.clone(),
                url: url.to_string(),
                headers: call_headers,
                body,
                timeout,
                budget,
            };
            let answer = self.ask(move |_conn, handle| {
                handle.block_on(async { super::http::call(shared, call).await })
            })?;
            for (name, value) in &answer.headers {
                if name.eq_ignore_ascii_case("set-cookie")
                    && let Some((pair, _)) = value.split_once(';')
                    && let Some((cookie_name, cookie_value)) = pair.split_once('=')
                {
                    self.cookies
                        .borrow_mut()
                        .entry(host.clone())
                        .or_default()
                        .push((
                            cookie_name.trim().to_owned(),
                            cookie_value.trim().to_owned(),
                        ));
                }
            }
            let spent = self.http_bytes.get() + answer.bytes.len();
            if spent > BYTES_MAX {
                return Err("this execution has spent its 1 MB of HTTP responses".to_owned());
            }
            self.http_bytes.set(spent);
            let mut header_map = serde_json::Map::new();
            for (name, value) in &answer.headers {
                let key = name.to_ascii_lowercase();
                match header_map.get(&key) {
                    Some(Json::String(there)) => {
                        let joined = format!("{there}, {value}");
                        header_map.insert(key, Json::String(joined));
                    }
                    _ => {
                        header_map.insert(key, Json::String(value.clone()));
                    }
                }
            }
            let content_type = answer
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                .map(|(_, value)| value.clone())
                .unwrap_or_default();
            let text = String::from_utf8_lossy(&answer.bytes).into_owned();
            let json = if content_type.contains("json") {
                serde_json::from_str::<Json>(&text).ok()
            } else {
                None
            };
            let failed = !(200..300).contains(&answer.status);
            let seen = json!({
                "status": answer.status,
                "ok": !failed,
                "headers": Json::Object(header_map),
                "contentType": content_type,
                "text": text,
                "json": json,
            });
            if failed {
                return Ok(seen);
            }
            last = Some(seen);
        }
        Ok(last.unwrap_or(Json::Null))
    }

    fn i18n(&self, key: &str, params: &Json) -> Result<String, String> {
        Ok(translate(
            &self.snapshot.messages,
            &self.snapshot.language,
            key,
            params,
        ))
    }

    fn dates(&self, op: &str, input: &Json) -> Result<Json, String> {
        let zone_of = |input: &Json| -> Result<jiff::tz::TimeZone, String> {
            let name = input
                .get("zone")
                .and_then(Json::as_str)
                .filter(|zone| !zone.trim().is_empty())
                .unwrap_or(&self.snapshot.zone);
            jiff::tz::TimeZone::get(name)
                .map_err(|_| format!("{name} is no time zone this instance knows"))
        };
        let ms_of = |input: &Json, key: &str| -> Result<jiff::Timestamp, String> {
            let ms = input
                .get(key)
                .and_then(Json::as_i64)
                .ok_or("the moment comes as milliseconds")?;
            jiff::Timestamp::from_millisecond(ms)
                .map_err(|error| format!("the moment is outside the calendar: {error}"))
        };
        match op {
            "format" => {
                let zone = zone_of(input)?;
                let at = ms_of(input, "ms")?.to_zoned(zone).datetime();
                let pattern = input
                    .get("pattern")
                    .and_then(Json::as_str)
                    .unwrap_or_default();
                Ok(Json::String(format_with(at, pattern)))
            }
            "parse" => {
                let zone = zone_of(input)?;
                let text = input.get("text").and_then(Json::as_str).unwrap_or_default();
                let pattern = input
                    .get("pattern")
                    .and_then(Json::as_str)
                    .unwrap_or_default();
                match parse_with(text, pattern, &zone) {
                    Some(at) => Ok(json!(at.timestamp().as_millisecond())),
                    None => Ok(Json::Null),
                }
            }
            "start_of_day" => {
                let zone = zone_of(input)?;
                let at = ms_of(input, "ms")?.to_zoned(zone.clone());
                let start = jiff::civil::Date::new(at.year(), at.month(), at.day())
                    .map_err(|error| format!("the day does not exist: {error}"))?
                    .at(0, 0, 0, 0)
                    .to_zoned(zone)
                    .map_err(|error| format!("the day does not start: {error}"))?;
                Ok(json!(start.timestamp().as_millisecond()))
            }
            "date_only" => {
                let zone = zone_of(input)?;
                let at = ms_of(input, "ms")?.to_zoned(zone);
                // The stored form of a date-only field (§4.5): the local day as 12:00 UTC,
                // noon keeping the day the same in every zone.
                let noon = jiff::civil::Date::new(at.year(), at.month(), at.day())
                    .map_err(|error| format!("the day does not exist: {error}"))?
                    .at(12, 0, 0, 0)
                    .to_zoned(jiff::tz::TimeZone::UTC)
                    .map_err(|error| format!("the day does not store: {error}"))?;
                Ok(json!(noon.timestamp().as_millisecond()))
            }
            "same_day" => {
                let zone = zone_of(input)?;
                let a = ms_of(input, "a")?.to_zoned(zone.clone());
                let b = ms_of(input, "b")?.to_zoned(zone);
                Ok(json!(
                    (a.year(), a.month(), a.day()) == (b.year(), b.month(), b.day())
                ))
            }
            "iso" => {
                let zone = zone_of(input)?;
                let at = ms_of(input, "ms")?.to_zoned(zone);
                // Seconds precision with the zone's offset — the shape `fromIso` reads back.
                let seconds = at.offset().seconds();
                let (sign, seconds) = if seconds < 0 {
                    ('-', -seconds)
                } else {
                    ('+', seconds)
                };
                let text = format!(
                    "{}{}{:02}:{:02}",
                    format_with(at.datetime(), "YYYY-MM-DDTHH:mm:ss"),
                    sign,
                    seconds / 3600,
                    (seconds % 3600) / 60
                );
                Ok(Json::String(text))
            }
            "from_iso" => {
                let text = input.get("text").and_then(Json::as_str).unwrap_or_default();
                let civil = text
                    .parse::<jiff::civil::DateTime>()
                    .ok()
                    .and_then(|at| at.to_zoned(jiff::tz::TimeZone::UTC).ok())
                    .map(|zoned| zoned.timestamp());
                match text.parse::<jiff::Timestamp>().ok().or(civil) {
                    Some(at) => Ok(json!(at.as_millisecond())),
                    None => Ok(Json::Null),
                }
            }
            "now" => Ok(json!(self.now)),
            other => Err(format!("{other} is not a date operation")),
        }
    }
}

/// A civil datetime as a pattern's tokens write it: `YYYY`, `MM`, `DD`, `HH`, `mm`, `ss`,
/// anything else passes through as written (AUT-055).
fn format_with(at: jiff::civil::DateTime, pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len() + 4);
    let mut rest = pattern;
    while !rest.is_empty() {
        let (token, size) = ["YYYY", "MM", "DD", "HH", "mm", "ss"]
            .into_iter()
            .find(|token| rest.starts_with(token))
            .map(|token| (token, token.len()))
            .unwrap_or(("", 1));
        match token {
            "YYYY" => out.push_str(&format!("{:04}", at.year())),
            "MM" => out.push_str(&format!("{:02}", at.month())),
            "DD" => out.push_str(&format!("{:02}", at.day())),
            "HH" => out.push_str(&format!("{:02}", at.hour())),
            "mm" => out.push_str(&format!("{:02}", at.minute())),
            "ss" => out.push_str(&format!("{:02}", at.second())),
            _ => out.push(rest.chars().next().unwrap_or_default()),
        }
        rest = &rest[size..];
    }
    out
}

/// Text read by a pattern in a zone as a civil datetime; `None` when the text strays from the
/// pattern or the datetime is not one.
fn parse_with(text: &str, pattern: &str, zone: &jiff::tz::TimeZone) -> Option<jiff::Zoned> {
    let mut year: Option<i16> = None;
    let mut month: Option<u8> = None;
    let mut day: Option<u8> = None;
    let mut hour = 0u8;
    let mut minute = 0u8;
    let mut second = 0u8;
    let mut rest = text;
    let mut pattern_rest = pattern;
    let mut token = String::new();
    while !pattern_rest.is_empty() {
        let (size, width, slot): (usize, usize, &str) = if pattern_rest.starts_with("YYYY") {
            (4, 4, "year")
        } else if pattern_rest.starts_with("MM") {
            (2, 2, "month")
        } else if pattern_rest.starts_with("DD") {
            (2, 2, "day")
        } else if pattern_rest.starts_with("HH") {
            (2, 2, "hour")
        } else if pattern_rest.starts_with("mm") {
            (2, 2, "minute")
        } else if pattern_rest.starts_with("ss") {
            (2, 2, "second")
        } else {
            let literal = pattern_rest.chars().next().unwrap_or_default();
            let got = rest.chars().next().unwrap_or_default();
            if literal != got {
                return None;
            }
            rest = &rest[literal.len_utf8()..];
            pattern_rest = &pattern_rest[literal.len_utf8()..];
            continue;
        };
        token.clear();
        for _ in 0..width {
            match rest.chars().next() {
                Some(digit) if digit.is_ascii_digit() => {
                    token.push(digit);
                    rest = &rest[1..];
                }
                _ => return None,
            }
        }
        let value: i64 = token.parse().ok()?;
        match slot {
            "year" => year = Some(i16::try_from(value).ok()?),
            "month" => month = Some(u8::try_from(value).ok()?),
            "day" => day = Some(u8::try_from(value).ok()?),
            "hour" => hour = u8::try_from(value).ok()?,
            "minute" => minute = u8::try_from(value).ok()?,
            "second" => second = u8::try_from(value).ok()?,
            _ => unreachable!("the slots are all named above"),
        }
        pattern_rest = &pattern_rest[size..];
    }
    if !rest.is_empty() {
        return None;
    }
    let date =
        jiff::civil::Date::new(year?, i8::try_from(month?).ok()?, i8::try_from(day?).ok()?).ok()?;
    date.at(
        i8::try_from(hour).ok()?,
        i8::try_from(minute).ok()?,
        i8::try_from(second).ok()?,
        0,
    )
    .to_zoned(zone.clone())
    .ok()
}
