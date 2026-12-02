// Texts of the script editor and the rule console (AUT-112, AUT-115).
import { msg } from '#lib/i18n/message.ts';

export const texts = {
  title: msg({ en: 'Script editor', ru: 'Редактор скриптов' }),
  sets: msg({ en: 'Rule sets', ru: 'Наборы правил' }),
  modules: msg({ en: 'Modules', ru: 'Модули' }),
  back: msg({ en: 'All rule sets', ru: 'Все наборы правил' }),
  addModule: msg({ en: 'Add a module', ru: 'Добавить модуль' }),
  pickModule: msg({ en: 'Pick a module', ru: 'Выберите модуль' }),
  pickModuleText: msg({
    en: 'Open a module on the left, or add one: it starts from a template of its kind.',
    ru: 'Откройте модуль слева или добавьте новый: он начнётся с шаблона своего вида.',
  }),
  name: msg({ en: 'Module name', ru: 'Имя модуля' }),
  newName: msg({ en: 'New name', ru: 'Новое имя' }),
  nameHint: msg({
    en: 'Small Latin letters, digits, dots and hyphens; a letter or a digit first and last.',
    ru: 'Строчные латинские буквы, цифры, точки и дефисы; первой и последней — буква или цифра.',
  }),
  badName: msg({
    en: 'The name has small Latin letters, digits, dots and hyphens only, and starts and ends with a letter or a digit.',
    ru: 'В имени могут быть только строчные латинские буквы, цифры, точки и дефисы; оно начинается и заканчивается буквой или цифрой.',
  }),
  nameTaken: msg({
    en: 'The set already has a module with this name.',
    ru: 'В наборе уже есть модуль с таким именем.',
  }),
  rename: msg({ en: 'Rename', ru: 'Переименовать' }),
  delete: msg({ en: 'Delete', ru: 'Удалить' }),
  deleteTitle: msg({ en: 'Delete the module?', ru: 'Удалить модуль?' }),
  deleteText: msg<{ name: string }>({
    en: ({ name }) => `“${name}” goes from every project that has the set. This cannot be undone.`,
    ru: ({ name }) =>
      `Модуль «${name}» исчезнет во всех проектах, где подключён набор. Отменить это нельзя.`,
  }),
  save: msg({ en: 'Save', ru: 'Сохранить' }),
  saved: msg({ en: 'Saved', ru: 'Сохранено' }),
  cancel: msg({ en: 'Discard changes', ru: 'Отменить изменения' }),
  unsaved: msg({ en: 'Unsaved changes', ru: 'Есть несохранённые изменения' }),
  readonly: msg({
    en: 'Read only: this set can be read here, but changing it takes the automation right in every project it is attached to.',
    ru: 'Только чтение: этот набор можно читать, но для изменений нужно право на автоматизацию во всех проектах, где он подключён.',
  }),
  lastModifiedBy: msg({ en: 'Last modified by', ru: 'Последнее изменение:' }),
  notSaved: msg({ en: 'Not saved yet', ru: 'Ещё не сохранён' }),
  undo: msg({ en: 'Undo', ru: 'Отменить' }),
  redo: msg({ en: 'Redo', ru: 'Повторить' }),
  problems: msg({ en: 'Problems', ru: 'Проблемы' }),
  noProblems: msg({ en: 'None: the module compiles.', ru: 'Нет: модуль компилируется.' }),
  line: msg<{ line: number }>({
    en: ({ line }) => `Line ${String(line)}`,
    ru: ({ line }) => `Строка ${String(line)}`,
  }),
  discardTitle: msg({ en: 'Discard the changes?', ru: 'Отменить изменения?' }),
  discardText: msg<{ name: string }>({
    en: ({ name }) => `“${name}” differs from what is saved. The changes are lost if you go on.`,
    ru: ({ name }) =>
      `Модуль «${name}» отличается от сохранённого. Если продолжить, изменения пропадут.`,
  }),
  discard: msg({ en: 'Discard', ru: 'Отменить изменения' }),
  keep: msg({ en: 'Keep editing', ru: 'Продолжить редактирование' }),
  script: msg({ en: 'The script of the module', ru: 'Скрипт модуля' }),

  // The console (AUT-115).
  console: msg({ en: 'Console', ru: 'Консоль' }),
  levels: msg({ en: 'Log level', ru: 'Уровень журнала' }),
  allLevels: msg({ en: 'All', ru: 'Все' }),
  error: msg({ en: 'Errors', ru: 'Ошибки' }),
  warn: msg({ en: 'Warnings', ru: 'Предупреждения' }),
  info: msg({ en: 'Info', ru: 'Сведения' }),
  lines: msg({ en: 'Log lines', ru: 'Строки журнала' }),
  loading: msg({ en: 'Loading…', ru: 'Загрузка…' }),
  noLines: msg({
    en: 'Nothing in the log yet: it fills as the rules run and print.',
    ru: 'В журнале пока пусто: он заполняется, когда правила срабатывают и печатают.',
  }),
  more: msg({ en: 'Show older lines', ru: 'Показать старые строки' }),
  refresh: msg({ en: 'Refresh', ru: 'Обновить' }),
  download: msg({ en: 'Download the log', ru: 'Скачать журнал' }),
  clear: msg({ en: 'Clear the log', ru: 'Очистить журнал' }),
  clearTitle: msg({ en: 'Clear the log?', ru: 'Очистить журнал?' }),
  clearText: msg({
    en: 'Every line of every rule of the set is deleted. This cannot be undone.',
    ru: 'Будут удалены строки всех правил набора. Отменить это нельзя.',
  }),
};
