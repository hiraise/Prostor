// The per-kind templates of the script editor (AUT-112): what a new module starts as — one
// rule of its kind over issues, or a helper. The script API's own reference comes with P3
// (AUT-113, AUT-114); a template only has to compile and run.
import type { ModuleKind } from '#lib/api/schema.gen.ts';

/** The kinds a new module takes, in the order the editor lists them. */
export const TEMPLATE_KINDS: readonly ModuleKind[] = [
  'on-change',
  'on-schedule',
  'action',
  'state-machine',
  'helper',
];

const TEMPLATES: Record<ModuleKind, string> = {
  'on-change': `import { onChange } from 'prostor';

export default onChange({
  title: 'Note the change',
  run(ctx) {
    console.log('changed', ctx.issue.summary);
  },
});
`,
  'on-schedule': `import { onSchedule } from 'prostor';

export default onSchedule({
  title: 'Daily sweep',
  schedule: { cron: '0 0 9 ? * *' },
  query(ctx) {
    return ctx.project.name;
  },
  run(ctx) {
    console.log('swept', ctx.issue.summary);
  },
});
`,
  action: `import { action } from 'prostor';

export default action({
  title: 'Note it',
  command: 'note-it',
  input: { type: 'string', label: 'The note' },
  run(ctx) {
    ctx.issue.summary = ctx.issue.summary + ' ' + ctx.input;
  },
});
`,
  'state-machine': `import { stateMachine } from 'prostor';

export default stateMachine({
  title: 'Stages',
  field: 'Stage',
  states: [
    { name: 'Draft', initial: true },
    { name: 'Done', terminal: true },
  ],
  transitions: [{ name: 'approve', from: 'Draft', to: 'Done' }],
});
`,
  helper: `export function mark(text) {
  return text + ' [helped]';
}
`,
};

/** The first text of a module of `kind`. */
export function template(kind: ModuleKind): string {
  return TEMPLATES[kind];
}

/** A name of the kind that none of `taken` holds: the kind, then `-2`, `-3`… */
export function freshName(kind: ModuleKind, taken: readonly string[]): string {
  let name: string = kind;
  for (let n = 2; taken.includes(name); n += 1) name = `${kind}-${String(n)}`;
  return name;
}
