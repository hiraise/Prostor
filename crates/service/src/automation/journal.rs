//! The change journal (§6.1, AUT-033): what one transaction changed, per issue, as the engine
//! of 2.3a-3 needs it. Fed where the use cases already finish changes — [`Journal::feed`] sits
//! in `issues::finish_change*` and the publication path — and built from the same deltas the P1
//! history records are: no second bookkeeping in the store. Each key keeps the value it held
//! before the transaction (the first record's `removed`) and the one it holds now (the latest
//! `added`); collections merge their deltas; the derived flags come from the record kinds.

use std::collections::{BTreeMap, HashMap};

use prostor_domain::FieldId;
use prostor_domain::IssueId;
use prostor_domain::ProjectId;
use prostor_domain::UserId;
use prostor_domain::issues::history::{ChangeKind, Record};
use prostor_store::issues::Issue;

/// What a key holds: before the transaction, and now.
#[derive(Debug, Clone, PartialEq)]
pub struct Delta {
    pub old: Option<serde_json::Value>,
    pub new: Option<serde_json::Value>,
}

/// The journal's derived flags (§6.1): what the issue did during this transaction. `submitted`
/// rides a creation record with `new` — telling a fresh issue from a published draft apart is
/// the 2.3b create domain's to refine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags {
    pub new: bool,
    pub submitted: bool,
    pub resolved: bool,
    pub unresolved: bool,
    pub removed: bool,
}

/// One transition of a state machine that landed in this transaction (§7.3): the module whose
/// machine made it, the state left (`None` for the initial state of a new issue), the
/// transition's name (`None` when none was named — a re-entry from a foreign value) and the
/// state entered. The engine's pass runs the machine's hooks for it, exit → action → enter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineStep {
    pub module: i64,
    pub from: Option<String>,
    pub name: Option<String>,
    pub to: String,
}

/// One issue's changes. `version` grows with every feed, so a rule that ran at version N re-runs
/// only when something fed the journal since (§6.2).
#[derive(Debug, Clone, Default)]
pub struct Entry {
    pub project: ProjectId,
    pub version: u64,
    pub flags: Flags,
    fields: BTreeMap<FieldId, Delta>,
    system: BTreeMap<&'static str, Delta>,
    collections: BTreeMap<&'static str, (Vec<serde_json::Value>, Vec<serde_json::Value>)>,
    machines: Vec<MachineStep>,
}

impl Entry {
    /// The delta of a field, when this transaction touched it.
    pub fn field(&self, field: FieldId) -> Option<&Delta> {
        self.fields.get(&field)
    }

    /// The delta of a system property (`summary`, `description`, `project`, `visibility`).
    pub fn system(&self, key: &str) -> Option<&Delta> {
        system_key(key).and_then(|key| self.system.get(key))
    }

    /// A collection's merged deltas (`tags`, `links`, `comments`, `attachments`, `boards`,
    /// `votes`, `time_entries`):
    /// what left and what arrived, in feed order.
    pub fn collection(
        &self,
        key: &str,
    ) -> Option<&(Vec<serde_json::Value>, Vec<serde_json::Value>)> {
        collection_key(key).and_then(|key| self.collections.get(key))
    }

    /// The field deltas of this transaction, in field order.
    pub fn field_deltas(&self) -> impl Iterator<Item = (FieldId, &Delta)> {
        self.fields.iter().map(|(field, delta)| (*field, delta))
    }

    /// The machine transitions that landed, in the order they were noted.
    pub fn machine_steps(&self) -> &[MachineStep] {
        &self.machines
    }
}

/// The journal of one transaction: one entry per issue that changed.
#[derive(Debug, Clone, Default)]
pub struct Journal {
    entries: HashMap<IssueId, Entry>,
}

impl Journal {
    pub fn new() -> Self {
        Self::default()
    }

    /// Nothing changed anywhere: the engine's free walk-away.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// One issue's entry, when the transaction touched it.
    pub fn entry(&self, issue: IssueId) -> Option<&Entry> {
        self.entries.get(&issue)
    }

    /// The issues that changed, in a stable order.
    pub fn issues(&self) -> impl Iterator<Item = (IssueId, &Entry)> {
        let mut ids: Vec<IssueId> = self.entries.keys().copied().collect();
        ids.sort_unstable();
        ids.into_iter()
            .filter_map(move |id| self.entries.get(&id).map(|entry| (id, entry)))
    }

