//! The shipped sets (the plan's §8.4): batch 1 — the twelve simple on-change sets,
//! acknowledgments, reminders and validation; batch 2 — the linked and scheduled sets:
//! dependencies, due dates, reporter approval, mail, auto-linking, escalation, subtask
//! inheritance and the kanban pull; batch 3 — step 2.4's time sets: the two timers and the
//! spent time policy. Reference semantics; names, texts and word lists are ours.
//! Every set ships inert — not attached anywhere — and every user-facing line goes through its
//! catalogs (AUT-057) in both languages the instance speaks, so the message follows the
//! instance language. Rules address fields by their built-in key, which survives renames and
//! languages, and declare what they need so a project without it shows needs-setup
//! (AUT-017–AUT-019) before the set may attach. A rule spells a shipped name in English
//! and meets either language: its requirements match a name's twin (`automation::names`),
//! and where a rule compares names itself it lists both.

use super::builtin::{BuiltinModule, BuiltinSet, ShippedSetting};
use super::{ModuleKind, SettingScope};

const EN: &str = "en";
const RU: &str = "ru";

const fn module(name: &'static str, kind: ModuleKind, text: &'static str) -> BuiltinModule {
    BuiltinModule {
        name,
        kind,
        text,
        start_disabled: false,
    }
}

/// A shipped rule that begins off wherever the set attaches (AUT-076: the kanban pull rule,
/// D-048's revisit) — the project's own toggle turns it on.
const fn module_off(name: &'static str, kind: ModuleKind, text: &'static str) -> BuiltinModule {
    BuiltinModule {
        name,
        kind,
        text,
        start_disabled: true,
    }
}

const fn setting(key: &'static str, kind: &'static str) -> ShippedSetting {
    ShippedSetting {
        key,
        scope: SettingScope::Project,
        kind,
        secret: false,
    }
}

/// A shipped setting that never shows its value back (AUT-054): the run sees an opaque
/// reference, only the webhook and HTTP builders open it.
const fn secret_setting(key: &'static str, kind: &'static str) -> ShippedSetting {
    ShippedSetting {
        key,
        scope: SettingScope::Project,
        kind,
        secret: true,
    }
}

/// AUT-064: fix versions belong on issues that may still be fixed; the non-fix states clear
/// them and say so. For a duplicate the version is tracked on the original, so clearing is
/// right — nothing moves.
const CLEAR_FIX_VERSIONS: BuiltinSet = BuiltinSet {
    machine_name: "clear-fix-versions",
    title: "Clear fix versions",
    auto_attach: false,
    modules: &[module(
        "clear",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

// The non-fix states by their shipped names in either language of the instance.
const NOT_FIX = [
  'Can’t reproduce', 'Duplicate', 'Won’t fix', 'Incomplete', 'Obsolete',
  'Не воспроизводится', 'Дубликат', 'Не будет исправлена', 'Не хватает данных', 'Неактуальна',
];

export default onChange({
  title: 'Clear fix versions',
  requirements: {
    fields: [
      { alias: 'state', name: 'state', kind: 'state', multi: false },
      { alias: 'fix_versions', name: 'fix_versions', kind: 'version', multi: true },
    ],
  },
  run(ctx) {
    const state = ctx.becomes('state');
    if (state === null || !NOT_FIX.includes(state)) return;
    if (!ctx.flags.new && ctx.was('state') === state) return;
    const held = ctx.issue.get('fix_versions') ?? [];
    if (held.length === 0) return;
    ctx.issue.set('fix_versions', []);
    ctx.message('cleared', { text: ctx.i18n('fix_versions_cleared') });
  },
});
"#,
    )],
    settings: &[],
    messages: &[
        (
            EN,
            &[(
                "fix_versions_cleared",
                "The fix versions have been cleared.",
            )],
        ),
        (
            RU,
            &[("fix_versions_cleared", "«Исправлено в версиях» очищено.")],
        ),
    ],
};

/// AUT-067: a verified issue is closed for commenting — a comment on an issue that was
/// verified *before* this change is refused; one that arrives with the verification itself
/// may stand.
const VERIFIED_NO_COMMENTS: BuiltinSet = BuiltinSet {
    machine_name: "verified-no-comments",
    title: "No comments on verified",
    auto_attach: false,
    modules: &[module(
        "block-comments",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

// «Verified» in either language of the instance.
const VERIFIED = ['Verified', 'Проверена'];
export default onChange({
  title: 'Close comments on verified',
  requirements: {
    fields: [{ alias: 'state', name: 'state', kind: 'state', multi: false }],
  },
  run(ctx) {
    const added = ctx.added('comments') ?? [];
    if (added.length === 0) return;
    if (ctx.flags.new) return;
    if (VERIFIED.includes(ctx.was('state'))) {
      ctx.block(ctx.i18n('verified_closed'));
    }
  },
});
"#,
    )],
    settings: &[],
    messages: &[
        (
            EN,
            &[(
                "verified_closed",
                "The issue is verified, so its comments are closed.",
            )],
        ),
        (
            RU,
            &[(
                "verified_closed",
                "Задача проверена, комментарии к ней закрыты.",
            )],
        ),
    ],
};

/// AUT-068: a draft that keeps an empty description gains the bug-report template as soon as
/// the author types the summary or sets any field; an author who starts in the description
/// keeps their own words.
const DEFAULT_DESCRIPTION: BuiltinSet = BuiltinSet {
    machine_name: "default-description",
    title: "Default description",
    auto_attach: false,
    modules: &[module(
        "template",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

export default onChange({
  title: 'Insert the description template',
  run(ctx) {
    if (!ctx.issue.draft) return;
    const was = ctx.was('description');
    const becomes = ctx.becomes('description');
    if (becomes !== null && becomes !== '') return;
    if (was !== null && was !== '') return;
    ctx.issue.description = ctx.i18n('description_template');
  },
});
"#,
    )],
    settings: &[],
    messages: &[
        (
            EN,
            &[(
                "description_template",
                "## What steps will reproduce the problem?\n\n1. \n2. \n3. \n\n## What is the \
                 expected result?\n\n\n\n## What happens instead?\n\n\n\n## Anything else to \
                 add\n\nA screenshot helps when words are not enough.",
            )],
        ),
        (
            RU,
            &[(
                "description_template",
                "## Что нужно сделать, чтобы воспроизвести проблему?\n\n1. \n2. \n3. \n\n## \
                 Какой результат ожидается?\n\n\n\n## Что происходит вместо этого?\n\n\n\n## \
                 Что ещё стоит добавить\n\nСкриншот скажет больше слов.",
            )],
        ),
    ],
};

/// AUT-072: a reminder when the text speaks of attaching but no file stands behind it — on
/// submit without files, when the description names attaching, when a new comment without
/// files does. The word list is a helper module's to edit.
const FORGOTTEN_ATTACHMENT: BuiltinSet = BuiltinSet {
    machine_name: "forgotten-attachment",
    title: "Forgotten attachment",
    auto_attach: false,
    modules: &[
        module(
            "attach-words",
            ModuleKind::Helper,
            r#"// The forms of "attach" the reminder listens for: whole words, case-insensitive.
// An administrator widens the list here, in the module's text.
export const ATTACH_WORDS = [
  'attach', 'attached', 'attaching', 'attachment', 'attachments',
  'вложение', 'вложения', 'вложений', 'вложением', 'вложенные', 'вложенных',
  'приложи', 'приложил', 'приложила', 'приложим', 'приложите', 'приложить',
  'приложена', 'приложено', 'приложены',
  'прикрепи', 'прикрепил', 'прикрепила', 'прикрепите', 'прикрепить',
  'прикреплён', 'прикреплена', 'прикреплено',
];

// Whether the text names attaching, by whole word — separators are the boundaries.
export function mentions(text) {
  const body = String(text ?? '');
  return ATTACH_WORDS.some((word) => whole(body, word));
}

function whole(body, word) {
  const re = new RegExp('(^|[^\\p{L}\\p{N}])' + quote(word) + '($|[^\\p{L}\\p{N}])', 'iu');
  return re.test(body);
}

function quote(word) {
  return word.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}
"#,
        ),
        module(
            "remind",
            ModuleKind::OnChange,
            r#"import { onChange } from 'prostor';
import { mentions } from './attach-words';

export default onChange({
  title: 'Remind about attachments',
  run(ctx) {
    if (ctx.issue.draft) return;
    const files = ctx.issue.attachments ?? [];
    const say = () => ctx.message('reminded', { text: ctx.i18n('mention_without_files') });
    if (ctx.flags.submitted && files.length === 0) {
      ctx.message('reminded', { text: ctx.i18n('submit_without_files') });
      return;
    }
    const was = String(ctx.was('description') ?? '');
    const becomes = String(ctx.becomes('description') ?? '');
    if (becomes !== was && files.length === 0 && mentions(becomes)) {
      say();
      return;
    }
    const added = ctx.added('comments') ?? [];
    if (added.length === 0) return;
    for (const comment of ctx.issue.comments ?? []) {
      if (comment.id === null) continue;
      if (!added.some((item) => item.id === comment.id)) continue;
      const own = files.filter((file) => file.comment === comment.id);
      if (own.length === 0 && mentions(comment.text)) {
        say();
        return;
      }
    }
  },
});
"#,
        ),
    ],
    settings: &[],
    messages: &[
        (
            EN,
            &[
                (
                    "submit_without_files",
                    "The issue carries no attachments — were there files to attach?",
                ),
                (
                    "mention_without_files",
                    "You mentioned attaching a file, but no file is attached.",
                ),
            ],
        ),
        (
            RU,
            &[
                (
                    "submit_without_files",
                    "К задаче не приложено ни одного файла — есть что приложить?",
                ),
                (
                    "mention_without_files",
                    "Вы упомянули вложение, но ни один файл не приложен.",
                ),
            ],
        ),
    ],
};

