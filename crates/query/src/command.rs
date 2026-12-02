//! The command language (step 2.1, plan §3): what the command dialog and the bulk flow apply
//! to the selected issues. The parser never fails and does no I/O: the service injects the
//! [`Dictionary`] of folded names, an unknown word becomes an [`Command::Error`] node with a
//! problem over its span, and parsing resumes at the next word. Resolving to a plan of typed
//! operations happens in `service::commands` (plan §4.2); the canonical text this module
//! writes is what the dialog's history stores.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::lex::{Token, TokenKind, lex, quote, unescape};
use crate::print::is_bare_word;
use crate::syntax::{Atom, Span};
use crate::words::{self, fold};

/// Longest run of unquoted words tried against a dictionary class; longer names must be quoted.
pub const MAX_RUN_WORDS: usize = 8;

/// The folded names the parser matches against, assembled by the service for the target
/// issues' projects (plan §4.1). Everything is folded ([`fold`]); one assembly per call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dictionary {
    /// Field names and their aliases.
    pub attributes: Vec<String>,
    /// Value names per folded attribute name; aliases of one field share its list.
    pub values: HashMap<String, Vec<String>>,
    /// Link names, both directions.
    pub links: Vec<String>,
    pub projects: Vec<String>,
    pub tags: Vec<String>,
    pub users: Vec<String>,
    pub groups: Vec<String>,
    pub boards: Vec<String>,
    pub sprints: Vec<String>,
    /// Special value names beyond the vocabulary's (`me`, dates…), where the projects have any.
    pub special: Vec<String>,
    /// The folded command words of the attached action rules (CMD-022): instance-wide unique,
    /// offered for the target projects.
    pub actions: Vec<String>,
    /// The names of the work types the target projects offer, folded (step 2.4 plan §11):
    /// `log`'s `type:` matches them longest first, as a field's values.
    pub time_types: Vec<String>,
}

/// Every problem the language reports. The parser raises the first two; resolution adds the
/// rest over the same spans (`service::commands`, plan §4.2); the API and the web translate
/// each code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandCode {
    /// A word that starts no command and matches no name of the dictionary.
    CmdUnknownWord,
    /// A command word or attribute whose value is missing.
    CmdValueExpected,
    /// A name that resolves to nothing: a value the field lacks, a tag that is not, a user
    /// nobody matches. May carry the create-value quick fix (plan §5).
    CmdUnknownValue,
    /// A name that fits several things: a bare value naming several fields, a project and a
    /// tag sharing a name. The user qualifies; never a guess.
    CmdAmbiguous,
    /// Clearing a field that may not be empty.
    CmdNotEmpty,
    /// A value of the wrong kind for the field, or a command word the value's shape does not
    /// fit (`add` on a single-value field, removing a project).
    CmdWrongKind,
    /// A markdown field: commands cannot write it.
    CmdTextField,
    /// Voting for an issue one reported oneself.
    CmdOwnIssueVote,
    /// A permission the actor lacks; the problem names it.
    CmdNoPermission,
    /// An issue the command was to apply to is gone or invisible.
    CmdTargetNotFound,
    /// A board command with no sprint to mean (plan §4.5): a query board takes no removals, a
    /// sprint board may hold neither a current nor an auto-add sprint.
    CmdBoardNoSprints,
    /// The `log` command's duration is missing or reads as none (step 2.4 plan §11).
    CmdTimeDuration,
    /// A field computed from time entries: no command writes it (step 2.4 plan §11); the param
    /// `field` names it.
    CmdComputedField,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandProblem {
    pub code: CommandCode,
    pub span: Span,
}

/// How a command touches a list: plain sets — it replaces the whole list on multi-value
/// fields (owner, 2026-11-13) — while `add` and `remove` keep the other values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Set,
    Add,
    Remove,
}

/// One command of the line, in command order, each part with its span into the text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Command {
    Comment(Span),
    Delete(Span),
    Clone(Span),
    Move {
        word: Span,
        project: Atom,
    },
    Tag {
        word: Span,
        add: bool,
        name: Atom,
    },
    Star {
        word: Span,
        on: bool,
        user: Option<Atom>,
    },
    Vote {
        word: Span,
        on: bool,
    },
    Visibility {
        word: Span,
        mode: Mode,
        party: Atom,
    },
    Board {
        word: Span,
        mode: Mode,
        board: Atom,
        sprint: Option<Atom>,
    },
    Link {
        name: Atom,
        target: Atom,
        remove: bool,
    },
    /// `field: value` or `field value` — one value, whatever the field's kind.
    Set {
        field: Atom,
        value: Atom,
    },
    /// `add|remove field value`.
    Field {
        word: Span,
        field: Atom,
        value: Atom,
        mode: Mode,
    },
    /// `add|remove value` — the field comes from the bare-value order (plan §4.2).
    BareValue {
        word: Span,
        value: Atom,
        mode: Mode,
    },
    /// A lone name, resolved by the bare-value order (plan §4.2).
    Value(Atom),
    /// An action rule's command word (CMD-022): bare where no name of the projects' vocabulary
    /// claims the word, else after the generic `action` prefix.
    Action {
        /// The `action` prefix; an empty span where the word stands bare.
        word: Span,
        name: Atom,
    },
    /// `log <duration> [type: <name>] [date: <date>] [<description>]` (step 2.4 plan §11):
    /// one time entry on each issue. The command runs to the next command word. The duration
    /// comes first, as typed — the service reads it with the work schedule; the two named
    /// parts stand in the colon form only, so the description starts at the first word after
    /// them.
    Log {
        /// The verb.
        word: Span,
        /// The words after it that a number starts, joined (`1h 30m`); `None` when none
        /// follows. A run that is no duration stays for resolution to report.
        duration: Option<Atom>,
        /// `type: <name>`: the work type, or `none`.
        kind: Option<Atom>,
        /// `date: <date or date word>`.
        date: Option<Atom>,
        /// The description: the rest up to the next command word, a leading quote taken off.
        text: Option<Atom>,
    },
    /// An error node; the matching problem says what went wrong.
    Error(Span),
}

impl Command {
    /// The span of everything the command covers.
    pub fn span(&self) -> Span {
        match self {
            Self::Comment(span) | Self::Delete(span) | Self::Clone(span) | Self::Error(span) => {
                *span
            }
            Self::Move { word, project } => word.to(project.span),
            Self::Tag { word, name, .. } => word.to(name.span),
            Self::Visibility { word, party, .. } => word.to(party.span),
            Self::Star { word, user, .. } => user.as_ref().map_or(*word, |u| word.to(u.span)),
            Self::Vote { word, .. } => *word,
            Self::Board {
                word,
                board,
                sprint,
                ..
            } => sprint
                .as_ref()
                .map_or(word.to(board.span), |s| word.to(s.span)),
            Self::Link { name, target, .. } => name.span.to(target.span),
            Self::Set { field, value, .. } => field.span.to(value.span),
            Self::Field { word, value, .. } | Self::BareValue { word, value, .. } => {
                word.to(value.span)
            }
            Self::Value(atom) => atom.span,
            Self::Action { word, name } => word.to(name.span),
            Self::Log {
                word,
                duration,
                kind,
                date,
                text,
            } => {
                let end = [duration, kind, date, text]
                    .into_iter()
                    .flatten()
                    .map(|part| part.span.end)
                    .max()
                    .unwrap_or(word.end);
                Span::new(word.start, end)
            }
        }
    }
}