    /// Notes a machine transition (§7.3): the write path checked it against the machine and it
    /// landed; the engine's pass runs the hooks. Creates the entry when the write itself left
    /// no records — a self-transition changes nothing else.
    pub fn note(&mut self, issue: &Issue, step: MachineStep) {
        let entry = self.entries.entry(issue.id).or_insert_with(|| Entry {
            project: issue.project_id,
            ..Entry::default()
        });
        entry.project = issue.project_id;
        entry.machines.push(step);
    }

    /// Takes another journal's entries in (§4.4): a writer that kept its own rules context —
    /// the board membership command — hands its feed over so the engine's next pass sees it.
    pub fn absorb(&mut self, other: Journal) {
        for (issue, entry) in other.entries {
            let mine = self.entries.entry(issue).or_default();
            mine.project = entry.project;
            mine.version += entry.version;
            for (field, delta) in entry.fields {
                match mine.fields.entry(field) {
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        slot.insert(delta);
                    }
                    std::collections::btree_map::Entry::Occupied(mut slot) => {
                        let mine = slot.get_mut();
                        mine.new = delta.new.or(mine.new.take());
                        if mine.old.is_none() {
                            mine.old = delta.old;
                        }
                    }
                }
            }
            for (key, value) in entry.system {
                mine.system.entry(key).or_insert(value);
            }
            for (key, (removed, added)) in entry.collections {
                let sides = mine.collections.entry(key).or_default();
                sides.0.extend(removed);
                sides.1.extend(added);
            }
            mine.machines.extend(entry.machines);
            mine.flags.new |= entry.flags.new;
            mine.flags.submitted |= entry.flags.submitted;
            mine.flags.resolved |= entry.flags.resolved;
            mine.flags.unresolved |= entry.flags.unresolved;
            mine.flags.removed |= entry.flags.removed;
        }
    }

    /// Notes a vote change (2.3e-1, AUT-099, AUT-100): votes keep no history records, so the
    /// vote writers hand the delta over directly — the account ids that joined and that left,
    /// as the engine's `votes` collection. An empty change feeds nothing.
    pub fn feed_votes(&mut self, issue: &Issue, added: &[UserId], removed: &[UserId]) {
        if added.is_empty() && removed.is_empty() {
            return;
        }
        let entry = self.entries.entry(issue.id).or_insert_with(|| Entry {
            project: issue.project_id,
            ..Entry::default()
        });
        entry.project = issue.project_id;
        entry.version += 1;
        let sides = entry.collections.entry("votes").or_default();
        for id in added {
            let item = serde_json::json!(*id);
            if !sides.1.contains(&item) {
                sides.1.push(item);
            }
        }
        for id in removed {
            let item = serde_json::json!(*id);
            if !sides.0.contains(&item) {
                sides.0.push(item);
            }
        }
    }

    /// Merges what one finish point's records said into the issue's entry. Called with the same
    /// records the history writes see; an empty slice feeds nothing.
    pub fn feed(&mut self, issue: &Issue, records: &[Record]) {
        if records.is_empty() {
            return;
        }
        let entry = self.entries.entry(issue.id).or_insert_with(|| Entry {
            project: issue.project_id,
            ..Entry::default()
        });
        entry.project = issue.project_id;
        entry.version += 1;
        for record in records {
            match record.kind {
                ChangeKind::Field => {
                    if let Some(field) = record.field {
                        merge(
                            entry.fields.entry(field).or_insert_with(|| Delta {
                                old: record.removed.clone(),
                                new: None,
                            }),
                            record,
                        );
                    }
                }
                ChangeKind::Summary
                | ChangeKind::Description
                | ChangeKind::Project
                | ChangeKind::Visibility => {
                    let key = match record.kind {
                        ChangeKind::Summary => "summary",
                        ChangeKind::Description => "description",
                        ChangeKind::Project => "project",
                        _ => "visibility",
                    };
                    merge(
                        entry.system.entry(key).or_insert_with(|| Delta {
                            old: record.removed.clone(),
                            new: None,
                        }),
                        record,
                    );
                }
                ChangeKind::Tags
                | ChangeKind::Links
                | ChangeKind::Attachments
                | ChangeKind::Boards => {
                    let key = match record.kind {
                        ChangeKind::Tags => "tags",
                        ChangeKind::Links => "links",
                        ChangeKind::Attachments => "attachments",
                        _ => "boards",
                    };
                    let sides = entry
                        .collections
                        .entry(key)
                        .or_insert_with(|| (Vec::new(), Vec::new()));
                    join(&mut sides.0, record.removed.as_ref());
                    join(&mut sides.1, record.added.as_ref());
                }
                ChangeKind::Comment
                | ChangeKind::CommentEdited
                | ChangeKind::CommentDeleted
                | ChangeKind::CommentRestored => {
                    let sides = entry
                        .collections
                        .entry("comments")
                        .or_insert_with(|| (Vec::new(), Vec::new()));
                    let comment = record
                        .comment
                        .map(|comment| serde_json::json!({ "id": comment }));
                    match record.kind {
                        ChangeKind::Comment => {
                            if let Some(comment) = &comment {
                                sides.1.push(comment.clone());
                            }
                        }
                        ChangeKind::CommentDeleted | ChangeKind::CommentRestored => {
                            if let Some(comment) = &comment {
                                sides.0.push(comment.clone());
                            }
                        }
                        ChangeKind::CommentEdited => {
                            if let Some(comment) = &comment {
                                sides.1.push(
                                    serde_json::json!({ "id": comment["id"], "edited": true }),
                                );
                            }
                        }
                        _ => {}
                    }
                }
                // Time entries reach the journal's collection with the automation domain
                // (plan step 2.4 §12): what left and what arrived by entry id, an edited one
                // among what arrived with a mark, as an edited comment is; nothing else of an
                // entry is a change of the issue.
                ChangeKind::TimeAdded
                | ChangeKind::TimeEdited
                | ChangeKind::TimeDeleted
                | ChangeKind::TimeRestored => {
                    let Some(id) = record.entry else {
                        continue;
                    };
                    let sides = entry
                        .collections
                        .entry("time_entries")
                        .or_insert_with(|| (Vec::new(), Vec::new()));
                    match record.kind {
                        ChangeKind::TimeAdded => sides.1.push(serde_json::json!({ "id": id })),
                        ChangeKind::TimeEdited => sides.1.push(serde_json::json!({
                            "id": id,
                            "edited": true,
                        })),
                        ChangeKind::TimeDeleted => {
                            sides.0.push(serde_json::json!({ "id": id }));
                        }
                        _ => sides.1.push(serde_json::json!({ "id": id })),
                    }
                }
                ChangeKind::Created => {
                    entry.flags.new = true;
                    entry.flags.submitted = true;
                }
                ChangeKind::Resolved => entry.flags.resolved = true,
                ChangeKind::Reopened => entry.flags.unresolved = true,
                ChangeKind::Deleted => entry.flags.removed = true,
            }
        }
    }
}

/// Keeps the pre-transaction old of the first record, moves the current new to the latest.
fn merge(delta: &mut Delta, record: &Record) {
    if record.added.is_some() {
        delta.new = record.added.clone();
    }
    if delta.old.is_none() && record.removed.is_some() {
        delta.old = record.removed.clone();
    }
}

/// Appends a record's side to a collection's, without repeating a value already there.
fn join(side: &mut Vec<serde_json::Value>, items: Option<&serde_json::Value>) {
    let Some(serde_json::Value::Array(items)) = items else {
        return;
    };
    for item in items {
        if !side.contains(item) {
            side.push(item.clone());
        }
    }
}

pub fn system_key(key: &str) -> Option<&'static str> {
    match key {
        "summary" => Some("summary"),
        "description" => Some("description"),
        "project" => Some("project"),
        "visibility" => Some("visibility"),
        _ => None,
    }
}

fn collection_key(key: &str) -> Option<&'static str> {
    match key {
        "tags" => Some("tags"),
        "links" => Some("links"),
        "comments" => Some("comments"),
        "attachments" => Some("attachments"),
        "boards" => Some("boards"),
        "votes" => Some("votes"),
        "time_entries" => Some("time_entries"),
        _ => None,
    }
}