/// AUT-074: the combinations our tracker calls forbidden — a blocking priority on a new
/// issue, an open issue without an assignee — refuse the change that produces them.
const FORBIDDEN_COMBINATIONS: BuiltinSet = BuiltinSet {
    machine_name: "forbidden-combinations",
    title: "Forbidden combinations",
    auto_attach: false,
    modules: &[module(
        "block-combinations",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

// The names the combinations speak of, in either language of the instance.
const BLOCKING = ['Blocking', 'Блокирующий'];
const NEW = ['New', 'Новая'];
const OPEN = ['Open', 'Открыта'];
export default onChange({
  title: 'Forbid value combinations',
  requirements: {
    fields: [
      { alias: 'priority', name: 'priority', kind: 'enum', multi: false },
      { alias: 'state', name: 'state', kind: 'state', multi: false },
      { alias: 'assignee', name: 'assignee', kind: 'user', multi: false },
    ],
  },
  run(ctx) {
    const touched = ctx.flags.new
      || ctx.was('priority') !== ctx.becomes('priority')
      || ctx.was('state') !== ctx.becomes('state')
      || ctx.was('assignee') !== ctx.becomes('assignee');
    if (!touched) return;
    const priority = ctx.issue.get('priority');
    const state = ctx.issue.get('state');
    if (BLOCKING.includes(priority) && NEW.includes(state)) {
      ctx.block(ctx.i18n('blocking_on_new'));
    }
    if (OPEN.includes(state) && (ctx.issue.get('assignee') ?? null) === null) {
      ctx.block(ctx.i18n('open_without_assignee'));
    }
  },
});
"#,
    )],
    settings: &[],
    messages: &[
        (
            EN,
            &[
                (
                    "blocking_on_new",
                    "A new issue cannot hold the blocking priority.",
                ),
                ("open_without_assignee", "An open issue needs an assignee."),
            ],
        ),
        (
            RU,
            &[
                (
                    "blocking_on_new",
                    "Новой задаче нельзя ставить блокирующий приоритет.",
                ),
                (
                    "open_without_assignee",
                    "Открытой задаче нужен исполнитель.",
                ),
            ],
        ),
    ],
};

/// AUT-082: a comment, summary or description holding a stop word as a whole word is
/// refused, naming the word. The list starts empty and lives in a helper module's text.
const STOP_WORDS: BuiltinSet = BuiltinSet {
    machine_name: "stop-words",
    title: "Stop words",
    auto_attach: false,
    modules: &[
        module(
            "words",
            ModuleKind::Helper,
            r#"// The stop words the blocker refuses: whole words, case-insensitive. The list starts
// empty — an administrator fills it here, in the module's text.
export const STOP_WORDS = [];

// The first stop word the text holds as a whole word, or null.
export function found(text) {
  const body = String(text ?? '');
  for (const word of STOP_WORDS) {
    const needle = String(word).trim();
    if (needle === '') continue;
    const re = new RegExp('(^|[^\\p{L}\\p{N}])' + quote(needle) + '($|[^\\p{L}\\p{N}])', 'iu');
    if (re.test(body)) return needle;
  }
  return null;
}

function quote(word) {
  return word.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}
"#,
        ),
        module(
            "block",
            ModuleKind::OnChange,
            r#"import { onChange } from 'prostor';
import { found } from './words';

export default onChange({
  title: 'Block stop words',
  run(ctx) {
    if (ctx.flags.new || ctx.was('summary') !== ctx.becomes('summary')) {
      const word = found(ctx.becomes('summary'));
      if (word !== null) return refuse(ctx, word);
    }
    if (ctx.flags.new || ctx.was('description') !== ctx.becomes('description')) {
      const word = found(ctx.becomes('description'));
      if (word !== null) return refuse(ctx, word);
    }
    const added = ctx.added('comments') ?? [];
    if (added.length === 0) return;
    for (const comment of ctx.issue.comments ?? []) {
      if (comment.id === null) continue;
      if (!added.some((item) => item.id === comment.id)) continue;
      const word = found(comment.text);
      if (word !== null) return refuse(ctx, word);
    }
  },
});

function refuse(ctx, word) {
  ctx.block(ctx.i18n('stop_word', { word: word }));
}
"#,
        ),
    ],
    settings: &[],
    messages: &[
        (
            EN,
            &[(
                "stop_word",
                "The text holds a stop word: “{word}”. Please rephrase it.",
            )],
        ),
        (
            RU,
            &[(
                "stop_word",
                "В тексте стоп-слово: «{word}». Переформулируйте, пожалуйста.",
            )],
        ),
    ],
};

/// AUT-086: a state of Fixed promises a version the fix ships in; without one the change is
/// refused and the fix versions field is named.
const FIX_VERSION_REQUIRED: BuiltinSet = BuiltinSet {
    machine_name: "fix-version-required",
    title: "Fix version required",
    auto_attach: false,
    modules: &[module(
        "require-fix-version",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

const FIXED = ['Fixed', 'Исправлена'];
export default onChange({
  title: 'Require a fix version to resolve',
  requirements: {
    fields: [
      { alias: 'state', name: 'state', kind: 'state', multi: false },
      { alias: 'fix_versions', name: 'fix_versions', kind: 'version', multi: true },
    ],
  },
  run(ctx) {
    if (!FIXED.includes(ctx.becomes('state'))) return;
    if (!ctx.flags.new && FIXED.includes(ctx.was('state'))) return;
    const held = ctx.issue.get('fix_versions') ?? [];
    if (held.length === 0) {
      ctx.block(ctx.i18n('fix_version_required'));
    }
  },
});
"#,
    )],
    settings: &[],
    messages: &[
        (
            EN,
            &[(
                "fix_version_required",
                "A fixed issue needs a fix version: fill “Fix versions” in.",
            )],
        ),
        (
            RU,
            &[(
                "fix_version_required",
                "Исправленной задаче нужна версия: заполните «Исправлено в версиях».",
            )],
        ),
    ],
};

/// AUT-095: whoever starts the work takes the issue — when the state reaches In progress
/// unassigned, the account that moved it takes it, if the field's allowed list accepts them.
const ASSIGN_ON_START: BuiltinSet = BuiltinSet {
    machine_name: "assign-on-start",
    title: "Assign on start",
    auto_attach: false,
    modules: &[module(
        "assign",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

const IN_PROGRESS = ['In progress', 'В работе'];
export default onChange({
  title: 'Assign on start of work',
  requirements: {
    fields: [
      { alias: 'state', name: 'state', kind: 'state', multi: false },
      { alias: 'assignee', name: 'assignee', kind: 'user', multi: false },
    ],
  },
  run(ctx) {
    if (!IN_PROGRESS.includes(ctx.becomes('state'))) return;
    if (!ctx.flags.new && IN_PROGRESS.includes(ctx.was('state'))) return;
    if ((ctx.issue.get('assignee') ?? null) !== null) return;
    const me = ctx.user.login;
    const allowed = (ctx.field('assignee') ?? {}).allowed ?? [];
    if (!allowed.includes(me)) return;
    ctx.issue.set('assignee', me);
    ctx.message('assigned', { text: ctx.i18n('assignee_set', { name: ctx.user.name }) });
  },
});
"#,
    )],
    settings: &[],
    messages: &[
        (
            EN,
            &[(
                "assignee_set",
                "The work started, so the issue is assigned to {name}.",
            )],
        ),
        (
            RU,
            &[("assignee_set", "Работа начата, задача назначена на {name}.")],
        ),
    ],
};

