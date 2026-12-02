// Texts of the project's rules tab: the built-in rules (AUT-023) and the rule sets attached to
// the project (AUT-025, AUT-026). The wording a rule set shares with the administration list
// stays there and is imported. Voice and glossary: docs/design.md §12.
import { msg } from '#lib/i18n/message.ts';

export const title = msg({ en: 'Rules', ru: 'Правила' });
export const builtinTitle = msg({ en: 'Built-in rules', ru: 'Встроенные правила' });
export const lead = msg({
  en: 'The project’s built-in rules. A rule runs inside the action that triggers it.',
  ru: 'Встроенные правила проекта. Правило срабатывает внутри действия, которое его запускает.',
});
/** The gray note of a rule the project cannot run yet. */
export const needSetup = msg({ en: 'Needs setup:', ru: 'Нужна настройка:' });
/** A field the project has not attached. */
export const needField = msg<{ name: string }>({
  en: ({ name }) => `missing the field “${name}”`,
  ru: ({ name }) => `не хватает поля «${name}»`,
});
/** A value the field’s set lacks; `value` is null when any value does. */
export const needValue = msg<{ field: string; value: string | null }>({
  en: ({ field, value }) =>
    value === null
      ? `the set of “${field}” lacks values`
      : `the set of “${field}” lacks the value “${value}”`,
  ru: ({ field, value }) =>
    value === null
      ? `набору поля «${field}» не хватает значений`
      : `набору поля «${field}» не хватает значения «${value}»`,
});
export const openFields = msg({ en: 'Open “Fields”', ru: 'Открыть «Поля»' });
/** Someone else changed the settings between the load and the toggle. */
export const changedRetry = msg({
  en: 'The settings changed, try again',
  ru: 'Настройки изменились, повторите',
});
/** The tooltip of a switch the person has no right to move. */
export const noRights = msg({
  en: 'You cannot change this project’s settings',
  ru: 'Нет права менять настройки этого проекта',
});

// The rule sets of the project (AUT-025).
export const setsTitle = msg({ en: 'Rule sets', ru: 'Наборы правил' });
export const setsLead = msg({
  en: 'Ready-made rules for the project. A rule starts working here as soon as its rule set is attached.',
  ru: 'Готовые правила для проекта. Правило начинает действовать, как только набор подключён.',
});
export const attachSet = msg({ en: 'Attach rule set', ru: 'Подключить набор' });
export const chooseSets = msg({ en: 'Rule sets to attach', ru: 'Наборы для подключения' });
export const findSet = msg({ en: 'Find a rule set', ru: 'Найти набор правил' });
/** Why a set of the list cannot be attached: it holds no rule that compiles (AUT-001, AUT-014). */
export const cannotAttach = msg({
  en: 'The rule set has no rule that compiles yet',
  ru: 'В наборе пока нет правила, которое компилируется',
});
export const noSets = msg({ en: 'No rule set is attached', ru: 'Ни один набор не подключён' });
export const noSetsText = msg({
  en: 'Attach a ready rule set, or upload a package: it is attached at once.',
  ru: 'Подключите готовый набор или загрузите пакет — он подключится сразу.',
});
export const detachSets = msg({ en: 'Detach', ru: 'Отключить' });
/** The list of the attached sets, for assistive technology. */
export const attachedSets = msg({ en: 'Attached rule sets', ru: 'Подключённые наборы правил' });
export const rulesCount = msg<{ count: string }>({
  en: ({ count }) => `Rules: ${count}`,
  ru: ({ count }) => `Правил: ${count}`,
});
export const attachedMany = msg<{ count: string }>({
  en: ({ count }) => `Rule sets attached: ${count}`,
  ru: ({ count }) => `Подключено наборов: ${count}`,
});
export const detachedMany = msg<{ count: string }>({
  en: ({ count }) => `Rule sets detached: ${count}`,
  ru: ({ count }) => `Отключено наборов: ${count}`,
});
export const importedAttached = msg<{ name: string }>({
  en: ({ name }) => `Rule set “${name}” is uploaded and attached`,
  ru: ({ name }) => `Набор «${name}» загружен и подключён`,
});

// The rules of one set in this project.
export const projectOnly = msg({
  en: 'The switches change the rules in this project only. Other projects keep their own.',
  ru: 'Переключатели меняют правила только в этом проекте. В остальных проектах всё остаётся как было.',
});
export const onChangeOrder = msg({
  en: 'On change: the rules run in this order',
  ru: 'При изменении: правила срабатывают в этом порядке',
});
export const otherRules = msg({ en: 'Other rules', ru: 'Остальные правила' });
export const toTop = msg<{ name: string }>({
  en: ({ name }) => `Move ${name} to the top`,
  ru: ({ name }) => `Переместить ${name} в начало`,
});
export const toBottom = msg<{ name: string }>({
  en: ({ name }) => `Move ${name} to the bottom`,
  ru: ({ name }) => `Переместить ${name} в конец`,
});
export const orderSaved = msg({ en: 'The order is saved', ru: 'Порядок сохранён' });
export const ruleOn = msg({
  en: 'The rule is on in this project',
  ru: 'Правило включено в этом проекте',
});
export const ruleOff = msg({
  en: 'The rule is off in this project',
  ru: 'Правило выключено в этом проекте',
});