/// The parse of one command line.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandList {
    pub commands: Vec<Command>,
    /// Ordered by position.
    pub problems: Vec<CommandProblem>,
}

impl CommandList {
    pub fn has_errors(&self) -> bool {
        !self.problems.is_empty()
    }
}

/// Parses a line of commands against the dictionary. Never fails: words that start no
/// command and name nothing get an error node and a `cmd_unknown_word` problem each, and
/// parsing resumes at the next word.
pub fn parse_commands(text: &str, dictionary: &Dictionary) -> CommandList {
    let mut parser = Parser {
        text,
        tokens: lex(text),
        pos: 0,
        dict: dictionary,
        commands: Vec::new(),
        problems: Vec::new(),
    };
    while parser.pos < parser.tokens.len() {
        let before = parser.pos;
        parser.command();
        debug_assert!(parser.pos > before, "a command must consume tokens");
        if parser.pos == before {
            parser.pos += 1; // unreachable; keeps broken input from looping
        }
    }
    parser.problems.sort_by_key(|problem| problem.span.start);
    CommandList {
        commands: parser.commands,
        problems: parser.problems,
    }
}

/// The canonical text: English command words, the colon form for attributes, single spaces,
/// and quotes only where the plain word would not read back the same. The dialog's history
/// stores it (plan §3, §6); error nodes drop out.
pub fn print_commands(list: &CommandList) -> String {
    let mut out = String::new();
    for command in &list.commands {
        if matches!(command, Command::Error(_)) {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        print_command(command, &mut out);
    }
    out
}

fn print_command(command: &Command, out: &mut String) {
    let prefix = |out: &mut String, mode: Mode| match mode {
        Mode::Set => {}
        Mode::Add => out.push_str("add "),
        Mode::Remove => out.push_str("remove "),
    };
    match command {
        Command::Comment(_) => out.push_str("comment"),
        Command::Delete(_) => out.push_str("delete"),
        Command::Clone(_) => out.push_str("clone"),
        Command::Action { name, .. } => {
            out.push_str("action ");
            push_atom(name, out);
        }
        Command::Move { project, .. } => {
            out.push_str("move to ");
            push_atom(project, out);
        }
        Command::Tag { add, name, .. } => {
            out.push_str(if *add { "tag " } else { "untag " });
            push_atom(name, out);
        }
        Command::Star { on, user, .. } => {
            out.push_str(if *on { "star" } else { "unstar" });
            if let Some(user) = user {
                out.push(' ');
                push_atom(user, out);
            }
        }
        Command::Vote { on, .. } => out.push_str(if *on { "vote" } else { "unvote" }),
        Command::Visibility { mode, party, .. } => {
            prefix(out, *mode);
            out.push_str("visible to ");
            push_atom(party, out);
        }
        Command::Board {
            mode,
            board,
            sprint,
            ..
        } => {
            if *mode == Mode::Remove {
                out.push_str("remove ");
            }
            out.push_str("board ");
            push_atom(board, out);
            if let Some(sprint) = sprint {
                out.push(' ');
                push_atom(sprint, out);
            }
        }
        Command::Link {
            name,
            target,
            remove,
        } => {
            if *remove {
                out.push_str("remove ");
            }
            push_atom(name, out);
            out.push(' ');
            push_atom(target, out);
        }
        Command::Set { field, value } => {
            push_atom(field, out);
            out.push_str(": ");
            push_atom(value, out);
        }
        Command::Field {
            field, value, mode, ..
        } => {
            prefix(out, *mode);
            push_atom(field, out);
            out.push_str(": ");
            push_atom(value, out);
        }
        Command::BareValue { value, mode, .. } => {
            prefix(out, *mode);
            push_atom(value, out);
        }
        Command::Value(atom) => push_atom(atom, out),
        Command::Log {
            duration,
            kind,
            date,
            text,
            ..
        } => {
            out.push_str("log");
            if let Some(duration) = duration {
                out.push(' ');
                out.push_str(&duration.text);
            }
            for (name, atom) in [("type: ", kind), ("date: ", date)] {
                if let Some(atom) = atom {
                    out.push(' ');
                    out.push_str(name);
                    push_atom(atom, out);
                }
            }
            if let Some(text) = text {
                out.push(' ');
                push_description(text, out);
            }
        }
        Command::Error(_) => {}
    }
}

/// Quoting only when the plain word would not read back: a name that folds to a command
/// word, and a quoted multi-word literal (a dictionary name may stay plain).
fn push_atom(atom: &Atom, out: &mut String) {
    let quoted = if is_bare_word(&atom.text) {
        words::command_word(&fold(&atom.text)).is_some()
    } else {
        atom.quoted
    };
    if quoted {
        out.push_str(&quote(&atom.text));
    } else {
        out.push_str(&atom.text);
    }
}

/// A `log` command's description: quoted unless it reads back as itself — every token a plain
/// word, no run naming a command word (it would end the description), no first word a number
/// starts (the duration would take it), single spaces.
fn push_description(atom: &Atom, out: &mut String) {
    let text = atom.text.as_str();
    let tokens = lex(text);
    let word = |i: usize| &text[tokens[i].span.start..tokens[i].span.end];
    let plain = !tokens.is_empty()
        && tokens.iter().all(|token| token.kind == TokenKind::Word)
        && !text.starts_with(|c: char| c.is_ascii_digit())
        && text.split_whitespace().collect::<Vec<_>>().join(" ") == text
        && !(0..tokens.len()).any(|i| {
            words::command_word(&fold(word(i))).is_some()
                || (tokens.get(i + 1).is_some()
                    && words::command_word(&fold(&format!("{} {}", word(i), word(i + 1))))
                        .is_some())
        });
    if plain {
        out.push_str(text);
    } else {
        out.push_str(&quote(text));
    }
}

struct Parser<'a> {
    text: &'a str,
    tokens: Vec<Token>,
    pos: usize,
    dict: &'a Dictionary,
    commands: Vec<Command>,
    problems: Vec<CommandProblem>,
}

