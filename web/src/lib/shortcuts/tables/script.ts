// The bindings of the script editor (UI-024, step 2.3d-3): the automation page's code editor
// focused. Save and rename are the page's; undo and redo are the editor's history. Completion
// (`Ctrl/⌘+Space`) stays the editor's own key, as the Markdown editor's link key does.
import type { Binding } from '../kinds.ts';

export const scriptTable: readonly Binding[] = [
  { id: 'script.save', contexts: ['script'], combo: { code: 'KeyS', modifiers: ['primary'] } },
  { id: 'script.rename', contexts: ['script'], combo: { code: 'F2' } },
  { id: 'script.undo', contexts: ['script'], combo: { code: 'KeyZ', modifiers: ['primary'] } },
  {
    id: 'script.redo',
    contexts: ['script'],
    combo: { code: 'KeyZ', modifiers: ['primary'], shift: true },
  },
];