/// AUT-097: an issue that comes back from resolved loses the tag that said its fix was
/// confirmed, and says so. The tag's name is a per-project setting.
const CONFIRMED_TAG_REOPEN: BuiltinSet = BuiltinSet {
    machine_name: "confirmed-tag-reopen",
    title: "Confirmed tag on reopen",
    auto_attach: false,
    modules: &[module(
        "untag",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

export default onChange({
  title: 'Remove the confirmed tag on reopen',
  run(ctx) {
    if (!ctx.flags.unresolved) return;
    const name = String(ctx.settings.get('tag') ?? 'confirmed');
    const held = (ctx.issue.tags ?? []).some(
      (tag) => String(tag.name).toLowerCase() === name.toLowerCase(),
    );
    if (!held) return;
    ctx.issue.removeTag(name);
    ctx.message('untagged', { text: ctx.i18n('tag_removed', { tag: name }) });
  },
});
"#,
    )],
    settings: &[setting("tag", "string")],
    messages: &[
        (
            EN,
            &[(
                "tag_removed",
                "The “{tag}” tag is gone: the issue is open again.",
            )],
        ),
        (
            RU,
            &[("tag_removed", "Метка «{tag}» снята: задача снова открыта.")],
        ),
    ],
};

/// AUT-099: a resolved issue takes no votes — a vote cast or taken back on one is refused.
const NO_VOTES_ON_RESOLVED: BuiltinSet = BuiltinSet {
    machine_name: "no-votes-on-resolved",
    title: "No votes on resolved",
    auto_attach: false,
    modules: &[module(
        "block-votes",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

export default onChange({
  title: 'Close votes on resolved',
  run(ctx) {
    const added = ctx.added('votes') ?? [];
    const removed = ctx.removed('votes') ?? [];
    if (added.length === 0 && removed.length === 0) return;
    if (ctx.issue.resolved !== null) {
      ctx.block(ctx.i18n('resolved_takes_no_votes'));
    }
  },
});
"#,
    )],
    settings: &[],
    messages: &[
        (
            EN,
            &[(
                "resolved_takes_no_votes",
                "A resolved issue takes no votes.",
            )],
        ),
        (
            RU,
            &[(
                "resolved_takes_no_votes",
                "За решённую задачу нельзя голосовать.",
            )],
        ),
    ],
};

/// AUT-100: when an issue's votes cross the threshold in one change, the project leader —
/// or the account the setting names — starts watching it. The threshold and the recipient
/// are per-project settings.
const POPULAR_WATCHER: BuiltinSet = BuiltinSet {
    machine_name: "popular-watcher",
    title: "Popular issue watcher",
    auto_attach: false,
    modules: &[module(
        "watch",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

export default onChange({
  title: 'The leader watches popular issues',
  run(ctx) {
    const added = ctx.added('votes') ?? [];
    const removed = ctx.removed('votes') ?? [];
    if (added.length === 0 && removed.length === 0) return;
    const now = ctx.issue.votes.count;
    const before = now - added.length + removed.length;
    const threshold = Number(ctx.settings.get('threshold') ?? 10);
    if (!(before < threshold && now >= threshold)) return;
    const recipient = String(ctx.settings.get('recipient') ?? '').trim()
      || String((ctx.projects.find(ctx.project.key) ?? {}).leader ?? '');
    if (recipient === '') return;
    if (ctx.issue.watched(recipient)) return;
    ctx.issue.watch(recipient);
    ctx.message('watching', {
      text: ctx.i18n('leader_watching', { who: recipient, threshold: threshold }),
    });
  },
});
"#,
    )],
    settings: &[
        setting("threshold", "number"),
        setting("recipient", "string"),
    ],
    messages: &[
        (
            EN,
            &[(
                "leader_watching",
                "The votes crossed {threshold}, so {who} now watches the issue.",
            )],
        ),
        (
            RU,
            &[(
                "leader_watching",
                "Голоса перевалили за {threshold}, теперь {who} следит за задачей.",
            )],
        ),
    ],
};

/// AUT-101: an issue that will not be fixed ships in no build — “Fixed in build” lands on
/// Never, a value the requirement demands so needs-setup asks for it.
const WONT_FIX_BUILD: BuiltinSet = BuiltinSet {
    machine_name: "wont-fix-build",
    title: "Won’t fix build",
    auto_attach: false,
    modules: &[module(
        "set-build",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

const WONT_FIX = ['Won’t fix', 'Не будет исправлена'];
export default onChange({
  title: 'Set the build to Never',
  requirements: {
    fields: [
      { alias: 'state', name: 'state', kind: 'state', multi: false },
      {
        alias: 'build',
        name: 'fixed_in_build',
        kind: 'build',
        multi: false,
        values: [{ alias: 'never', name: 'Never' }],
      },
    ],
  },
  run(ctx) {
    if (!WONT_FIX.includes(ctx.becomes('state'))) return;
    if (!ctx.flags.new && WONT_FIX.includes(ctx.was('state'))) return;
    if (ctx.becomes('fixed_in_build') === 'never') return;
    ctx.issue.set('fixed_in_build', 'never');
    ctx.message('build_set', { text: ctx.i18n('build_is_never') });
  },
});
"#,
    )],
    settings: &[],
    messages: &[
        (
            EN,
            &[(
                "build_is_never",
                "The issue will not be fixed, so “Fixed in build” is set to Never.",
            )],
        ),
        (
            RU,
            &[(
                "build_is_never",
                "Задача не будет исправлена: «Исправлено в сборке» — Never.",
            )],
        ),
    ],
};

/// AUT-069: an issue that promises a fix may not keep the promise while what it waits for
/// stands unresolved — reaching Fixed with an open, submitted dependency from a live project is
/// refused, and the message names the blocker.
const OPEN_DEPENDENCIES_GATE: BuiltinSet = BuiltinSet {
    machine_name: "open-dependencies-gate",
    title: "Open dependencies gate",
    auto_attach: false,
    modules: &[module(
        "gate",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

const FIXED = ['Fixed', 'Исправлена'];
export default onChange({
  title: 'Block resolving with open dependencies',
  requirements: {
    fields: [{ alias: 'state', name: 'state', kind: 'state', multi: false }],
    links: [{ outward: 'blocks', inward: 'blocked by' }],
  },
  run(ctx) {
    if (!FIXED.includes(ctx.becomes('state'))) return;
    if (!ctx.flags.new && FIXED.includes(ctx.was('state'))) return;
    for (const end of ctx.issue.links('blocked by')) {
      const dependency = ctx.issues.find(end.id);
      if (dependency === null || dependency.draft || dependency.resolved) continue;
      const project = dependency.project === null ? null : ctx.projects.find(dependency.project);
      if (project !== null && project.archived) continue;
      ctx.block(ctx.i18n('dependency_open', { issue: end.number ?? String(end.id) }));
      return;
    }
  },
});
"#,
    )],
    settings: &[],
    messages: &[
        (
            EN,
            &[(
                "dependency_open",
                "The issue still waits for {issue}, which is not resolved.",
            )],
        ),
        (
            RU,
            &[(
                "dependency_open",
                "Задача всё ещё ждёт {issue}, а та не решена.",
            )],
        ),
    ],
};

/// AUT-070: a due date is part of submitting — the field must allow empty values for the check
/// to speak — and every weekday morning the overdue, unresolved issues remind their assignee
/// (the project leader when nobody holds one), day after day until the date moves.
const DUE_DATE_DISCIPLINE: BuiltinSet = BuiltinSet {
    machine_name: "due-date-discipline",
    title: "Due date discipline",
    auto_attach: false,
    modules: &[
        module(
            "require",
            ModuleKind::OnChange,
            r#"import { onChange } from 'prostor';

export default onChange({
  title: 'A submitted issue needs its due date',
  requirements: {
    fields: [{ alias: 'due_date', name: 'Due date', kind: 'date', multi: false }],
  },
  run(ctx) {
    if (!ctx.flags.submitted || ctx.issue.draft) return;
    if (ctx.issue.get('due_date') !== null) return;
    ctx.block(ctx.i18n('due_date_required'));
  },
});
"#,
        ),
        module(
            "remind",
            ModuleKind::OnSchedule,
            r#"import { onSchedule } from 'prostor';

export default onSchedule({
  title: 'Remind about overdue issues',
  requirements: {
    fields: [{ alias: 'due_date', name: 'Due date', kind: 'date', multi: false }],
  },
  schedule: { cron: '0 0 10 ? * MON-FRI' },
  // The field as the project names it, as a query spells it (ctx.name): the rule spells no real
  // name of its own.
  query: (run) => 'is: unresolved ' + run.name('due_date') + ' < today',
  run(ctx) {
    const assignee = ctx.issue.get('assignee');
    const to = assignee ?? String(ctx.project.leader ?? '');
    if (to === '') return;
    ctx.email({
      to,
      subject: ctx.i18n('overdue_subject', { issue: ctx.issue.number }),
      text: ctx.i18n('overdue_body', { issue: ctx.issue.number, summary: ctx.issue.summary }),
    });
  },
});
"#,
        ),
    ],
    settings: &[],
    messages: &[
        (
            EN,
            &[
                (
                    "due_date_required",
                    "A submitted issue needs its due date: fill “Due date” in.",
                ),
                ("overdue_subject", "[{issue}] The due date has passed"),
                (
                    "overdue_body",
                    "The issue {issue} — {summary} — is unresolved and its due date has \
                     passed. It will remind daily until the date moves or the issue resolves.",
                ),
            ],
        ),
        (
            RU,
            &[
                (
                    "due_date_required",
                    "У отправленной задачи должен быть срок: заполните «Срок».",
                ),
                ("overdue_subject", "[{issue}] Срок прошёл"),
                (
                    "overdue_body",
                    "Задача {issue} — {summary} — не решена, а её срок прошёл. Она будет \
                     напоминать о себе каждый день, пока срок не сдвинут или задача не решена.",
                ),
            ],
        ),
    ],
};