impl Parser<'_> {
    fn kind(&self, i: usize) -> Option<TokenKind> {
        self.tokens.get(i).map(|t| t.kind)
    }

    fn span(&self, i: usize) -> Span {
        self.tokens
            .get(i)
            .map_or(Span::new(self.text.len(), self.text.len()), |t| t.span)
    }

    fn bump(&mut self) -> Span {
        let span = self.span(self.pos);
        self.pos += 1;
        span
    }

    fn problem(&mut self, code: CommandCode, span: Span) {
        self.problems.push(CommandProblem { code, span });
    }

    fn slice(&self, i: usize) -> &str {
        let span = self.tokens[i].span;
        self.text.get(span.start..span.end).unwrap_or("")
    }

    fn remaining_words(&self) -> usize {
        self.tokens[self.pos..]
            .iter()
            .take_while(|t| t.kind == TokenKind::Word)
            .count()
    }

    /// `n` unquoted words from the position, folded; `None` if one is missing or quoted.
    fn run_fold(&self, n: usize) -> Option<String> {
        let mut text = String::new();
        for i in 0..n {
            if self.kind(self.pos + i) != Some(TokenKind::Word) {
                return None;
            }
            if i > 0 {
                text.push(' ');
            }
            text.push_str(self.slice(self.pos + i));
        }
        Some(fold(&text))
    }

    fn run_span(&self, n: usize) -> Span {
        Span::new(self.span(self.pos).start, self.span(self.pos + n - 1).end)
    }

    fn run_text(&self, n: usize) -> String {
        (0..n)
            .map(|i| self.slice(self.pos + i))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// One command. The alternatives follow the grammar's order (plan §3): command words,
    /// link names, attributes, then a lone value; anything else is an unknown word.
    fn command(&mut self) {
        if let Some((key, span, n)) = self.command_word() {
            self.pos += n;
            match key {
                "comment" => self.commands.push(Command::Comment(span)),
                "delete" => self.commands.push(Command::Delete(span)),
                "clone" => self.commands.push(Command::Clone(span)),
                "move_to" | "project" => self.move_to(span),
                "tag" => self.tag(span, true),
                "untag" => self.tag(span, false),
                "star" | "watcher" => self.star(span, true),
                "unstar" => self.star(span, false),
                "vote" => self.commands.push(Command::Vote {
                    word: span,
                    on: true,
                }),
                "unvote" => self.commands.push(Command::Vote {
                    word: span,
                    on: false,
                }),
                "visible_to" => self.visibility(span, Mode::Set),
                "action" => self.action_word(span),
                "log" => self.log(span),
                "board" => self.board(span, Mode::Add),
                "add" => self.multiple(span, Mode::Add),
                "remove" => self.multiple(span, Mode::Remove),
                _ => unreachable!("unknown command word key {key}"),
            }
            return;
        }
        if self.link(false) || self.attribute(None) {
            return;
        }
        if let Some(value) = self.single_value() {
            self.commands.push(Command::Value(value));
            return;
        }
        // An action word only where it names nothing else (CMD-022): a tag, a value or an
        // account of the same name keeps its meaning bare, and the `action` prefix reaches the
        // rule.
        if self
            .run_fold(1)
            .is_some_and(|word| self.dict.actions.contains(&word))
        {
            let span = self.run_span(1);
            let name = Atom {
                text: self.run_text(1),
                quoted: false,
                span,
            };
            self.pos += 1;
            self.commands.push(Command::Action {
                word: Span::new(span.start, span.start),
                name,
            });
            return;
        }
        let span = self.bump();
        self.problem(CommandCode::CmdUnknownWord, span);
        self.commands.push(Command::Error(span));
    }

    /// The longest command word at the position: the two-word ones first (`move to`,
    /// `visible to`), then one word. `перенести_в` folds to a two-word form at one token.
    fn command_word(&self) -> Option<(&'static str, Span, usize)> {
        for n in (1..=2).rev() {
            if let Some(folded) = self.run_fold(n)
                && let Some(word) = words::command_word(&folded)
            {
                return Some((word.key, self.run_span(n), n));
            }
        }
        None
    }

    /// A word a number starts: a part of the duration, wherever one is read.
    fn number_word(&self, i: usize) -> bool {
        self.kind(i) == Some(TokenKind::Word)
            && self.slice(i).starts_with(|c: char| c.is_ascii_digit())
    }

    /// Where the command at the position ends: at the next unquoted word that names a command
    /// word, or at the end of the line.
    fn body_end(&self) -> usize {
        let text = self.text;
        let word = |i: usize| &text[self.span(i).start..self.span(i).end];
        let mut i = self.pos;
        while i < self.tokens.len() {
            if self.kind(i) == Some(TokenKind::Word) {
                let one = fold(word(i));
                let two = (self.kind(i + 1) == Some(TokenKind::Word))
                    .then(|| format!("{one} {}", fold(word(i + 1))));
                if words::command_word(&one).is_some()
                    || two
                        .as_deref()
                        .is_some_and(|two| words::command_word(two).is_some())
                {
                    return i;
                }
            }
            i += 1;
        }
        self.tokens.len()
    }

    /// `log <duration> [type: <name>] [date: <date>] [<description>]` (step 2.4 plan §11). The
    /// command runs to the next command word. The duration comes first: the words a number
    /// starts, as typed — the service reads them with the work schedule; then `type:` and
    /// `date:` in the colon form, in either order; the rest is the description, which opens on
    /// a quote to hold a command word. A duration that reads as none stays for resolution to
    /// report; only a named part with no value, or twice, fails here.
    fn log(&mut self, word: Span) {
        let dict = self.dict;
        let text = self.text;
        let end = self.body_end();
        // A refusal covers the whole command, up to the next command word.
        let whole = word.to(self.span(end - 1));
        let mut duration = None;
        let mut run: Vec<&str> = Vec::new();
        let start = self.span(self.pos).start;
        while self.pos < end && self.number_word(self.pos) {
            run.push(&text[self.span(self.pos).start..self.span(self.pos).end]);
            self.pos += 1;
        }
        if !run.is_empty() {
            duration = Some(Atom {
                text: run.join(" "),
                quoted: false,
                span: Span::new(start, self.span(self.pos - 1).end),
            });
        }
        let mut kind = None;
        let mut date = None;
        while self.pos + 1 < end
            && self.kind(self.pos) == Some(TokenKind::Word)
            && self.kind(self.pos + 1) == Some(TokenKind::Colon)
            && let Some(name) = words::keyword(
                &self.run_fold(1).unwrap_or_default(),
                &[words::Kind::EntryAttribute],
            )
        {
            let head = self.run_span(1).to(self.span(self.pos + 1));
            let taken = match name.key {
                "type" => &mut kind,
                _ => &mut date,
            };
            self.pos += 2;
            // A part twice is a shape the command does not have; one with no value is missing.
            if taken.is_some() {
                self.problem(CommandCode::CmdWrongKind, head);
                self.pos = end;
                self.commands.push(Command::Error(whole));
                return;
            }
            let classes: Vec<&[String]> = if name.key == "type" {
                vec![dict.time_types.as_slice()]
            } else {
                Vec::new()
            };
            let Some(atom) = self
                .class_atom(&classes, true)
                .or_else(|| self.literal_atom())
            else {
                self.problem(CommandCode::CmdValueExpected, head);
                self.pos = end;
                self.commands.push(Command::Error(whole));
                return;
            };
            *taken = Some(atom);
        }
        let mut description = None;
        if self.pos < end {
            let first = self.pos;
            let last = self.span(end - 1).end;
            let mut parts: Vec<String> = Vec::new();
            let mut rest = self.span(first).start;
            let mut quoted = false;
            if let Some(TokenKind::Quoted { closed }) = self.kind(first) {
                // A quote opens the description to hold a word the parser would command.
                let span = self.span(first);
                let inner = if closed { span.end - 1 } else { span.end };
                parts.push(unescape(text.get(span.start + 1..inner).unwrap_or("")));
                rest = span.end;
                quoted = true;
            }
            let tail = text.get(rest..last).unwrap_or("").trim();
            if !tail.is_empty() {
                parts.push(tail.to_owned());
            }
            let joined = parts.join(" ");
            let value = joined.split_whitespace().collect::<Vec<_>>().join(" ");
            if !value.is_empty() {
                description = Some(Atom {
                    text: value,
                    quoted,
                    span: Span::new(self.span(first).start, last),
                });
            }
            self.pos = end;
        }
        self.commands.push(Command::Log {
            word,
            duration,
            kind,
            date,
            text: description,
        });
    }

    /// The generic `action` prefix (CMD-022): the next word must be an action rule's command
    /// word, which the bare form also accepts — the prefix exists to reach a word that collides
    /// with the projects' own vocabulary.
    fn action_word(&mut self, word: Span) {
        let dict = self.dict;
        // Only a word of the actions class: the prefix exists to name one exactly, so a free
        // word after it is an unknown value, not a literal to pass along.
        match self.class_atom(&[&dict.actions], false) {
            Some(name) => self.commands.push(Command::Action { word, name }),
            None => {
                let span = self.span(self.pos);
                self.problem(CommandCode::CmdUnknownValue, span);
                self.commands.push(Command::Error(word));
            }
        }
    }

    fn move_to(&mut self, word: Span) {
        let dict = self.dict;
        if let Some(project) = self.name_required(&[&dict.projects], word) {
            self.commands.push(Command::Move { word, project });
        }
    }

    fn tag(&mut self, word: Span, add: bool) {
        let dict = self.dict;
        if let Some(name) = self.name_required(&[&dict.tags], word) {
            self.commands.push(Command::Tag { word, add, name });
        }
    }

    fn star(&mut self, word: Span, on: bool) {
        let dict = self.dict;
        let user = self.name_optional(&[&dict.users]);
        self.commands.push(Command::Star { word, on, user });
    }

    fn visibility(&mut self, word: Span, mode: Mode) {
        let dict = self.dict;
        if let Some(party) = self.name_required(&[&dict.users, &dict.groups], word) {
            self.commands
                .push(Command::Visibility { word, mode, party });
        }
    }

    fn board(&mut self, word: Span, mode: Mode) {
        let dict = self.dict;
        if let Some(board) = self.name_required(&[&dict.boards], word) {
            let sprint = self.name_optional(&[&dict.sprints]);
            self.commands.push(Command::Board {
                word,
                mode,
                board,
                sprint,
            });
        }
    }

    /// `("add"|"remove"), …` (plan §3). The word alternatives come first, so a value that
    /// happens to be named `tag` cannot capture `add tag x`.
    fn multiple(&mut self, word: Span, mode: Mode) {
        if let Some((key, span, n)) = self.command_word() {
            match key {
                "tag" => {
                    self.pos += n;
                    self.tag(word.to(span), mode == Mode::Add);
                    return;
                }
                "visible_to" => {
                    self.pos += n;
                    self.visibility(word.to(span), mode);
                    return;
                }
                "board" => {
                    self.pos += n;
                    self.board(word.to(span), mode);
                    return;
                }
                _ => {}
            }
        }
        if self.link(mode == Mode::Remove) || self.attribute(Some((word, mode))) {
            return;
        }
        if let Some(value) = self.value_any() {
            self.commands.push(Command::BareValue { word, value, mode });
            return;
        }
        self.problem(CommandCode::CmdValueExpected, word);
        self.commands.push(Command::Error(word));
    }

    /// `LinkName IssueId`: link-name candidates longest first, backtracking to a shorter
    /// name when the issue ID is missing after the longer one (plan §3).
    fn link(&mut self, remove: bool) -> bool {
        let dict = self.dict;
        let candidates = self.candidates(&dict.links);
        let Some(&longest) = candidates.first() else {
            return false;
        };
        for &n in &candidates {
            let name = Atom {
                text: self.run_text(n),
                quoted: false,
                span: self.run_span(n),
            };
            self.pos += n;
            if let Some(target) = self.literal_atom() {
                self.commands.push(Command::Link {
                    name,
                    target,
                    remove,
                });
                return true;
            }
            self.pos -= n;
        }
        let span = self.run_span(longest);
        self.pos += longest;
        self.problem(CommandCode::CmdValueExpected, span);
        self.commands.push(Command::Error(span));
        true
    }

    /// `AttributeName (":" | WS) Value` (plan §3): attribute candidates longest first with
    /// backtracking. Outside `add`/`remove` the value sets the field (replacing a
    /// multi-value list); inside, `mode` says add or remove.
    fn attribute(&mut self, multi: Option<(Span, Mode)>) -> bool {
        let dict = self.dict;
        let candidates = self.candidates(&dict.attributes);
        let Some(&longest) = candidates.first() else {
            return false;
        };
        for &n in &candidates {
            let field = Atom {
                text: self.run_text(n),
                quoted: false,
                span: self.run_span(n),
            };
            let saved = self.pos;
            self.pos += n;
            let colon = self.kind(self.pos) == Some(TokenKind::Colon);
            if colon {
                self.pos += 1;
            }
            if let Some(value) = self.value_for(&fold(&field.text)) {
                let command = match multi {
                    Some((word, mode)) => Command::Field {
                        word,
                        field,
                        value,
                        mode,
                    },
                    None => Command::Set { field, value },
                };
                self.commands.push(command);
                return true;
            }
            self.pos = saved;
        }
        let mut span = self.run_span(longest);
        self.pos += longest;
        if self.kind(self.pos) == Some(TokenKind::Colon) {
            span = span.to(self.span(self.pos));
            self.pos += 1;
        }
        self.problem(CommandCode::CmdValueExpected, span);
        self.commands.push(Command::Error(span));
        true
    }

    /// The word counts (longest first) whose folded run is one of `names`.
    fn candidates(&self, names: &[String]) -> Vec<usize> {
        let runs = self.remaining_words().min(MAX_RUN_WORDS);
        (1..=runs)
            .rev()
            .filter(|&n| self.run_fold(n).is_some_and(|f| names.contains(&f)))
            .collect()
    }

    /// A name from the classes, longest first; a quoted literal or, when the dictionary does
    /// not know the name, one bare word, which resolution then reports. Nothing matches: a
    /// problem over `word` and an error node.
    fn name_required(&mut self, classes: &[&[String]], word: Span) -> Option<Atom> {
        if let Some(atom) = self.class_atom(classes, false) {
            return Some(atom);
        }
        match self.literal_atom() {
            Some(atom) => Some(atom),
            None => {
                self.problem(CommandCode::CmdValueExpected, word);
                self.commands.push(Command::Error(word));
                None
            }
        }
    }

    /// A name only on a positive match: a dictionary class or a quoted literal, never a
    /// bare fallback — after `star` the next command must still be able to start.
    fn name_optional(&mut self, classes: &[&[String]]) -> Option<Atom> {
        if let Some(atom) = self.class_atom(classes, false) {
            return Some(atom);
        }
        self.quoted_atom()
    }

    /// A lone name of any dictionary class (plan §4.2 resolves which one it is); a quoted
    /// literal. A free word is none: it becomes an unknown word at the caller.
    fn single_value(&mut self) -> Option<Atom> {
        let dict = self.dict;
        let mut classes: Vec<&[String]> = vec![
            &dict.projects,
            &dict.tags,
            &dict.users,
            &dict.groups,
            &dict.boards,
            &dict.sprints,
            &dict.special,
        ];
        classes.extend(dict.values.values().map(|v| v.as_slice()));
        self.class_atom(&classes, false)
            .or_else(|| self.quoted_atom())
    }

    /// One value after an attribute: its field's names and the special ones, longest first;
    /// a quoted literal; then one bare word, which resolution judges (`cmd_unknown_value`).
    /// The vocabulary's value and date keywords (`me`, `today`…) count as values too.
    fn value_for(&mut self, field: &str) -> Option<Atom> {
        let dict = self.dict;
        let mut classes: Vec<&[String]> = dict
            .values
            .get(field)
            .map(|values| vec![values.as_slice()])
            .unwrap_or_default();
        classes.push(&dict.special);
        self.class_atom(&classes, true)
            .or_else(|| self.literal_atom())
    }

    /// One value without a field (`add 2025.3`): every field's names and the special ones.
    fn value_any(&mut self) -> Option<Atom> {
        let dict = self.dict;
        let mut classes: Vec<&[String]> = dict.values.values().map(|v| v.as_slice()).collect();
        classes.push(&dict.special);
        self.class_atom(&classes, true)
            .or_else(|| self.literal_atom())
    }

    /// The longest run of unquoted words whose fold names something: a dictionary class
    /// and — in value positions — the vocabulary's value and date keywords.
    fn class_atom(&mut self, classes: &[&[String]], vocabulary: bool) -> Option<Atom> {
        let runs = self.remaining_words().min(MAX_RUN_WORDS);
        for n in (1..=runs).rev() {
            let Some(folded) = self.run_fold(n) else {
                continue;
            };
            let hit = classes.iter().any(|c| c.contains(&folded))
                || (vocabulary && words::keyword(&folded, words::VALUE).is_some());
            if hit {
                let atom = Atom {
                    text: self.run_text(n),
                    quoted: false,
                    span: self.run_span(n),
                };
                self.pos += n;
                return Some(atom);
            }
        }
        None
    }

    /// A quoted literal (an unclosed quote runs to the end) or one bare word.
    fn literal_atom(&mut self) -> Option<Atom> {
        let text = self.text;
        match self.kind(self.pos)? {
            TokenKind::Quoted { closed } => {
                let span = self.bump();
                let raw = text.get(span.start..span.end).unwrap_or("");
                let end = if closed { raw.len() - 1 } else { raw.len() };
                Some(Atom {
                    text: unescape(raw.get(1..end).unwrap_or("")),
                    quoted: true,
                    span,
                })
            }
            TokenKind::Word => {
                let span = self.bump();
                Some(Atom {
                    text: text.get(span.start..span.end).unwrap_or("").to_owned(),
                    quoted: false,
                    span,
                })
            }
            _ => None,
        }
    }

    fn quoted_atom(&mut self) -> Option<Atom> {
        matches!(self.kind(self.pos), Some(TokenKind::Quoted { .. }))
            .then(|| self.literal_atom())
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dict() -> Dictionary {
        let field_values = |names: &[&str]| names.iter().map(|n| n.to_string()).collect();
        Dictionary {
            attributes: vec![
                "state".into(),
                "priority".into(),
                "приоритет".into(),
                "fix versions".into(),
            ],
            values: HashMap::from([
                ("state".into(), field_values(&["in progress", "fixed"])),
                ("priority".into(), field_values(&["critical", "major"])),
                ("приоритет".into(), field_values(&["critical", "major"])),
                ("fix versions".into(), field_values(&["2025.1", "2025.3"])),
            ]),
            links: vec![
                "depends".into(),
                "depends on".into(),
                "relates to".into(),
                "duplicates".into(),
            ],
            projects: vec!["demo".into(), "new mars".into()],
            tags: vec!["web".into(), "urgent".into()],
            users: vec!["ann".into(), "bob lee".into()],
            groups: vec!["team x".into()], // folded, like every dictionary name
            boards: vec!["board one".into()],
            sprints: vec!["sprint 1".into()],
            special: vec!["unassigned".into()],
            actions: vec!["close loop".into(), "web".into()], // folded, like every name
            time_types: vec!["development".into(), "code review".into()],
        }
    }

    /// An atom whose text appears in `text`, with its span there.
    fn a(text: &str, needle: &str, quoted: bool) -> Atom {
        let start = text
            .find(needle)
            .unwrap_or_else(|| panic!("{needle} in {text}"));
        Atom {
            text: needle.to_owned(),
            quoted,
            span: Span::new(start, start + needle.len()),
        }
    }

    /// A quoted atom: the span covers the quotes, the text is the inside of them.
    fn qa(text: &str, needle: &str) -> Atom {
        let start = text
            .find(needle)
            .unwrap_or_else(|| panic!("{needle} in {text}"));
        Atom {
            text: needle[1..needle.len() - 1].to_owned(),
            quoted: true,
            span: Span::new(start, start + needle.len()),
        }
    }

    fn sp(text: &str, needle: &str) -> Span {
        a(text, needle, false).span
    }

    fn parse(text: &str) -> CommandList {
        parse_commands(text, &dict())
    }

    #[test]
    fn cmd_002_simple_forms() {
        let text = "comment delete clone";
        assert_eq!(
            parse(text).commands,
            [
                Command::Comment(sp(text, "comment")),
                Command::Delete(sp(text, "delete")),
                Command::Clone(sp(text, "clone")),
            ]
        );
        assert!(parse(text).problems.is_empty());
        assert_eq!(
            parse("Комментарий").commands,
            [Command::Comment(sp("Комментарий", "Комментарий"))]
        );
        assert_eq!(parse(""), CommandList::default());
    }

    /// cmd_022: an action rule's word is a command of its own — bare, or after the generic
    /// `action` prefix, which is also the canonical form the history keeps.
    #[test]
    fn cmd_022_an_action_word_parses_bare_and_after_the_prefix() {
        // Bare: no prefix, and the command's span is the word's.
        let text = "tag web close-loop";
        assert_eq!(
            parse(text).commands,
            [
                Command::Tag {
                    word: sp(text, "tag"),
                    add: true,
                    name: a(text, "web", false),
                },
                Command::Action {
                    word: Span::new(8, 8),
                    name: a(text, "close-loop", false),
                },
            ]
        );
        assert!(parse(text).problems.is_empty());

        // The prefix: the command's span covers both, the atom stays on the word.
        let text = "action close-loop";
        let list = parse(text);
        assert_eq!(
            list.commands,
            [Command::Action {
                word: sp(text, "action"),
                name: a(text, "close-loop", false),
            }]
        );
        assert!(list.problems.is_empty());
        assert_eq!(list.commands[0].span(), sp(text, "action close-loop"));
        assert_eq!(print_commands(&list), "action close-loop");
        assert_eq!(
            print_commands(&parse("Действие close-loop")),
            "action close-loop"
        );

        // A word the projects' vocabulary already owns — the tag here — keeps its meaning
        // bare; the prefix reaches the rule of the same word.
        assert_eq!(
            parse("web").commands,
            [Command::Value(a("web", "web", false))]
        );
        let text = "action web";
        assert_eq!(
            parse(text).commands,
            [Command::Action {
                word: sp(text, "action"),
                name: a(text, "web", false),
            }]
        );

        // After the prefix a free word is an unknown value — never a literal to pass along;
        // bare, a word no attached rule declares is an unknown word as before.
        let list = parse("action telepathy");
        assert_eq!(list.problems[0].code, CommandCode::CmdUnknownValue);
        let list = parse("telepathy");
        assert_eq!(list.problems[0].code, CommandCode::CmdUnknownWord);
    }

    #[test]
    fn cmd_002_project_moves() {
        let text = "move to New Mars";
        assert_eq!(
            parse(text).commands,
            [Command::Move {
                word: sp(text, "move to"),
                project: a(text, "New Mars", false),
            }]
        );
        assert_eq!(
            parse("project demo").commands,
            [Command::Move {
                word: sp("project demo", "project"),
                project: a("project demo", "demo", false),
            }]
        );
        assert_eq!(
            parse("перенести в demo").commands,
            [Command::Move {
                word: sp("перенести в demo", "перенести в"),
                project: a("перенести в demo", "demo", false),
            }]
        );
        let quoted = "move to \"Somewhere Else\"";
        assert_eq!(
            parse(quoted).commands,
            [Command::Move {
                word: sp(quoted, "move to"),
                project: qa(quoted, "\"Somewhere Else\""),
            }]
        );
        assert!(parse("move to nowhere").problems.is_empty()); // resolution reports it
        let cut = parse("move to");
        assert_eq!(
            cut.problems,
            [CommandProblem {
                code: CommandCode::CmdValueExpected,
                span: sp("move to", "move to"),
            }]
        );
        assert_eq!(cut.commands, [Command::Error(sp("move to", "move to"))]);
    }

    #[test]
    fn cmd_002_tags() {
        let text = "tag web";
        assert_eq!(
            parse(text).commands,
            [Command::Tag {
                word: sp(text, "tag"),
                add: true,
                name: a(text, "web", false),
            }]
        );
        assert_eq!(
            parse("снять тег urgent").commands,
            [Command::Tag {
                word: sp("снять тег urgent", "снять тег"),
                add: false,
                name: a("снять тег urgent", "urgent", false),
            }]
        );
        let quoted = "тег \"two words\"";
        assert_eq!(
            parse(quoted).commands,
            [Command::Tag {
                word: sp(quoted, "тег"),
                add: true,
                name: qa(quoted, "\"two words\""),
            }]
        );
    }

    #[test]
    fn cmd_002_star_and_vote() {
        assert_eq!(
            parse("star").commands,
            [Command::Star {
                word: sp("star", "star"),
                on: true,
                user: None,
            }]
        );
        let text = "watcher Bob Lee";
        assert_eq!(
            parse(text).commands,
            [Command::Star {
                word: sp(text, "watcher"),
                on: true,
                user: Some(a(text, "Bob Lee", false)),
            }]
        );
        assert_eq!(
            parse("не следить ann").commands,
            [Command::Star {
                word: sp("не следить ann", "не следить"),
                on: false,
                user: Some(a("не следить ann", "ann", false)),
            }]
        );
        assert_eq!(
            parse("vote +1 unvote").commands,
            [
                Command::Vote {
                    word: sp("vote +1 unvote", "vote"),
                    on: true,
                },
                Command::Vote {
                    word: sp("vote +1 unvote", "+1"),
                    on: true,
                },
                Command::Vote {
                    word: sp("vote +1 unvote", "unvote"),
                    on: false,
                },
            ]
        );
        assert_eq!(
            parse("голос снять голос").commands,
            [
                Command::Vote {
                    word: sp("голос снять голос", "голос"),
                    on: true,
                },
                Command::Vote {
                    word: sp("голос снять голос", "снять голос"),
                    on: false,
                },
            ]
        );
        // An optional name takes only positive matches: the next word stays a command's.
        let cut = parse("star nosuchone comment");
        assert_eq!(
            cut.commands[0],
            Command::Star {
                word: sp("star nosuchone comment", "star"),
                on: true,
                user: None,
            }
        );
        assert_eq!(
            cut.problems,
            [CommandProblem {
                code: CommandCode::CmdUnknownWord,
                span: sp("star nosuchone comment", "nosuchone"),
            }]
        );
    }

    #[test]
    fn cmd_002_visibility() {
        let text = "видимо для Bob Lee";
        assert_eq!(
            parse(text).commands,
            [Command::Visibility {
                word: sp(text, "видимо для"),
                mode: Mode::Set,
                party: a(text, "Bob Lee", false),
            }]
        );
        let text = "remove visible to team-x";
        assert_eq!(
            parse(text).commands,
            [Command::Visibility {
                word: sp(text, "remove visible to"),
                mode: Mode::Remove,
                party: a(text, "team-x", false),
            }]
        );
        let cut = parse("visible to");
        assert_eq!(cut.problems[0].code, CommandCode::CmdValueExpected);
    }

    #[test]
    fn cmd_002_boards() {
        let text = "board Board One Sprint 1";
        assert_eq!(
            parse(text).commands,
            [Command::Board {
                word: sp(text, "board"),
                mode: Mode::Add,
                board: a(text, "Board One", false),
                sprint: Some(a(text, "Sprint 1", false)),
            }]
        );
        let text = "remove board Board One";
        assert_eq!(
            parse(text).commands,
            [Command::Board {
                word: sp(text, "remove board"),
                mode: Mode::Remove,
                board: a(text, "Board One", false),
                sprint: None,
            }]
        );
        let text = "доска Board One";
        assert_eq!(
            parse(text).commands,
            [Command::Board {
                word: sp(text, "доска"),
                mode: Mode::Add,
                board: a(text, "Board One", false),
                sprint: None,
            }]
        );
    }

    #[test]
    fn cmd_002_links() {
        let text = "depends on DEMO-12";
        assert_eq!(
            parse(text).commands,
            [Command::Link {
                name: a(text, "depends on", false),
                target: a(text, "DEMO-12", false),
                remove: false,
            }]
        );
        let text = "remove duplicates DEMO-3";
        assert_eq!(
            parse(text).commands,
            [Command::Link {
                name: a(text, "duplicates", false),
                target: a(text, "DEMO-3", false),
                remove: true,
            }]
        );
        // Longest first with backtracking: without an ID after `depends on`, the link is
        // `depends` and `on` is the target (plan §3).
        let text = "depends on";
        assert_eq!(
            parse(text).commands,
            [Command::Link {
                name: a(text, "depends", false),
                target: a(text, "on", false),
                remove: false,
            }]
        );
        let cut = parse("relates to");
        assert_eq!(
            cut.problems,
            [CommandProblem {
                code: CommandCode::CmdValueExpected,
                span: sp("relates to", "relates to"),
            }]
        );
    }

    #[test]
    fn cmd_002_attributes() {
        let text = "state In Progress";
        assert_eq!(
            parse(text).commands,
            [Command::Set {
                field: a(text, "state", false),
                value: a(text, "In Progress", false),
            }]
        );
        let text = "priority: critical";
        assert_eq!(
            parse(text).commands,
            [Command::Set {
                field: a(text, "priority", false),
                value: a(text, "critical", false),
            }]
        );
        let text = "приоритет major";
        assert_eq!(
            parse(text).commands,
            [Command::Set {
                field: a(text, "приоритет", false),
                value: a(text, "major", false),
            }]
        );
        let text = "state \"in progress\"";
        assert_eq!(
            parse(text).commands,
            [Command::Set {
                field: a(text, "state", false),
                value: qa(text, "\"in progress\""),
            }]
        );
        // The vocabulary's value keywords and the special ones count as values.
        let text = "state unassigned";
        assert_eq!(
            parse(text).commands,
            [Command::Set {
                field: a(text, "state", false),
                value: a(text, "unassigned", false),
            }]
        );
        let text = "state none";
        assert_eq!(
            parse(text).commands,
            [Command::Set {
                field: a(text, "state", false),
                value: a(text, "none", false),
            }]
        );
        // A value the dictionary lacks stays a word for resolution to judge.
        assert_eq!(
            parse("fix versions 2025.4").commands,
            [Command::Set {
                field: a("fix versions 2025.4", "fix versions", false),
                value: a("fix versions 2025.4", "2025.4", false),
            }]
        );
        assert!(parse("fix versions 2025.4").problems.is_empty());
        let cut = parse("state:");
        assert_eq!(
            cut.problems,
            [CommandProblem {
                code: CommandCode::CmdValueExpected,
                span: sp("state:", "state:"),
            }]
        );
    }

    #[test]
    fn cmd_002_multiple() {
        let text = "add 2025.3";
        assert_eq!(
            parse(text).commands,
            [Command::BareValue {
                word: sp(text, "add"),
                value: a(text, "2025.3", false),
                mode: Mode::Add,
            }]
        );
        let text = "remove tag web";
        assert_eq!(
            parse(text).commands,
            [Command::Tag {
                word: sp(text, "remove tag"),
                add: false,
                name: a(text, "web", false),
            }]
        );
        let text = "add state in progress";
        assert_eq!(
            parse(text).commands,
            [Command::Field {
                word: sp(text, "add"),
                field: a(text, "state", false),
                value: a(text, "in progress", false),
                mode: Mode::Add,
            }]
        );
        let text = "remove fix versions 2025.1";
        assert_eq!(
            parse(text).commands,
            [Command::Field {
                word: sp(text, "remove"),
                field: a(text, "fix versions", false),
                value: a(text, "2025.1", false),
                mode: Mode::Remove,
            }]
        );
        let text = "add depends on DEMO-2";
        assert_eq!(
            parse(text).commands,
            [Command::Link {
                name: a(text, "depends on", false),
                target: a(text, "DEMO-2", false),
                remove: false,
            }]
        );
        let text = "убрать \"brand new\"";
        assert_eq!(
            parse(text).commands,
            [Command::BareValue {
                word: sp(text, "убрать"),
                value: qa(text, "\"brand new\""),
                mode: Mode::Remove,
            }]
        );
        let cut = parse("add");
        assert_eq!(
            cut.problems,
            [CommandProblem {
                code: CommandCode::CmdValueExpected,
                span: sp("add", "add"),
            }]
        );
    }

    #[test]
    fn cmd_002_single_values() {
        for (text, needle) in [
            ("demo", "demo"),
            ("New Mars", "New Mars"),
            ("web", "web"),
            ("ann", "ann"),
            ("2025.3", "2025.3"),
            ("team-x", "team-x"),
        ] {
            assert_eq!(
                parse(text).commands,
                [Command::Value(a(text, needle, false))],
                "{text}"
            );
        }
        let text = "\"free text\"";
        assert_eq!(
            parse(text).commands,
            [Command::Value(qa(text, "\"free text\""))]
        );
    }

    #[test]
    fn cmd_002_unknown_words_carry_ranges() {
        let text = "xyz state fixed";
        let list = parse(text);
        assert_eq!(
            list.problems,
            [CommandProblem {
                code: CommandCode::CmdUnknownWord,
                span: sp(text, "xyz"),
            }]
        );
        assert_eq!(list.commands[0], Command::Error(sp(text, "xyz")));
        assert_eq!(
            list.commands[1],
            Command::Set {
                field: a(text, "state", false),
                value: a(text, "fixed", false),
            }
        );
        assert!(list.has_errors());
        // Symbols and every unknown word, one error node each; parsing resumes.
        let text = "foo , bar";
        assert_eq!(
            parse(text).problems,
            [
                CommandProblem {
                    code: CommandCode::CmdUnknownWord,
                    span: sp(text, "foo"),
                },
                CommandProblem {
                    code: CommandCode::CmdUnknownWord,
                    span: sp(text, ","),
                },
                CommandProblem {
                    code: CommandCode::CmdUnknownWord,
                    span: sp(text, "bar"),
                },
            ]
        );
    }

    #[test]
    fn cmd_002_command_list_in_order() {
        let text = "state fixed comment tag web move to demo";
        let list = parse(text);
        assert!(list.problems.is_empty());
        assert_eq!(list.commands.len(), 4);
        assert_eq!(list.commands[0].span(), sp(text, "state fixed"));
        assert_eq!(list.commands[3].span(), sp(text, "move to demo"));
    }

    #[test]
    fn cmd_002_canonical_printer() {
        let cases = [
            ("project demo", "move to demo"),
            ("Перенести_в demo", "move to demo"),
            ("+1", "vote"),
            ("watcher ann", "star ann"),
            ("state: fixed", "state: fixed"),
            ("state \"fixed\"", "state: fixed"),
            ("STATE Fixed", "STATE: Fixed"),
            ("приоритет critical", "приоритет: critical"),
            ("add state in progress", "add state: in progress"),
            ("remove tag web", "untag web"),
            ("add visible to team-x", "add visible to team-x"),
            ("remove board Board One", "remove board Board One"),
            ("board Board One Sprint 1", "board Board One Sprint 1"),
            ("remove duplicates DEMO-3", "remove duplicates DEMO-3"),
            ("move to New  Mars", "move to New Mars"),
            ("state comment", "state: \"comment\""),
            ("xyz comment", "comment"),
            ("снять голос", "unvote"),
        ];
        for (input, expected) in cases {
            assert_eq!(print_commands(&parse(input)), expected, "{input}");
        }
    }

    #[test]
    fn cmd_002_print_round_trips() {
        let cases = [
            "comment",
            "move to New Mars",
            "tag web",
            "untag web",
            "star Bob Lee",
            "unstar",
            "vote",
            "unvote",
            "visible to team-x",
            "add visible to team-x",
            "board Board One Sprint 1",
            "remove board Board One",
            "depends on DEMO-12",
            "remove duplicates DEMO-3",
            "state In Progress",
            "priority: critical",
            "fix versions 2025.3",
            "add state in progress",
            "remove fix versions 2025.1",
            "add 2025.3",
            "add \"brand new\"",
            "demo",
            "New Mars",
            "\"free text\"",
            "state: \"comment\"",
            "state fixed comment tag web move to demo",
        ];
        for input in cases {
            let printed = print_commands(&parse(input));
            let again = parse(&printed);
            assert!(again.problems.is_empty(), "{input} -> {printed}");
            assert_eq!(print_commands(&again), printed, "{input} -> {printed}");
        }
    }

    #[test]
    fn cmd_002_russian_keywords() {
        let text = "комментарий метка web следить голос перенести в demo";
        let list = parse(text);
        assert!(list.problems.is_empty());
        assert_eq!(list.commands.len(), 5);
        assert_eq!(list.commands[0], Command::Comment(sp(text, "комментарий")));
        assert_eq!(
            list.commands[1],
            Command::Tag {
                word: sp(text, "метка"),
                add: true,
                name: a(text, "web", false),
            }
        );
        assert_eq!(
            list.commands[4],
            Command::Move {
                word: sp(text, "перенести в"),
                project: a(text, "demo", false),
            }
        );
    }

    #[test]
    fn cmd_002_case_and_folding() {
        let text = "STATE: FIXED";
        assert_eq!(
            parse(text).commands,
            [Command::Set {
                field: a(text, "STATE", false),
                value: a(text, "FIXED", false),
            }]
        );
        assert_eq!(
            parse("Move  To demo").commands,
            [Command::Move {
                word: sp("Move  To demo", "Move  To"),
                project: a("Move  To demo", "demo", false),
            }]
        );
    }

    /// cmd_018: `log` — the duration first, `type:` and `date:` in the colon form, the
    /// description up to the next command word.
    #[test]
    fn cmd_018_log_forms() {
        #[allow(clippy::type_complexity)]
        fn parts(
            list: &CommandList,
        ) -> (
            &Span,
            &Option<Atom>,
            &Option<Atom>,
            &Option<Atom>,
            &Option<Atom>,
        ) {
            match &list.commands[0] {
                Command::Log {
                    word,
                    duration,
                    kind,
                    date,
                    text,
                } => (word, duration, kind, date, text),
                other => panic!("{other:?}"),
            }
        }
        // Spaces between the units or none; Russian units and words.
        for (text, typed) in [
            ("log 1h 30m", "1h 30m"),
            ("log 1h30m", "1h30m"),
            ("log 90m", "90m"),
            ("Записать 1н 30м", "1н 30м"),
        ] {
            let list = parse(text);
            assert!(list.problems.is_empty(), "{text}: {:?}", list.problems);
            let (word, duration, kind, date, body) = parts(&list);
            assert_eq!(word, &sp(text, text.split(' ').next().unwrap()), "{text}");
            assert_eq!(duration.as_ref().map(|d| d.text.as_str()), Some(typed));
            assert!(kind.is_none() && date.is_none() && body.is_none(), "{text}");
            assert_eq!(list.commands[0].span(), sp(text, text));
        }
        // The named parts in either order, then the description; a type may run over words.
        let text = "log 2h type: Development date: 2026-11-03 fixed the ring";
        let list = parse(text);
        assert!(list.problems.is_empty(), "{:?}", list.problems);
        let (_, duration, kind, date, body) = parts(&list);
        assert_eq!(duration, &Some(a(text, "2h", false)));
        assert_eq!(kind, &Some(a(text, "Development", false)));
        assert_eq!(date, &Some(a(text, "2026-11-03", false)));
        assert_eq!(body, &Some(a(text, "fixed the ring", false)));
        assert_eq!(list.commands.len(), 1);

        let text = "Записать 2ч дата: вчера тип: Code Review \"исправил кольцо\"";
        let list = parse(text);
        assert!(list.problems.is_empty(), "{:?}", list.problems);
        let (_, duration, kind, date, body) = parts(&list);
        assert_eq!(duration, &Some(a(text, "2ч", false)));
        assert_eq!(kind, &Some(a(text, "Code Review", false)));
        assert_eq!(date, &Some(a(text, "вчера", false)));
        let body = body.as_ref().unwrap();
        assert_eq!((body.text.as_str(), body.quoted), ("исправил кольцо", true));
        assert_eq!(body.span, sp(text, "\"исправил кольцо\""));
        assert_eq!(list.commands[0].span(), sp(text, text));

        // A description opens on a quote to hold a command word; unquoted, the word starts the
        // next command.
        let text = "log 1h \"delete the cache\"";
        assert_eq!(
            parts(&parse(text)).4,
            &Some(qa(text, "\"delete the cache\""))
        );
        let text = "log 1h \"delete\" the cache";
        assert_eq!(
            parts(&parse(text))
                .4
                .as_ref()
                .map(|body| body.text.as_str()),
            Some("delete the cache")
        );
        let list = parse("log 1h delete");
        assert!(parts(&list).4.is_none());
        assert!(matches!(list.commands[1], Command::Delete(_)));
        let text = "log 1h fixed the tag web";
        let list = parse(text);
        assert_eq!(parts(&list).4, &Some(a(text, "fixed the", false)));
        assert!(matches!(list.commands[1], Command::Tag { .. }));

        // No duration: what follows stays for resolution to refuse.
        for text in ["log", "log type: Dev", "log delete"] {
            let list = parse(text);
            let (word, duration, _, _, _) = parts(&list);
            assert!(duration.is_none(), "{text}");
            assert_eq!(word, &sp(text, "log"));
        }
        assert_eq!(
            parts(&parse("log type: Dev")).2,
            &Some(a("log type: Dev", "Dev", false))
        );
        // A word a number starts is no description's first word: the duration takes it.
        let text = "log 1h 30x fix";
        let list = parse(text);
        assert_eq!(parts(&list).1, &Some(a(text, "1h 30x", false)));
        assert_eq!(parts(&list).4, &Some(a(text, "fix", false)));
        // A named part with no value, or twice, is the parser's own refusal.
        for text in ["log 1h type:", "log 1h date:", "log 1h type: A type: B"] {
            let list = parse(text);
            assert_eq!(list.commands, [Command::Error(sp(text, text))], "{text}");
        }
        assert_eq!(
            parse("log 1h type:").problems[0].code,
            CommandCode::CmdValueExpected
        );
        assert_eq!(
            parse("log 1h type: A type: B").problems[0].code,
            CommandCode::CmdWrongKind
        );
    }

    /// cmd_018: the canonical text — the English verb and part names, a description quoted only
    /// where it would not read back — and what prints reads back to itself.
    #[test]
    fn cmd_018_log_prints_and_reads_back() {
        assert_eq!(
            print_commands(&parse(
                "Записать 1h30м тип: Development дата: сегодня \"delete the cache\""
            )),
            "log 1h30м type: Development date: сегодня \"delete the cache\""
        );
        assert_eq!(
            print_commands(&parse("log 1h fixed the ring")),
            "log 1h fixed the ring"
        );
        assert_eq!(
            print_commands(&parse("log 1h \"delete\" the  cache")),
            "log 1h \"delete the cache\""
        );
        for text in [
            "log 1h \"2FA login\"",
            "log 1h \"fix(a, b)\"",
            "log 1h type: \"delete\"",
        ] {
            assert_eq!(print_commands(&parse(text)), text);
        }
        for text in [
            "Записать 1h 30м дата: вчера",
            "log 1h \"delete\" the  cache",
            "log 1h type: Development fixed it",
        ] {
            let printed = print_commands(&parse(text));
            assert_eq!(print_commands(&parse(&printed)), printed, "{text}");
        }
    }
}
