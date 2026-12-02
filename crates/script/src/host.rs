//! The host bridge (§4): everything the sandbox asks the embedder for. The crate itself knows no
//! SQL, no clock source and no sink for console lines — the service implements [`Host`] and
//! decides what each answer means. The execution of 2.3a-3 grows the issue domain here: reads
//! answer from the snapshot the service built before the run, writes queue for the apply step
//! after it — the sandbox never waits on the database.

use serde_json::Value as Json;

/// A captured console level (AUT-115). `log` is also what `console.debug` maps to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Log,
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn key(self) -> &'static str {
        match self {
            Level::Log => "log",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

/// What the sandbox asks of its embedder: the deterministic clock and randomness scripts see,
/// and the console capture. Everything a script can do beyond pure computation arrives through
/// the host in later parts — never through the runtime itself.
pub trait Host {
    /// What `Date.now()` answers, in milliseconds since the Unix epoch. One value per execution
    /// keeps runs reproducible; the engine passes the transaction's time.
    fn now_ms(&self) -> i64;

    /// What `Math.random()` answers: a value in `[0, 1)`. The host owns the seed.
    fn random(&self) -> f64;

    /// One `console` line (AUT-115): already attributed to the module whose top-level code or
    /// rule ran it. The host buffers and persists; output never reaches any other console.
    fn log(&self, module: &str, level: Level, message: &str);

    // --- the issue domain of the engine (2.3a-3, §4.2's core) ---
    // The default answers are the compile path's: a module's top-level code has no issue in
    // hand, so the compile-time hosts need none of this. Values cross as JSON: set values and
    // accounts go by their names (the readable form), ids stay numbers.

    /// One system property of the issue the rule runs on: `id`, `number`, `summary`,
    /// `description`, `reporter`, `project`, `created`, `updated`, `resolved`, `draft`.
    fn issue_get(&self, _key: &str) -> Option<Json> {
        None
    }

    /// Writes one system property (`summary`, `description`): queued, applied after the run.
    fn issue_set(&self, _key: &str, _value: &Json) -> Result<(), String> {
        Err("this run has no issue to write".to_owned())
    }

    /// A field's definition by its display name (spaces allowed, case-insensitive), as
    /// `ctx.field` answers it.
    fn field_find(&self, _name: &str) -> Option<Json> {
        None
    }

    /// The issue's current value of the field with this name — the run's own writes included.
    fn field_get(&self, _name: &str) -> Result<Option<Json>, String> {
        Err("this run has no issue to read".to_owned())
    }

    /// Writes the field with this name: `mode` is `set` (replace or clear with `null`),
    /// `add` or `remove` (multi-value set semantics). Queued, applied after the run.
    fn field_set(&self, _name: &str, _value: &Json, _mode: &str) -> Result<(), String> {
        Err("this run has no issue to write".to_owned())
    }

    /// Another issue by its id — `ctx.issues.find` (the sets of links and subtasks reach past
    /// the issue the rule runs on): `{id, number, summary, project, resolved, draft, fields}`,
    /// where `fields` maps each field's built-in key (its folded display name when it has none)
    /// to the value `ctx.issue.get` would answer. `null` when no issue goes by the id — the
    /// issue the rule runs on included, which keeps its own richer object.
    fn issues_find(&self, _id: i64) -> Result<Option<Json>, String> {
        Err("this run cannot read other issues".to_owned())
    }

    /// Writes a field of another issue by its id, the name resolved in that issue's project:
    /// `mode` is `set` (replace or clear with `null`), `add` or `remove`. Queued, applied inside
    /// the run's transaction; the write feeds the journal, so the other issue's own rules hear
    /// it in the same cascade.
    fn issue_field_set(
        &self,
        _issue: i64,
        _name: &str,
        _value: &Json,
        _mode: &str,
    ) -> Result<(), String> {
        Err("this run cannot write other issues".to_owned())
    }

    /// The journal's view of a key (a field's display name, or `summary`, `description`,
    /// `project`, `visibility`): before the transaction when `was`, as the run sees it now when
    /// not.
    fn journal_get(&self, _key: &str, _was: bool) -> Option<Json> {
        None
    }

    /// Everything this transaction changed on the issue (AUT-102's payload): the keys
    /// `ctx.was` speaks — field display names, `summary`, `description`, `project`,
    /// `visibility` — in a stable order. Collections answer through `ctx.added`/`removed`.
    fn changed(&self) -> Option<Json> {
        None
    }

    /// Queues one outgoing webhook delivery (AUT-102): `{url, header?, token?, payload}` —
    /// the token a string or the secret marker of a setting. Applied on the transaction's
    /// connection as a job, so a rollback drops it and the delivery retries after commit.
    fn webhook(&self, _input: &Json) -> Result<(), String> {
        Err("this run sends no webhooks".to_owned())
    }

    /// The journal's derived flags of this issue: `new`, `submitted`, `resolved`, `unresolved`,
    /// `removed`.
    fn flags(&self) -> Json {
        serde_json::json!({})
    }

    // --- the action extras (2.3c-3, §7.4) ---
    // Only an action run overrides these; every other host keeps the defaults.

    /// The one value the action asked for (AUT-009), as the dialog collected it; `None` when
    /// the action declares no input or nothing reached the run.
    fn input(&self) -> Option<Json> {
        None
    }

    /// The entity the action runs over (AUT-008): an issue, an issue comment or an issue
    /// attachment, `{type, …}` with the comment's or the attachment's own fields.
    fn target(&self) -> Json {
        serde_json::json!({ "type": "issue" })
    }

    /// Whether this run was invoked without notifications (AUT-007): an action applied by a
    /// command marked silent. False for every other rule.
    fn silent(&self) -> bool {
        false
    }

    // --- the links, comments and attachments domains (2.3b-1, §4.3) ---
    // The same shape as the issue domain above: reads answer from the snapshot, writes queue for
    // the apply step. Issues cross by their id and readable number; comments and attachments by
    // their ids; users by login, groups by name or id.

    /// The issues at the other end of the links of this direction name: `[{id, number, summary}]`,
    /// the run's own queued writes included. `None` when no direction is called that.
    fn links_get(&self, _direction: &str) -> Option<Json> {
        None
    }

    /// Writes the links of this direction name: `mode` is `add` or `remove`. The value is one
    /// issue or a list — an id, a readable number (`KEY-12`) or `{id}`. Queued, applied after the
    /// run; one row keeps both directions consistent.
    fn links_set(&self, _direction: &str, _value: &Json, _mode: &str) -> Result<(), String> {
        Err("this run has no issue to link".to_owned())
    }

    /// A link type by its own name or either direction name (case-insensitive): `{name, outward,
    /// inward, directed}` — `inward` equals `outward` for undirected types. `null` when there is
    /// none.
    fn link_type_find(&self, _name: &str) -> Option<Json> {
        None
    }

    /// The issue's comments: `[{id, author, text, created, updated, deleted, restricted}]` — all
    /// of them, trusted rules decide themselves — plus this run's own queued adds.
    fn comments_get(&self) -> Option<Json> {
        None
    }

    /// Queues a comment: the text, and the login it speaks for (the triggering actor by default).
    fn comment_add(&self, _text: &str, _author: Option<&str>) -> Result<(), String> {
        Err("this run has no issue to comment on".to_owned())
    }

    /// Changes one comment of the issue: `text` (a string), `audience` (`{users, groups}` —
    /// logins and group names, empty lists for everybody) or `deleted` (true). Queued.
    fn comment_set(&self, _id: i64, _what: &str, _value: &Json) -> Result<(), String> {
        Err("this run has no comments to change".to_owned())
    }

    /// The issue's files: `[{id, name, size, contentType, author, created, width, height,
    /// comment}]` — the run's own queued adds included.
    fn attachments_get(&self) -> Option<Json> {
        None
    }

    /// One file's content, base64: `{base64}` or `{tooLarge: true}` past the read cap. `null`
    /// when there is no such file.
    fn attachment_content(&self, _id: i64) -> Option<Json> {
        None
    }

    /// Queues a file: `{name, base64}` or `{name, dataUri, contentType}`, and an optional
    /// `comment` id of this issue to land it on. Queued, stored after the run.
    fn attachment_add(&self, _input: &Json) -> Result<(), String> {
        Err("this run has no issue to file onto".to_owned())
    }

    /// Changes one file of the issue: `audience` (`{users, groups}`) or `deleted` (true); the
    /// value `all` with `deleted` removes every file. Queued.
    fn attachment_set(&self, _id: i64, _what: &str, _value: &Json) -> Result<(), String> {
        Err("this run has no files to change".to_owned())
    }

    /// A collection the journal tracked this transaction: `links` by direction name
    /// (`links:depends on`), `comments`, `attachments`, `tags`, `boards`, `votes` or
    /// `time_entries` —
    /// `{added: […], removed: […]}`, the items the same objects the reads answer.
    fn tracked(&self, _key: &str) -> Option<Json> {
        None
    }

    // --- the time domain (2.4b-4, the plan's §12) ---
    // Reads answer from the snapshot, as the issue domains' do: an entry is a row of the issue
    // and changes inside the transaction, so a read over the bridge would miss the entry that
    // triggered the rule. Writes queue for the apply step, which reads the names the rule gave
    // on the transaction's connection.

    /// The issue's time entries — every one, deleted ones as placeholders, plus this run's own
    /// queued adds — as `[{id, date, minutes, type, description, author, attributes, deleted}]`:
    /// `date` a calendar day (`YYYY-MM-DD`), `minutes` whole minutes, `type` the name of the
    /// type of work or `null`, `author` a login, `attributes` a list of `{attribute, value}` by
    /// their names. The journal's `time_entries` collection answers the same objects, an edited
    /// entry with `edited`.
    fn time_entries(&self) -> Option<Json> {
        None
    }

    /// Queues an entry: `{date, duration, author?, type?, description?, attributes?}` — `date` a
    /// timestamp in milliseconds or `YYYY-MM-DD`, `duration` minutes, the author a login (the
    /// system account by default), `type` a name or an id, `attributes` a list of
    /// `{attribute, value}`, each a name or an id. Checked as far as no database is needed, so
    /// a script's `catch` sees what it wrote wrong.
    fn time_add(&self, _record: &Json) -> Result<(), String> {
        Err("this run has no issue to log time on".to_owned())
    }

    /// Changes an entry of the issue: `{duration?, type?, description?, date?}` — what is given
    /// changes, `null` clears the type or the description. Queued.
    fn time_set(&self, _id: i64, _change: &Json) -> Result<(), String> {
        Err("this run has no entries to change".to_owned())
    }

    /// Deletes an entry of the issue to a placeholder. Queued.
    fn time_remove(&self, _id: i64) -> Result<(), String> {
        Err("this run has no entries to delete".to_owned())
    }

    /// Tracking as the attached project set it: `{enabled, estimation, spent}` — the fields'
    /// display names, or `null` where the project chose none.
    fn project_time_tracking(&self) -> Result<Json, String> {
        Err("this run has no project".to_owned())
    }

    /// The types of work the attached project offers, as `[{id, name}]`.
    fn project_work_types(&self) -> Result<Json, String> {
        Err("this run has no project".to_owned())
    }

    /// The lists an entry may carry in the attached project, as `[{id, name, values: [{id,
    /// name}]}]`.
    fn project_time_attributes(&self) -> Result<Json, String> {
        Err("this run has no project".to_owned())
    }

    /// The working minutes from one moment to another (TIME-058), both in milliseconds, in the
    /// instance's zone: the number of minutes.
    fn working_minutes(&self, _start_ms: i64, _end_ms: i64) -> Result<Json, String> {
        Err("this run knows no work schedule".to_owned())
    }

    // --- the people, projects, tags and boards domains (2.3b-2, §4.4) ---
    // The first domains that reach past the issue. A snapshot cannot answer them: the lookups
    // are unbounded (any account by login, any tag by name) and the access checks resolve the
    // live grant model, so the embedder answers these over a bridge to the open transaction —
    // the run waits on the database for exactly these calls and nothing else. Writes queue as
    // the issue domains' do; users cross by login, groups, projects and boards by name.

    /// The triggering account as a user object (AUT-015's current user): `null` when the change
    /// carries no account (the system actor).
    fn actor(&self) -> Option<Json> {
        None
    }

    /// The project the rule is attached to and runs in (AUT-015's attached project): `{key,
    /// name, description, leader, archived}` — `leader` is a login — as `ctx.project` answers
    /// it. `None` when the host has no project.
    fn project(&self) -> Option<Json> {
        None
    }

    /// An account by its login or email, case-insensitive: the user object — `null` when nobody
    /// goes by it.
    fn users_find(&self, _login: &str) -> Result<Option<Json>, String> {
        Ok(None)
    }

    /// One access check of ACC-063: `what` is `permission` (a permission key; a project key
    /// narrows it to that project, `None` asks the global scope), `role` (a role name; a
    /// project key narrows it, `None` asks anywhere — a global grant counts) or `group` (a
    /// group name). The subject is the login of the account asked about.
    fn access_check(
        &self,
        _login: &str,
        _what: &str,
        _key: &str,
        _scope: Option<&str>,
    ) -> Result<Json, String> {
        Ok(Json::Bool(false))
    }

    /// A group or project team by its exact name (case-insensitive): `{name, description,
    /// members, all, autoJoin, team, project}` — `members` are logins, `project` names the
    /// project when the group is its team. `null` when there is none.
    fn groups_find(&self, _name: &str) -> Result<Option<Json>, String> {
        Ok(None)
    }

    /// A project by its key or name (case-insensitive): `{key, name, description, leader,
    /// archived}` — `leader` is a login. `null` when there is none.
    fn projects_find(&self, _key_or_name: &str) -> Result<Option<Json>, String> {
        Ok(None)
    }

    /// The field definitions of the project with this key, as `ctx.field` answers them — plus
    /// `values` (the names a set-holding field's set holds) and `allowed` (a user field's
    /// logins), which a cross-project write checks against.
    fn project_fields(&self, _key: &str) -> Result<Json, String> {
        Ok(Json::Array(vec![]))
    }

    /// A tag by name — the first the triggering account can see, theirs first — with an
    /// optional owner login to name one exactly: `{name, owner, color, shared}`. `null` when
    /// there is none.
    fn tags_find(&self, _name: &str, _owner: Option<&str>) -> Result<Option<Json>, String> {
        Ok(None)
    }

    /// A saved search by exact name, the ones the triggering account can see: `{name, owner,
    /// query}` — `owner` a login, `query` the parsed query object. `null` when there is none.
    fn searches_find(&self, _name: &str) -> Result<Option<Json>, String> {
        Ok(None)
    }

    /// A board by exact name among the ones the triggering account can view: `{name,
    /// projects, currentSprint}` — `projects` are keys, `currentSprint` the sprint new cards
    /// land in. `null` when there is none.
    fn boards_find(&self, _name: &str) -> Result<Option<Json>, String> {
        Ok(None)
    }

    /// The visible sprints of the board with this name: `[{name, start, finish, archived}]`.
    fn board_sprints(&self, _board: &str) -> Result<Json, String> {
        Ok(Json::Array(Vec::new()))
    }

    /// The issue's tags, whoever owns them — trusted rules see every one — as `[{name, owner}]`,
    /// this run's own queued writes included.
    fn issue_tags(&self) -> Option<Json> {
        None
    }

    /// Puts a tag on the issue by name or takes it off: adding a name nobody can see creates a
    /// private tag of the triggering account. Queued, applied after the run.
    fn tag_set(&self, _name: &str, _on: bool) -> Result<(), String> {
        Err("this run has no issue to tag".to_owned())
    }

    /// The boards holding the issue and their sprints: `[{name, sprint}]` — `sprint` is
    /// `{name}` or `null` on a sprintless board — this run's own queued writes included.
    fn issue_boards(&self) -> Option<Json> {
        None
    }

    /// Puts the issue on a board's sprint or takes it off every sprint of that board: the
    /// sprint is a name, the current one when `None`. Queued, applied after the run.
    fn sprint_set(&self, _board: &str, _sprint: Option<&str>, _on: bool) -> Result<(), String> {
        Err("this run has no issue to place".to_owned())
    }

    /// The issue's votes: `{count, me}` — `me` says whether the triggering account voted.
    fn issue_votes(&self) -> Option<Json> {
        None
    }

    /// Whether an account voted for the issue: the triggering account by default.
    fn vote_check(&self, _login: Option<&str>) -> Result<Json, String> {
        Ok(Json::Bool(false))
    }

    /// Votes for the issue or withdraws the vote — the triggering account by default. Queued.
    fn vote_set(&self, _login: Option<&str>, _up: bool) -> Result<(), String> {
        Err("this run has no issue to vote on".to_owned())
    }

    /// The issue's watchers: `{count, me}` — `me` says whether the triggering account watches.
    fn issue_watchers(&self) -> Option<Json> {
        None
    }

    /// Whether an account watches the issue: the triggering account by default.
    fn watch_check(&self, _login: Option<&str>) -> Result<Json, String> {
        Ok(Json::Bool(false))
    }

    /// Watches the issue or stops watching — the triggering account by default. Queued.
    fn watch_set(&self, _login: Option<&str>, _on: bool) -> Result<(), String> {
        Err("this run has no issue to watch".to_owned())
    }

    // --- the search, command, mail, HTTP, settings, message and date domains (2.3b-3, §4.5)
    // ---

    /// One setting of the attached set for this project: the plain value, or
    /// `{__secret: key}` for a key declared secret — the value never crosses; the HTTP
    /// domain injects it (AUT-054).
    fn settings_get(&self, _key: &str) -> Option<Json> {
        None
    }

    /// Runs the query language as an account — the triggering one by default — within the
    /// scope the options carry (project, tag, saved search), and answers
    /// `{issues: [{id, number, summary, project}], total}` (AUT-049).
    fn search(&self, _query: &str, _opts: &Json) -> Result<Json, String> {
        Err("this run cannot search".to_owned())
    }

    /// Applies a command line to the run's issue as the triggering account, or as the account
    /// named — whose rights the checks answer, the history keeping the triggering account
    /// (AUT-050, CMD-036). Answers `{ok, problems, messages}`.
    fn apply_command(&self, _text: &str, _as_login: Option<&str>) -> Result<Json, String> {
        Err("this run cannot apply commands".to_owned())
    }

    /// Queues an email through the notification outbox: it goes with the transaction or is
    /// dropped with it, one per address per issue per run (AUT-051). `to` is an address, a
    /// login or a user object.
    fn email(&self, _input: &Json) -> Result<(), String> {
        Err("this run cannot send email".to_owned())
    }

    /// One synchronous HTTP request (AUT-053): the host guards private networks, counts the
    /// caps and injects `{$secret: key}` nodes from the set's settings.
    fn http(&self, _input: &Json) -> Result<Json, String> {
        Err("this run cannot reach the network".to_owned())
    }

    /// One message of the set's catalogs in the instance language, `{param}` placeholders
    /// filled (AUT-057's mechanism). The key itself when no catalog speaks it.
    fn i18n(&self, _key: &str, _params: &Json) -> Result<String, String> {
        Ok(_key.to_owned())
    }

    /// What the project calls a field or value one of this rule's requirements aliases — its
    /// real name in the project's language, spelled as a query spells it (§7.1). `None` when no
    /// requirement declares the alias: a scheduled rule's `query` is the one caller.
    fn requirement_name(&self, _alias: &str) -> Option<String> {
        None
    }

    /// One operation of the date domain: timezone-aware format and parse, calendar days and
    /// the stored form of date-only fields (AUT-055).
    fn dates(&self, _op: &str, _input: &Json) -> Result<Json, String> {
        Err("this run has no calendar".to_owned())
    }
}

/// A host that answers the clock from the system, seeds randomness from the OS and throws
/// console lines away: the compile-for-read path of the service, where nothing should be
/// logged, and the uniqueness scan over other sets.
#[derive(Debug, Default, Clone, Copy)]
pub struct DiscardHost {
    seed: u64,
}

impl DiscardHost {
    pub fn new() -> Self {
        Self {
            seed: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|since| since.as_nanos() as u64)
                .unwrap_or(0x2545_f491_4f6c_dd1d),
        }
    }
}

impl Host for DiscardHost {
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_millis() as i64)
            .unwrap_or(0)
    }

    fn random(&self) -> f64 {
        // xorshift64*: no dependency, good enough spread for a discarded host.
        let mut state = self.seed | 1;
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        ((state.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64) / (1u64 << 53) as f64
    }

    fn log(&self, _module: &str, _level: Level, _message: &str) {}
}