/// AUT-076, the kanban pull (PRJ-024's rule half, D-048's revisit): a submitted issue leaves its
/// stage only when it stands ready to pull, and the pull itself blocks it again — work in
/// progress is pulled, never pushed. The gate ships off (`start_disabled`): the Rust behavior
/// of 1.9 still holds the kanban template until its named migration, and a project that wants
/// the script version turns the rule on in its tab. Moving a stage also offers the mover the
/// unassigned issue, when the assignee field accepts them.
const KANBAN_PULL: BuiltinSet = BuiltinSet {
    machine_name: "kanban-pull",
    title: "Kanban pull",
    auto_attach: false,
    modules: &[
        module_off(
            "gate",
            ModuleKind::OnChange,
            r#"import { onChange } from 'prostor';

export default onChange({
  title: 'Pull, do not push',
  requirements: {
    fields: [
      { alias: 'stage', name: 'Stage', kind: 'state', multi: false },
      {
        alias: 'readiness',
        name: 'Readiness',
        kind: 'enum',
        multi: false,
        values: [
          { alias: 'ready', name: 'Ready to pull' },
          { alias: 'blocked', name: 'Blocked' },
        ],
      },
    ],
  },
  run(ctx) {
    if (ctx.flags.new) return;
    if (ctx.was('stage') === ctx.becomes('stage')) return;
    // The fixpoint re-runs this rule after its own “block it again” write, so the gate asks
    // what the card was before the transaction, not what it is now.
    if (ctx.was('readiness') !== 'ready') {
      ctx.block(ctx.i18n('not_ready_to_pull'));
      return;
    }
    if (ctx.becomes('readiness') !== 'blocked') {
      ctx.issue.set('readiness', 'blocked');
      ctx.message('pulled', { text: ctx.i18n('pulled_and_blocked') });
    }
  },
});
"#,
        ),
        module(
            "assign",
            ModuleKind::OnChange,
            r#"import { onChange } from 'prostor';

export default onChange({
  title: 'Assign on move',
  requirements: {
    fields: [
      { alias: 'stage', name: 'Stage', kind: 'state', multi: false },
      { alias: 'assignee', name: 'assignee', kind: 'user', multi: false },
    ],
  },
  run(ctx) {
    if (ctx.flags.new) return;
    if (ctx.was('stage') === ctx.becomes('stage')) return;
    if ((ctx.issue.get('assignee') ?? null) !== null) return;
    const me = ctx.user.login;
    const allowed = (ctx.field('assignee') ?? {}).allowed ?? [];
    if (!allowed.includes(me)) return;
    ctx.issue.set('assignee', me);
    ctx.message('assigned', { text: ctx.i18n('mover_assigned', { name: ctx.user.name }) });
  },
});
"#,
        ),
    ],
    settings: &[],
    messages: &[
        (
            EN,
            &[
                (
                    "not_ready_to_pull",
                    "The issue is not ready to pull, so its stage stays: set “Readiness” to \
                     Ready to pull first.",
                ),
                (
                    "pulled_and_blocked",
                    "The issue was pulled, so it stands blocked until it is ready again.",
                ),
                (
                    "mover_assigned",
                    "The stage moved, so the issue is assigned to {name}.",
                ),
            ],
        ),
        (
            RU,
            &[
                (
                    "not_ready_to_pull",
                    "Задачу нельзя брать, поэтому этап не меняется: сначала поставьте \
                     «Готовность» в «Можно брать».",
                ),
                (
                    "pulled_and_blocked",
                    "Задачу взяли в работу, и она заблокирована, пока снова не будет готова.",
                ),
                (
                    "mover_assigned",
                    "Этап сменился, задача назначена на {name}.",
                ),
            ],
        ),
    ],
};

/// AUT-077: a fix wants its reporter's eyes — reaching Pending verification hands the issue to
/// the reporter (when the assignee field accepts them) and emails them to verify. The reporter
/// who moved the state themselves already knows: no letter.
const REPORTER_APPROVAL: BuiltinSet = BuiltinSet {
    machine_name: "reporter-approval",
    title: "Reporter approval",
    auto_attach: false,
    modules: &[module(
        "hand-over",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

export default onChange({
  title: 'The reporter verifies the fix',
  requirements: {
    fields: [
      {
        alias: 'state',
        name: 'state',
        kind: 'state',
        multi: false,
        values: [{ alias: 'pending_verification', name: 'Pending verification' }],
      },
      { alias: 'assignee', name: 'assignee', kind: 'user', multi: false },
    ],
  },
  run(ctx) {
    if (ctx.becomes('state') !== 'pending_verification') return;
    if (!ctx.flags.new && ctx.was('state') === 'pending_verification') return;
    const reporter = ctx.issue.reporter;
    const allowed = (ctx.field('assignee') ?? {}).allowed ?? [];
    if (allowed.includes(reporter) && ctx.issue.get('assignee') !== reporter) {
      ctx.issue.set('assignee', reporter);
      ctx.message('assigned', { text: ctx.i18n('reporter_assigned') });
    }
    if (reporter === ctx.user.login) return;
    ctx.email({
      to: reporter,
      subject: ctx.i18n('verify_subject', { issue: ctx.issue.number }),
      text: ctx.i18n('verify_body', { issue: ctx.issue.number, summary: ctx.issue.summary }),
    });
  },
});
"#,
    )],
    settings: &[],
    messages: &[
        (
            EN,
            &[
                (
                    "reporter_assigned",
                    "The issue waits for its reporter to verify the fix.",
                ),
                ("verify_subject", "[{issue}] Please verify the fix"),
                (
                    "verify_body",
                    "The issue {issue} — {summary} — reached Pending verification. Please \
                     look at the fix and verify it, or send the issue back.",
                ),
            ],
        ),
        (
            RU,
            &[
                (
                    "reporter_assigned",
                    "Задача ждёт, пока её автор проверит исправление.",
                ),
                ("verify_subject", "[{issue}] Проверьте исправление"),
                (
                    "verify_body",
                    "Задача {issue} — {summary} — дошла до «Ожидает проверки». Посмотрите \
                     исправление и проверьте его или верните задачу в работу.",
                ),
            ],
        ),
    ],
};

/// AUT-078: when a blocker resolves, its dependents hear it first — every unresolved issue this
/// one blocks emails its assignee, unless they are the one who resolved it.
const DEPENDENTS_MAIL: BuiltinSet = BuiltinSet {
    machine_name: "dependents-mail",
    title: "Dependents mail",
    auto_attach: false,
    modules: &[module(
        "notify",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

export default onChange({
  title: 'Tell the dependents their blocker resolved',
  requirements: {
    links: [{ outward: 'blocks', inward: 'blocked by' }],
  },
  run(ctx) {
    if (!ctx.flags.resolved) return;
    for (const end of ctx.issue.links('blocks')) {
      const dependent = ctx.issues.find(end.id);
      if (dependent === null || dependent.draft || dependent.resolved) continue;
      const assignee = dependent.get('assignee');
      if (assignee === null || assignee === ctx.user.login) continue;
      ctx.email({
        to: assignee,
        subject: ctx.i18n('unblocked_subject', { issue: end.number }),
        text: ctx.i18n('unblocked_body', {
          blocker: ctx.issue.number,
          issue: end.number,
          summary: dependent.summary,
        }),
      });
    }
  },
});
"#,
    )],
    settings: &[],
    messages: &[
        (
            EN,
            &[
                ("unblocked_subject", "[{issue}] Its blocker resolved"),
                (
                    "unblocked_body",
                    "The issue {blocker} that {issue} — {summary} — waited for is resolved. \
                     The way is open.",
                ),
            ],
        ),
        (
            RU,
            &[
                ("unblocked_subject", "[{issue}] Блокировка снялась"),
                (
                    "unblocked_body",
                    "Задача {blocker}, которой ждала {issue} — {summary}, решена. Путь \
                     открыт.",
                ),
            ],
        ),
    ],
};

