// Texts of the rule set screens: the administration list (AUT-024), the details panel with its
// projects and rules (AUT-018–AUT-021), the packages (AUT-030). The needs-setup wording serves
// the project «Правила» tab of part 2.3d-2 as well. Voice: docs/design.md §12.
import { msg } from '#lib/i18n/message.ts';

// The list.
export const automation = msg({ en: 'Automation', ru: 'Автоматизация' });
export const intro = msg({
  en: 'Rule sets bring ready-made rules to projects. Attach a set to a project, and its rules start working there.',
  ru: 'Наборы правил — готовые правила для проектов. Подключите набор к проекту, и его правила начнут действовать.',
});
export const findSets = msg({ en: 'Find rule sets', ru: 'Найти наборы правил' });
export const showKind = msg({ en: 'Show', ru: 'Показать' });
export const kindAll = msg({ en: 'All', ru: 'Все' });
export const kindSystem = msg({ en: 'System', ru: 'Системные' });
export const kindCustom = msg({ en: 'User-created', ru: 'Пользовательские' });
export const setList = msg({ en: 'Rule sets', ru: 'Наборы правил' });
export const noSetsFound = msg({ en: 'No rule sets found', ru: 'Наборы правил не найдены' });
export const noSetsFoundText = msg({
  en: 'Change the search, or upload a package.',
  ru: 'Измените поиск или загрузите пакет.',
});
export const systemBadge = msg({ en: 'System', ru: 'Системный' });
export const modifiedBadge = msg({ en: 'Modified', ru: 'Изменён' });
export const autoAttachBadge = msg({
  en: 'Added to new projects',
  ru: 'Добавляется в новые проекты',
});
export const needsBadge = msg({ en: 'Needs setup', ru: 'Нужна настройка' });
export const projectsCount = msg<{ count: string }>({
  en: ({ count }) => `Projects: ${count}`,
  ru: ({ count }) => `Проектов: ${count}`,
});
export const noProjects = msg({ en: 'Not attached to a project', ru: 'Ни в одном проекте' });
export const lastUpdated = msg({ en: 'Updated', ru: 'Изменён' });
export const selection = msg({ en: 'Selected rule sets', ru: 'Выбранные наборы правил' });
export const selectSet = msg<{ name: string }>({
  en: ({ name }) => `Select ${name}`,
  ru: ({ name }) => `Выбрать ${name}`,
});
export const selectedCount = msg<{ count: string }>({
  en: ({ count }) => `Selected: ${count}`,
  ru: ({ count }) => `Выбрано: ${count}`,
});
export const clearSelection = msg({ en: 'Clear selection', ru: 'Снять выбор' });
export const download = msg({ en: 'Download', ru: 'Скачать' });
export const downloadedOne = msg({ en: 'The rule set is downloaded', ru: 'Набор скачан' });
export const downloadedMany = msg<{ count: string }>({
  en: ({ count }) => `Rule sets downloaded: ${count}`,
  ru: ({ count }) => `Скачано наборов: ${count}`,
});
export const uploadPackage = msg({ en: 'Upload package', ru: 'Загрузить пакет' });
export const imported = msg<{ name: string }>({
  en: ({ name }) => `Rule set “${name}” is uploaded`,
  ru: ({ name }) => `Набор «${name}» загружен`,
});
export const open = msg({ en: 'Open', ru: 'Открыть' });

