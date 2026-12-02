// Texts of the action surfaces on the issue page: the group of the «Ещё» menus (AUT-007) and the
// dialog that asks for an action's value (AUT-009).
import { msg } from '#lib/i18n/message.ts';

export const group = msg({ en: 'Automation', ru: 'Автоматизация' });
export const value = msg({ en: 'Value', ru: 'Значение' });
export const nameOrId = msg({ en: 'A name or an ID', ru: 'Имя или идентификатор' });
export const confirm = msg({ en: 'Run', ru: 'Выполнить' });
export const needed = msg({
  en: 'Enter the value the action asks for',
  ru: 'Введите значение, которое просит действие',
});
export const ran = msg<{ title: string }>({
  en: ({ title }) => `“${title}” ran`,
  ru: ({ title }) => `Действие «${title}» выполнено`,
});
export const notApplied = msg<{ title: string }>({
  en: ({ title }) => `“${title}” did not run: its condition is false`,
  ru: ({ title }) => `Действие «${title}» не выполнено: условие ложно`,
});