/// AUT-083: words that name issues of this project become links — the first new comment's
/// references land, else the description's; every existing issue named `KEY-12` gains a
/// "related to" link, and the answer lists them. The type must exist (it ships with every
/// instance).
const REFERENCE_LINKS: BuiltinSet = BuiltinSet {
    machine_name: "reference-links",
    title: "Reference links",
    auto_attach: false,
    modules: &[module(
        "link",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

export default onChange({
  title: 'Link the issues the text names',
  requirements: {
    links: [{ outward: 'related to' }],
  },
  run(ctx) {
    if (ctx.issue.draft) return;
    const key = String((ctx.project ?? {}).key ?? '');
    if (key === '') return;
    let text = null;
    const added = ctx.added('comments') ?? [];
    for (const comment of ctx.issue.comments ?? []) {
      if (comment.id === null || comment.deleted) continue;
      if (!added.some((item) => item.id === comment.id)) continue;
      text = comment.text;
      break;
    }
    if (text === null && (ctx.flags.new || ctx.was('description') !== ctx.becomes('description'))) {
      text = ctx.becomes('description');
    }
    if (text === null) return;
    const seen = new Set();
    for (const match of String(text).matchAll(
      new RegExp('(^|[^A-Za-z0-9])(' + key + '-[0-9]+)(?![0-9])', 'g'),
    )) {
      seen.add(match[2]);
    }
    const linked = [];
    const held = ctx.issue.links('related to') ?? [];
    for (const number of seen) {
      if (number === ctx.issue.number) continue;
      let target = null;
      try {
        target = (ctx.search('id: ' + number, { project: key }).issues ?? [])[0] ?? null;
      } catch (error) {
        continue;
      }
      if (target === null) continue;
      if (held.some((end) => end.id === target.id)) continue;
      ctx.issue.addLink('related to', target.id);
      linked.push(number);
    }
    if (linked.length > 0) {
      ctx.message('linked', { text: ctx.i18n('references_linked', { issues: linked.join(', ') }) });
    }
  },
});
"#,
    )],
    settings: &[],
    messages: &[
        (
            EN,
            &[(
                "references_linked",
                "The named issues are now linked: {issues}.",
            )],
        ),
        (
            RU,
            &[(
                "references_linked",
                "Названные задачи теперь связаны: {issues}.",
            )],
        ),
    ],
};

/// AUT-084: two issues keep one link, the newest — adding a relates, duplicate, dependency or
/// subtask link takes the same issue off every other of those directions. Additions from the
/// reverse sides (duplicate of, blocked by, child of) leave the choice alone.
const NEWEST_LINK_WINS: BuiltinSet = BuiltinSet {
    machine_name: "newest-link-wins",
    title: "Newest link wins",
    auto_attach: false,
    modules: &[module(
        "replace",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

const DIRECTIONS = ['related to', 'has duplicate', 'blocks', 'parent of'];

export default onChange({
  title: 'One link between two issues',
  requirements: {
    links: [
      { outward: 'related to' },
      { outward: 'has duplicate', inward: 'duplicate of' },
      { outward: 'blocks', inward: 'blocked by' },
      { outward: 'parent of', inward: 'child of' },
    ],
  },
  run(ctx) {
    for (const direction of DIRECTIONS) {
      const added = ctx.added('links:' + direction) ?? [];
      for (const end of added) {
        for (const other of DIRECTIONS) {
          if (other === direction) continue;
          const held = ctx.issue.links(other) ?? [];
          if (!held.some((item) => item.id === end.id)) continue;
          ctx.issue.removeLink(other, end.id);
          ctx.message('replaced', {
            text: ctx.i18n('link_replaced', {
              issue: end.number ?? String(end.id),
              direction: other,
            }),
          });
        }
      }
    }
  },
});
"#,
    )],
    settings: &[],
    messages: &[
        (
            EN,
            &[(
                "link_replaced",
                "The newer link wins: “{issue}” is off “{direction}” now.",
            )],
        ),
        (
            RU,
            &[(
                "link_replaced",
                "Новая связь важнее: «{issue}» больше не «{direction}».",
            )],
        ),
    ],
};

/// AUT-087: age teaches priority — every midnight an unresolved issue that sat too long at a
/// rank climbs one: a week at Normal raises Elevated, ten days at Elevated raise High, twelve
/// days at High raise Blocking. The dates are the run's own; the thresholds are settings.
const PRIORITY_ESCALATION: BuiltinSet = BuiltinSet {
    machine_name: "priority-escalation",
    title: "Priority escalation",
    auto_attach: false,
    modules: &[
        module(
            "elevate-normal",
            ModuleKind::OnSchedule,
            r#"import { onSchedule } from 'prostor';

export default onSchedule({
  title: 'Elevate the Normal that aged a week',
  schedule: { cron: '0 0 0 * * ?' },
  requirements: {
    fields: [{ alias: 'priority', name: 'priority', kind: 'enum', multi: false,
        values: [{ alias: 'normal', name: 'Normal' }, { alias: 'elevated', name: 'Elevated' }] }],
  },
  query: (run) => threshold(7, run, 'normal'),
  quiet: true,
  run(ctx) {
    ctx.issue.set('priority', 'elevated');
  },
});

// The query names the field and its value as the project does (ctx.name): the rule spells no
// real name of its own.
function threshold(days, run, value) {
  const since = new Date(Date.now() - days * 86400000).toISOString().slice(0, 10);
  return 'is: unresolved ' + run.name('priority') + ': ' + run.name(value) + ' created < ' + since;
}
"#,
        ),
        module(
            "raise-elevated",
            ModuleKind::OnSchedule,
            r#"import { onSchedule } from 'prostor';

export default onSchedule({
  title: 'Raise the Elevated that aged ten days',
  schedule: { cron: '0 0 0 * * ?' },
  requirements: {
    fields: [{ alias: 'priority', name: 'priority', kind: 'enum', multi: false,
        values: [{ alias: 'elevated', name: 'Elevated' }, { alias: 'high', name: 'High' }] }],
  },
  query: (run) => threshold(10, run, 'elevated'),
  quiet: true,
  run(ctx) {
    ctx.issue.set('priority', 'high');
  },
});

// The query names the field and its value as the project does (ctx.name): the rule spells no
// real name of its own.
function threshold(days, run, value) {
  const since = new Date(Date.now() - days * 86400000).toISOString().slice(0, 10);
  return 'is: unresolved ' + run.name('priority') + ': ' + run.name(value) + ' created < ' + since;
}
"#,
        ),
        module(
            "raise-high",
            ModuleKind::OnSchedule,
            r#"import { onSchedule } from 'prostor';

export default onSchedule({
  title: 'Raise the High that aged twelve days',
  schedule: { cron: '0 0 0 * * ?' },
  requirements: {
    fields: [{ alias: 'priority', name: 'priority', kind: 'enum', multi: false,
        values: [{ alias: 'high', name: 'High' }, { alias: 'blocking', name: 'Blocking' }] }],
  },
  query: (run) => threshold(12, run, 'high'),
  quiet: true,
  run(ctx) {
    ctx.issue.set('priority', 'blocking');
  },
});

// The query names the field and its value as the project does (ctx.name): the rule spells no
// real name of its own.
function threshold(days, run, value) {
  const since = new Date(Date.now() - days * 86400000).toISOString().slice(0, 10);
  return 'is: unresolved ' + run.name('priority') + ': ' + run.name(value) + ' created < ' + since;
}
"#,
        ),
    ],
    settings: &[],
    messages: &[],
};