// Needs setup (AUT-018): what a rule lacks in a project.
export const needField = msg<{ name: string }>({
  en: ({ name }) => `Field “${name}”`,
  ru: ({ name }) => `Поле «${name}»`,
});
export const needValue = msg<{ name: string; field: string }>({
  en: ({ name, field }) => `Value “${name}” in the field “${field}”`,
  ru: ({ name, field }) => `Значение «${name}» в поле «${field}»`,
});
export const needUser = msg<{ name: string }>({
  en: ({ name }) => `User ${name}`,
  ru: ({ name }) => `Пользователь ${name}`,
});
export const needGroup = msg<{ name: string }>({
  en: ({ name }) => `Group “${name}”`,
  ru: ({ name }) => `Группа «${name}»`,
});
export const needProject = msg<{ name: string }>({
  en: ({ name }) => `Project “${name}”`,
  ru: ({ name }) => `Проект «${name}»`,
});
export const needIssue = msg<{ id: string }>({
  en: ({ id }) => `Issue #${id}`,
  ru: ({ id }) => `Задача #${id}`,
});
export const needTag = msg<{ name: string }>({
  en: ({ name }) => `Tag “${name}”`,
  ru: ({ name }) => `Тег «${name}»`,
});
export const needSearch = msg<{ name: string }>({
  en: ({ name }) => `Saved search “${name}”`,
  ru: ({ name }) => `Сохранённый поиск «${name}»`,
});
export const needLink = msg<{ name: string }>({
  en: ({ name }) => `Link type “${name}”`,
  ru: ({ name }) => `Тип связи «${name}»`,
});
export const needDirectedLink = msg<{ from: string; to: string }>({
  en: ({ from, to }) => `Link type “${from}” → “${to}”`,
  ru: ({ from, to }) => `Тип связи «${from}» → «${to}»`,
});
export const needTimeTracking = msg({
  en: 'Turn on time tracking in the project',
  ru: 'Включите учёт времени в проекте',
});
export const lacksIn = msg<{ changes: string }>({
  en: ({ changes }) => `Needs setup: ${changes}`,
  ru: ({ changes }) => `Нужна настройка: ${changes}`,
});

// The details panel.
export const panelTabs = msg({ en: 'Rule set pages', ru: 'Разделы набора' });
export const projectsTab = msg({ en: 'Projects', ru: 'Проекты' });
export const rulesTab = msg({ en: 'Rules', ru: 'Правила' });
export const machineName = msg<{ name: string }>({
  en: ({ name }) => `Machine name: ${name}`,
  ru: ({ name }) => `Техническое имя: ${name}`,
});
export const autoAttachLabel = msg({
  en: 'Add to every new project',
  ru: 'Добавлять в каждый новый проект',
});
export const autoAttachHint = msg({
  en: 'Changing this takes the system administrator right.',
  ru: 'Изменение требует права системного администратора.',
});
export const autoAttachOn = msg({
  en: 'The rule set will be added to new projects',
  ru: 'Набор будет добавляться в новые проекты',
});
export const autoAttachOff = msg({
  en: 'The rule set will not be added to new projects',
  ru: 'Набор не будет добавляться в новые проекты',
});
export const attachedProjects = msg({ en: 'Attached projects', ru: 'Подключённые проекты' });
export const noAttachedProjects = msg({
  en: 'The rule set is attached to no project, so its rules run nowhere.',
  ru: 'Набор не подключён ни к одному проекту — его правила нигде не действуют.',
});
export const attachProjects = msg({ en: 'Attach projects', ru: 'Подключить проекты' });
export const findProject = msg({ en: 'Find a project', ru: 'Найти проект' });
export const chooseProjects = msg({ en: 'Projects to attach', ru: 'Проекты для подключения' });
export const attach = msg({ en: 'Attach', ru: 'Подключить' });
export const detach = msg({ en: 'Detach', ru: 'Отключить' });
export const detachFrom = msg<{ name: string }>({
  en: ({ name }) => `Detach from ${name}`,
  ru: ({ name }) => `Отключить от проекта ${name}`,
});
export const archivedBadge = msg({ en: 'Archived', ru: 'В архиве' });
export const attachedStatus = msg({ en: 'The rule set is attached', ru: 'Набор подключён' });
export const detachedStatus = msg({ en: 'The rule set is detached', ru: 'Набор отключён' });
export const fixAll = msg({ en: 'Fix everything', ru: 'Исправить всё' });
export const fixIn = msg({ en: 'Fix', ru: 'Исправить' });