/// AUT-091: a subtask follows its parent's assignee — a newly linked subtask without one takes
/// the parent's (when this project's field accepts them), and a reassigned parent carries its
/// subtasks along: those on the old assignee, or unassigned like the parent was, move to the
/// new one.
const SUBTASK_ASSIGNEE: BuiltinSet = BuiltinSet {
    machine_name: "subtask-assignee",
    title: "Subtask assignee",
    auto_attach: false,
    modules: &[
        module(
            "inherit",
            ModuleKind::OnChange,
            r#"import { onChange } from 'prostor';

export default onChange({
  title: 'A new subtask takes the parent’s assignee',
  requirements: {
    fields: [{ alias: 'assignee', name: 'assignee', kind: 'user', multi: false }],
    links: [{ outward: 'parent of', inward: 'child of' }],
  },
  run(ctx) {
    const added = ctx.added('links:child of') ?? [];
    if (added.length === 0) return;
    if ((ctx.issue.get('assignee') ?? null) !== null) return;
    const parent = ctx.issues.find(added[0].id);
    if (parent === null) return;
    const theirs = parent.get('assignee');
    if (theirs === null) return;
    const allowed = (ctx.field('assignee') ?? {}).allowed ?? [];
    if (!allowed.includes(theirs)) return;
    ctx.issue.set('assignee', theirs);
    ctx.message('inherited', { text: ctx.i18n('assignee_inherited') });
  },
});
"#,
        ),
        module(
            "follow",
            ModuleKind::OnChange,
            r#"import { onChange } from 'prostor';

export default onChange({
  title: 'Subtasks follow the parent’s assignee',
  requirements: {
    fields: [{ alias: 'assignee', name: 'assignee', kind: 'user', multi: false }],
    links: [{ outward: 'parent of', inward: 'child of' }],
  },
  run(ctx) {
    if (ctx.flags.new) return;
    if (ctx.was('assignee') === ctx.becomes('assignee')) return;
    const was = ctx.was('assignee') ?? null;
    const now = ctx.becomes('assignee') ?? null;
    for (const end of ctx.issue.links('parent of')) {
      const subtask = ctx.issues.find(end.id);
      if (subtask === null || subtask.draft) continue;
      const project = subtask.project === null ? null : ctx.projects.find(subtask.project);
      if (project === null || project.archived) continue;
      const fields = (project.fields ?? []).filter((field) => field.kind === 'user');
      if (fields.length === 0) continue;
      const held = subtask.get('assignee') ?? null;
      if (held !== was) continue;
      if (now === null && held === null) continue;
      if (now !== null && !(fields[0].allowed ?? []).includes(now)) continue;
      subtask.set('assignee', now);
      ctx.message('followed', {
        text: ctx.i18n('subtask_followed', { issue: end.number ?? String(end.id) }),
      });
    }
  },
});
"#,
        ),
    ],
    settings: &[],
    messages: &[
        (
            EN,
            &[
                (
                    "assignee_inherited",
                    "The subtask took its parent’s assignee.",
                ),
                (
                    "subtask_followed",
                    "{issue} followed its parent’s assignee.",
                ),
            ],
        ),
        (
            RU,
            &[
                (
                    "assignee_inherited",
                    "Подзадача взяла исполнителя родителя.",
                ),
                ("subtask_followed", "{issue} переняла исполнителя родителя."),
            ],
        ),
    ],
};

/// AUT-093: a subtask starts in its parent's component — a newly linked subtask with an empty
/// component copies the parent's value by name, and a parent's new component reaches the
/// subtasks that held the old name. A project without the name skips it, as names live per
/// project.
const SUBTASK_COMPONENT: BuiltinSet = BuiltinSet {
    machine_name: "subtask-component",
    title: "Subtask component",
    auto_attach: false,
    modules: &[
        module(
            "inherit",
            ModuleKind::OnChange,
            r#"import { onChange } from 'prostor';

export default onChange({
  title: 'A new subtask takes the parent’s component',
  requirements: {
    fields: [{ alias: 'component', name: 'component', kind: 'owned', multi: false }],
    links: [{ outward: 'parent of', inward: 'child of' }],
  },
  run(ctx) {
    const added = ctx.added('links:child of') ?? [];
    if (added.length === 0) return;
    if (ctx.issue.get('component') !== null) return;
    const parent = ctx.issues.find(added[0].id);
    if (parent === null) return;
    const theirs = parent.get('component');
    if (theirs === null) return;
    const own = (ctx.field('component') ?? {}).values ?? [];
    if (!own.includes(theirs)) return;
    ctx.issue.set('component', theirs);
    ctx.message('inherited', { text: ctx.i18n('component_inherited') });
  },
});
"#,
        ),
        module(
            "follow",
            ModuleKind::OnChange,
            r#"import { onChange } from 'prostor';

export default onChange({
  title: 'Subtasks follow the parent’s component',
  requirements: {
    fields: [{ alias: 'component', name: 'component', kind: 'owned', multi: false }],
    links: [{ outward: 'parent of', inward: 'child of' }],
  },
  run(ctx) {
    if (ctx.flags.new) return;
    if (ctx.was('component') === ctx.becomes('component')) return;
    const was = ctx.was('component');
    const now = ctx.becomes('component');
    if (was === null) return;
    for (const end of ctx.issue.links('parent of')) {
      const subtask = ctx.issues.find(end.id);
      if (subtask === null || subtask.draft) continue;
      const project = subtask.project === null ? null : ctx.projects.find(subtask.project);
      if (project === null || project.archived) continue;
      const field = (project.fields ?? []).find((field) => field.kind === 'owned');
      if (field === undefined) continue;
      if ((subtask.get('component') ?? null) !== was) continue;
      if (now !== null && !(field.values ?? []).includes(now)) continue;
      subtask.set('component', now);
      ctx.message('followed', {
        text: ctx.i18n('subtask_followed', { issue: end.number ?? String(end.id) }),
      });
    }
  },
});
"#,
        ),
    ],
    settings: &[],
    messages: &[
        (
            EN,
            &[
                (
                    "component_inherited",
                    "The subtask took its parent’s component.",
                ),
                (
                    "subtask_followed",
                    "{issue} followed its parent’s component.",
                ),
            ],
        ),
        (
            RU,
            &[
                ("component_inherited", "Подзадача взяла компонент родителя."),
                ("subtask_followed", "{issue} переняла компонент родителя."),
            ],
        ),
    ],
};

/// AUT-102 (§8.5): outgoing webhooks. Per project, one JSON POST to every address of the
/// lists the event names — the issue's creation, update and removal; a comment or a time
/// entry added, updated or removed; an attachment added or removed — plus the catch-all list;
/// a shared token of at least 32 characters rides a configurable header. Delivery is the
/// outbox's: a job per address inside the transaction, three retries with backoff, ten
/// seconds each, ordering not guaranteed, every attempt in the rule log. A time entry rides
/// with its minutes, never as milliseconds.
const OUTGOING_WEBHOOKS: BuiltinSet = BuiltinSet {
    machine_name: "outgoing-webhooks",
    title: "Outgoing webhooks",
    auto_attach: false,
    modules: &[
        module(
            "shared",
            ModuleKind::Helper,
            r#"export function urlsOf(ctx, key) {
  const raw = ctx.settings.get(key);
  if (raw == null || typeof raw !== 'string') return [];
  return raw.split(/[\s,]+/).filter((item) => item.length > 0);
}

export function payloadOf(ctx, event) {
  const changes = {};
  for (const name of ctx.changed()) {
    changes[name] = { old: ctx.was(name), new: ctx.becomes(name) };
  }
  return {
    event,
    timestamp: new Date().toISOString(),
    issue: {
      id: ctx.issue.id,
      number: ctx.issue.number,
      summary: ctx.issue.summary,
      project: ctx.issue.project,
    },
    actor: ctx.user == null ? null : { login: ctx.user.login, name: ctx.user.name },
    changes,
  };
}

// A time entry of an event: its minutes, never as a timestamp, and the names it carries.
export function entryOf(entry) {
  return {
    id: entry.id,
    date: entry.date,
    minutes: entry.minutes,
    description: entry.description,
    author: entry.author,
    type: entry.type,
  };
}

export function send(ctx, event, urls, payload) {
  const header = ctx.settings.get('header');
  const token = ctx.settings.get('token');
  for (const url of urls) {
    ctx.webhook({ url, header, token, event, payload });
  }
}
"#,
        ),
        module(
            "deliver",
            ModuleKind::OnChange,
            r#"import { onChange } from 'prostor';
import { entryOf, urlsOf, payloadOf, send } from './shared';

const EVENTS = [
  ['created', 'issue.created'],
  ['updated', 'issue.updated'],
  ['comment-added', 'comment.added'],
  ['comment-updated', 'comment.updated'],
  ['comment-removed', 'comment.removed'],
  ['attachment-added', 'attachment.added'],
  ['attachment-removed', 'attachment.removed'],
  ['time-entry-added', 'time_entry.added'],
  ['time-entry-updated', 'time_entry.updated'],
  ['time-entry-removed', 'time_entry.removed'],
];

export default onChange({
  title: 'Deliver webhooks',
  run(ctx) {
    const comments = ctx.added('comments') ?? [];
    const commentsGone = ctx.removed('comments') ?? [];
    const files = ctx.added('attachments') ?? [];
    const filesGone = ctx.removed('attachments') ?? [];
    // A restored entry counts as added: it is live again.
    const entries = ctx.added('time_entries') ?? [];
    const entriesGone = ctx.removed('time_entries') ?? [];
    const fired = [];
    if (ctx.flags.new) fired.push('created');
    if (comments.some((item) => item.edited !== true)) fired.push('comment-added');
    if (comments.some((item) => item.edited === true)) fired.push('comment-updated');
    if (commentsGone.length > 0) fired.push('comment-removed');
    if (files.length > 0) fired.push('attachment-added');
    if (filesGone.length > 0) fired.push('attachment-removed');
    if (entries.some((item) => item.edited !== true)) fired.push('time-entry-added');
    if (entries.some((item) => item.edited === true)) fired.push('time-entry-updated');
    if (entriesGone.length > 0) fired.push('time-entry-removed');
    if (!ctx.flags.new && ctx.changed().length > 0) fired.push('updated');
    for (const [key, event] of EVENTS) {
      if (fired.indexOf(key) < 0) continue;
      const urls = urlsOf(ctx, 'urls-' + key).concat(urlsOf(ctx, 'urls-all'));
      if (urls.length === 0) continue;
      const payload = payloadOf(ctx, event);
      if (key === 'comment-added' || key === 'comment-updated') {
        payload.comments = comments.map((item) => {
          const live = (ctx.issue.comments ?? []).find((one) => one.id === item.id);
          return live == null
            ? { id: item.id }
            : { id: item.id, author: live.author, text: live.text, edited: item.edited === true };
        });
      }
      if (key === 'comment-removed') payload.comments = commentsGone;
      if (key === 'attachment-added') payload.attachments = files;
      if (key === 'attachment-removed') payload.attachments = filesGone;
      if (key === 'time-entry-added') payload.time_entries = entries.filter((item) => item.edited !== true).map(entryOf);
      if (key === 'time-entry-updated') payload.time_entries = entries.filter((item) => item.edited === true).map(entryOf);
      if (key === 'time-entry-removed') payload.time_entries = entriesGone.map(entryOf);
      send(ctx, event, urls, payload);
    }
  },
});
"#,
        ),
        module(
            "deliver-removed",
            ModuleKind::OnChange,
            r#"import { onChange } from 'prostor';
import { urlsOf, payloadOf, send } from './shared';

export default onChange({
  title: 'Deliver the removal webhook',
  onRemove: true,
  run(ctx) {
    const urls = urlsOf(ctx, 'urls-removed').concat(urlsOf(ctx, 'urls-all'));
    if (urls.length === 0) return;
    send(ctx, 'issue.removed', urls, payloadOf(ctx, 'issue.removed'));
  },
});
"#,
        ),
    ],
    settings: &[
        setting("urls-created", "string"),
        setting("urls-updated", "string"),
        setting("urls-removed", "string"),
        setting("urls-comment-added", "string"),
        setting("urls-comment-updated", "string"),
        setting("urls-comment-removed", "string"),
        setting("urls-attachment-added", "string"),
        setting("urls-attachment-removed", "string"),
        setting("urls-time-entry-added", "string"),
        setting("urls-time-entry-updated", "string"),
        setting("urls-time-entry-removed", "string"),
        setting("urls-all", "string"),
        setting("header", "string"),
        secret_setting("token", "string"),
    ],
    messages: &[],
};

/// AUT-088 (§8.5): Slack channel notices. On submit, resolve and reopen the set posts one
/// formatted message to every incoming-webhook URL of its secret per-project setting —
/// several channels are several URLs — with a two-second timeout; failures are logged to the
/// rule log. Push only: nothing reads the channel back. The words and the layout are ours and
/// follow the instance language (AUT-057).
const SLACK_NOTICES: BuiltinSet = BuiltinSet {
    machine_name: "slack-notices",
    title: "Slack notices",
    auto_attach: false,
    modules: &[module(
        "post",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';

export default onChange({
  title: 'Post to Slack',
  run(ctx) {
    if (!ctx.flags.submitted && !ctx.flags.resolved && !ctx.flags.unresolved) return;
    // The addresses stay the secret reference: the HTTP domain resolves it host-side, where
    // the unsealed value lives, and posts to every address the secret names (§8.5).
    const urls = ctx.settings.get('urls');
    if (urls == null) return;
    const event = ctx.flags.submitted ? 'submitted'
      : ctx.flags.resolved ? 'resolved' : 'reopened';
    const state = ctx.issue.get('state');
    const priority = ctx.issue.get('priority');
    const assignee = ctx.issue.get('assignee');
    const base = ctx.settings.get('base');
    const link = base == null || base === ''
      ? ctx.issue.number
      : '<' + String(base).replace(/\/+$/, '') + '/issues?q='
        + encodeURIComponent('id:' + ctx.issue.number) + '|' + ctx.issue.number + '>';
    const text = ctx.i18n('message', {
      event: ctx.i18n('event_' + event),
      issue: link,
      summary: ctx.issue.summary,
      state: state == null ? ctx.i18n('none') : String(state),
      priority: priority == null ? ctx.i18n('none') : String(priority),
      assignee: assignee == null ? ctx.i18n('none') : String(assignee),
      by: ctx.user == null ? ctx.i18n('none') : ctx.user.name,
    });
    const color = colorOf(priority);
    const body = { text, attachments: [{ color, text }] };
    try {
      const answer = ctx.http.request('POST', urls, { timeout: 2000, body: { json: body } });
      if (answer.status >= 400) {
        console.warn('Slack answered HTTP ' + answer.status + ' for ' + ctx.issue.number);
      }
    } catch (error) {
      console.warn('Slack post failed for ' + ctx.issue.number + ': ' + error);
    }
  },
});

function colorOf(priority) {
  if (priority == null) return null;
  const name = String(priority).toLowerCase();
  if (name.indexOf('crit') === 0 || name.indexOf('крит') === 0) return '#d93900';
  if (name.indexOf('high') === 0 || name.indexOf('выс') === 0) return '#ed7111';
  if (name.indexOf('low') === 0 || name.indexOf('низ') === 0) return '#1a7f37';
  return '#0969da';
}
"#,
    )],
    settings: &[secret_setting("urls", "string"), setting("base", "string")],
    messages: &[
        (
            EN,
            &[
                ("event_submitted", "submitted"),
                ("event_resolved", "resolved"),
                ("event_reopened", "reopened"),
                ("none", "—"),
                (
                    "message",
                    "{issue}: {summary} — {event}\n{state} · {priority} · {assignee} · by {by}",
                ),
            ],
        ),
        (
            RU,
            &[
                ("event_submitted", "принята"),
                ("event_resolved", "решена"),
                ("event_reopened", "открыта снова"),
                ("none", "—"),
                (
                    "message",
                    "{issue}: {summary} — {event}\n{state} · {priority} · {assignee} · {by}",
                ),
            ],
        ),
    ],
};

/// Batch 1, then batch 2, in the catalog's order.
/// AUT-075, TIME-059: the work timer by state. Entering the in-progress state stores the
/// start moment in a date-time field; leaving it logs the working minutes since then as one
/// entry — authored by the person whose change woke the rule, no type, a fixed description —
/// and the field keeps the moment. The names are requirements matched in either language of
/// the instance (D-076): «Timer time» and «In progress».
const WORK_TIMER: BuiltinSet = BuiltinSet {
    machine_name: "work-timer",
    title: "Work timer by state",
    auto_attach: false,
    modules: &[module(
        "track",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';
import { fromIso, iso, now, periodText } from 'prostor/dates';

export default onChange({
  title: 'Time the work in progress',
  requirements: {
    timeTracking: true,
    fields: [
      { alias: 'timer', name: 'Timer time', kind: 'date_time', multi: false },
      {
        alias: 'state',
        name: 'state',
        kind: 'state',
        multi: false,
        values: [{ alias: 'in_progress', name: 'In progress' }],
      },
    ],
  },
  run(ctx) {
    const moment = now();
    const was = ctx.was('state');
    const becomes = ctx.becomes('state');
    if (becomes === 'in_progress') {
      // The state did not move, or the rule's own write woke it a second time.
      if (!ctx.flags.new && was === 'in_progress') return;
      if (ctx.was('timer') !== ctx.becomes('timer')) return;
      ctx.issue.set('timer', iso(moment));
      ctx.message('started', { text: ctx.i18n('timer_started') });
      return;
    }
    if (was !== 'in_progress' || ctx.issue.draft) return;
    const started = ctx.issue.get('timer');
    if (started === null) return;
    const minutes = ctx.workingMinutes(fromIso(started), moment);
    if (minutes === 0) {
      ctx.message('nothing', { text: ctx.i18n('nothing_to_log') });
      return;
    }
    const description = ctx.i18n('entry_description');
    // The entry the rule just queued is in the journal on its second run.
    if (ctx.issue.time.added().some((entry) => entry.description === description)) return;
    const user = ctx.user;
    ctx.issue.time.add({
      date: moment,
      duration: minutes,
      author: user == null || user.system ? undefined : user.login,
      description,
    });
    ctx.message('logged', { text: ctx.i18n('time_logged', { duration: periodText(minutes * 60000) }) });
  },
});
"#,
    )],
    settings: &[],
    messages: &[
        (
            EN,
            &[
                (
                    "timer_started",
                    "The timer has started: the start moment is saved.",
                ),
                (
                    "time_logged",
                    "The timer has stopped: {duration} of working time is logged.",
                ),
                (
                    "nothing_to_log",
                    "The timer counted less than a minute of working time, so nothing is \
                     logged.",
                ),
                ("entry_description", "Work timer: the time in progress"),
            ],
        ),
        (
            RU,
            &[
                ("timer_started", "Таймер запущен: момент начала сохранён."),
                (
                    "time_logged",
                    "Таймер остановлен: записано рабочего времени — {duration}.",
                ),
                (
                    "nothing_to_log",
                    "Таймер отсчитал меньше минуты рабочего времени — записывать нечего.",
                ),
                ("entry_description", "Таймер: время в работе"),
            ],
        ),
    ],
};