// The rules page of the panel.
export const ruleList = msg({ en: 'Rules of the rule set', ru: 'Правила набора' });
export const noRules = msg({
  en: 'The rule set has no rules yet.',
  ru: 'В наборе пока нет правил.',
});
export const kindOnChange = msg({ en: 'On change', ru: 'При изменении' });
export const kindOnSchedule = msg({ en: 'On schedule', ru: 'По расписанию' });
export const kindAction = msg({ en: 'Action', ru: 'Действие' });
export const kindStateMachine = msg({ en: 'State machine', ru: 'Автомат состояний' });
export const kindHelper = msg({ en: 'Helper module', ru: 'Вспомогательный модуль' });
export const overridden = msg({ en: 'Text changed', ru: 'Текст изменён' });
export const notCompiled = msg({
  en: 'The rule does not compile and does not run',
  ru: 'Правило не компилируется и не действует',
});
export const line = msg({ en: 'Line', ru: 'Строка' });
export const worksIn = msg({
  en: 'Runs in every attached project',
  ru: 'Действует во всех подключённых проектах',
});

// The auto-fix dialog (AUT-019).
export const fixTitle = msg({ en: 'Set up the rule set', ru: 'Настроить набор правил' });
export const fixDescription = msg({
  en: 'Create what the rules lack in the projects. People, issues, tags and saved searches are added by hand.',
  ru: 'Создайте в проектах то, чего не хватает правилам. Людей, задачи, теги и сохранённые поиски добавляют вручную.',
});
export const createFixes = msg({ en: 'Create', ru: 'Создать' });
export const noRightToFix = msg({
  en: 'You have no right to change this project',
  ru: 'Нет права изменять этот проект',
});
export const manualLeft = msg<{ changes: string }>({
  en: ({ changes }) => `To add by hand: ${changes}`,
  ru: ({ changes }) => `Добавить вручную: ${changes}`,
});
export const fixedStatus = msg({ en: 'Setup created', ru: 'Настройка создана' });
export const nothingToCreate = msg({ en: 'Nothing to create here', ru: 'Здесь нечего создавать' });

// The script editor (AUT-112): what the list opens it with, and a new set.
export const openEditor = msg({ en: 'Open in the editor', ru: 'Открыть в редакторе' });
export const createSet = msg({ en: 'Create a set', ru: 'Создать набор' });
export const createSetText = msg({
  en: 'A set starts empty: its rules come in the script editor.',
  ru: 'Набор начинается пустым: его правила появляются в редакторе скриптов.',
});
export const createSetName = msg({ en: 'Name', ru: 'Имя' });
export const setNameHint = msg({
  en: 'Small Latin letters, digits, dots and hyphens; a letter or a digit first and last.',
  ru: 'Строчные латинские буквы, цифры, точки и дефисы; первой и последней — буква или цифра.',
});
export const createSetTitle = msg({ en: 'Title', ru: 'Название' });
export const createSetCancel = msg({ en: 'Cancel', ru: 'Отмена' });

// The restore of built-in sets (AUT-029, 2.3e-3)
export const restore = msg({ en: 'Restore', ru: 'Восстановить' });
export const restoreSelected = msg({ en: 'Restore selected', ru: 'Восстановить выбранные' });
export const restoreAll = msg({
  en: 'Restore all modified',
  ru: 'Восстановить все изменённые',
});
export const restoreTitle = msg({
  en: 'Restore built-in rule sets',
  ru: 'Восстановить встроенные наборы',
});
export const restoreText = msg({
  en: 'These sets go back to their shipped definitions; custom changes are lost.',
  ru: 'Эти наборы вернутся к исходному виду; свои изменения будут потеряны.',
});
export const restoreToast = msg({
  en: 'The rule set is as shipped again',
  ru: 'Набор снова как из коробки',
});
export const restoreToastMany = msg<{ count: string }>({
  en: ({ count }) => `${count} rule sets are as shipped again`,
  ru: ({ count }) => `Наборов снова как из коробки: ${count}`,
});
export const copyHint = msg({
  en: 'An upgrade rewrites a built-in set only while it stays unmodified — working in a copy keeps your changes.',
  ru: 'Обновление переписывает встроенный набор, только пока он не изменён, — свои правки удобнее держать в копии.',
});
export const copySet = msg({ en: 'Copy under a new name', ru: 'Скопировать под новым именем' });
export const copiedToast = msg<{ name: string }>({
  en: ({ name }) => `The copy is created: ${name}`,
  ru: ({ name }) => `Копия создана: ${name}`,
});