/// AUT-089, TIME-060: the stopwatch timer. An enum field starts and stops the count: Start
/// stores the moment in a date-time field, Stop after a Start logs the time since as one
/// entry; a Stop without a Start says so and logs nothing. `counting` picks the working
/// minutes (the default) or every minute of the elapsed time; `work-type` names the type of
/// the entry.
const STOPWATCH_TIMER: BuiltinSet = BuiltinSet {
    machine_name: "stopwatch-timer",
    title: "Stopwatch timer",
    auto_attach: false,
    modules: &[module(
        "track",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';
import { fromIso, iso, now, periodText } from 'prostor/dates';

export default onChange({
  title: 'Time the stopwatch run',
  requirements: {
    timeTracking: true,
    fields: [
      {
        alias: 'timer',
        name: 'Timer',
        kind: 'enum',
        multi: false,
        values: [{ alias: 'start', name: 'Start' }, { alias: 'stop', name: 'Stop' }],
      },
      { alias: 'timer_time', name: 'Timer time', kind: 'date_time', multi: false },
    ],
  },
  run(ctx) {
    const moment = now();
    const was = ctx.was('timer');
    const becomes = ctx.becomes('timer');
    if (becomes === 'start') {
      // The field did not move, or the rule's own write woke it a second time.
      if (!ctx.flags.new && was === 'start') return;
      if (ctx.was('timer_time') !== ctx.becomes('timer_time')) return;
      ctx.issue.set('timer_time', iso(moment));
      ctx.message('started', { text: ctx.i18n('timer_started') });
      return;
    }
    if (becomes !== 'stop') return;
    const started = ctx.issue.get('timer_time');
    if (was !== 'start' || started === null) {
      ctx.message('not_started', { text: ctx.i18n('timer_not_started') });
      return;
    }
    if (ctx.issue.draft) return;
    const start = fromIso(started);
    const every = String(ctx.settings.get('counting') ?? 'working') === 'all';
    const minutes = every
      ? Math.floor((moment - start) / 60000)
      : ctx.workingMinutes(start, moment);
    if (minutes === 0) {
      ctx.message('nothing', { text: ctx.i18n('nothing_to_log') });
      return;
    }
    const description = ctx.i18n('entry_description');
    // The entry the rule just queued is in the journal on its second run.
    if (ctx.issue.time.added().some((entry) => entry.description === description)) return;
    const type = String(ctx.settings.get('work-type') ?? '').trim();
    const user = ctx.user;
    ctx.issue.time.add({
      date: moment,
      duration: minutes,
      author: user == null || user.system ? undefined : user.login,
      type: type === '' ? undefined : type,
      description,
    });
    ctx.message('logged', { text: ctx.i18n('time_logged', { duration: periodText(minutes * 60000) }) });
  },
});
"#,
    )],
    settings: &[
        setting("counting", "string"),
        setting("work-type", "string"),
    ],
    messages: &[
        (
            EN,
            &[
                ("timer_started", "The timer has started."),
                (
                    "time_logged",
                    "The timer has stopped: {duration} is logged.",
                ),
                (
                    "timer_not_started",
                    "The timer was not started, so there is nothing to log.",
                ),
                (
                    "nothing_to_log",
                    "The timer ran under a minute, so nothing is logged.",
                ),
                ("entry_description", "Stopwatch timer"),
            ],
        ),
        (
            RU,
            &[
                ("timer_started", "Таймер запущен."),
                ("time_logged", "Таймер остановлен: записано {duration}."),
                (
                    "timer_not_started",
                    "Таймер не был запущен — записывать нечего.",
                ),
                (
                    "nothing_to_log",
                    "Таймер шёл меньше минуты — записывать нечего.",
                ),
                ("entry_description", "Таймер-секундомер"),
            ],
        ),
    ],
};

/// TIME-062: the spent time policy. An entry dated further back than `max-age-days` (7 by
/// default; −1 is no limit) or ahead of today while `allow-future` is off is refused, and so
/// is deleting an entry while `block-delete` is on: the change that carried it rolls back.
const SPENT_TIME_POLICY: BuiltinSet = BuiltinSet {
    machine_name: "spent-time-policy",
    title: "Spent time policy",
    auto_attach: false,
    modules: &[module(
        "guard",
        ModuleKind::OnChange,
        r#"import { onChange } from 'prostor';
import { format, now } from 'prostor/dates';

const DAY = 86400000;
// A calendar day as a count of days, from its YYYY-MM-DD, and back.
const dayOf = (text) => {
  const [year, month, day] = text.split('-').map(Number);
  return Date.UTC(year, month - 1, day) / DAY;
};
const textOf = (day) => new Date(day * DAY).toISOString().slice(0, 10);

export default onChange({
  title: 'Check the dates of time entries',
  requirements: { timeTracking: true },
  run(ctx) {
    const limit = Number(ctx.settings.get('max-age-days') ?? 7);
    const allowFuture = ctx.settings.get('allow-future') === true;
    const blockDelete = ctx.settings.get('block-delete') !== false;
    if (blockDelete && ctx.issue.time.removed().length > 0) {
      ctx.block(ctx.i18n('delete_blocked'));
      return;
    }
    // Today in the instance's zone.
    const today = dayOf(format(now(), 'YYYY-MM-DD'));
    const touched = ctx.issue.time.added().concat(ctx.issue.time.edited());
    for (const entry of touched) {
      const age = today - dayOf(entry.date);
      if (limit >= 0 && age > limit) {
        ctx.block(ctx.i18n('too_old', { date: entry.date, limit: textOf(today - limit) }));
        return;
      }
      if (!allowFuture && age < 0) {
        ctx.block(ctx.i18n('in_future', { date: entry.date }));
        return;
      }
    }
  },
});
"#,
    )],
    settings: &[
        setting("max-age-days", "number"),
        setting("allow-future", "boolean"),
        setting("block-delete", "boolean"),
    ],
    messages: &[
        (
            EN,
            &[
                (
                    "too_old",
                    "Time entries can be dated {limit} or later. {date} is too far back.",
                ),
                (
                    "in_future",
                    "Time entries cannot be dated ahead of today. {date} is in the future.",
                ),
                (
                    "delete_blocked",
                    "Time entries cannot be deleted here. Change the entry instead.",
                ),
            ],
        ),
        (
            RU,
            &[
                (
                    "too_old",
                    "Записи времени можно датировать не раньше {limit}. Дата {date} слишком \
                     давняя.",
                ),
                (
                    "in_future",
                    "Записи времени нельзя датировать будущим числом. {date} ещё не наступило.",
                ),
                (
                    "delete_blocked",
                    "Здесь нельзя удалять записи времени. Измените запись.",
                ),
            ],
        ),
    ],
};

pub const ALL: &[BuiltinSet] = &[
    CLEAR_FIX_VERSIONS,
    VERIFIED_NO_COMMENTS,
    DEFAULT_DESCRIPTION,
    FORGOTTEN_ATTACHMENT,
    FORBIDDEN_COMBINATIONS,
    STOP_WORDS,
    FIX_VERSION_REQUIRED,
    ASSIGN_ON_START,
    CONFIRMED_TAG_REOPEN,
    NO_VOTES_ON_RESOLVED,
    POPULAR_WATCHER,
    WONT_FIX_BUILD,
    OPEN_DEPENDENCIES_GATE,
    DUE_DATE_DISCIPLINE,
    KANBAN_PULL,
    REPORTER_APPROVAL,
    DEPENDENTS_MAIL,
    REFERENCE_LINKS,
    NEWEST_LINK_WINS,
    PRIORITY_ESCALATION,
    SUBTASK_ASSIGNEE,
    SUBTASK_COMPONENT,
    OUTGOING_WEBHOOKS,
    SLACK_NOTICES,
    WORK_TIMER,
    STOPWATCH_TIMER,
    SPENT_TIME_POLICY,
];
