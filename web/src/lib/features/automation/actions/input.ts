// The control an action's value asks for (AUT-009): the kinds divide into a date, a moment, a
// number and a text — for the entity kinds the text is a name or an ID, which the rule's script
// reads. The server checks the shape of what was typed again.
import type { CommandProblem } from '#lib/api/schema.gen.ts';

export interface Control {
  type: string;
  /** The keyboard of phones; the value stays a string, as the text field binds it. */
  inputmode?: 'decimal';
}

const CONTROLS: Record<string, Control> = {
  integer: { type: 'text', inputmode: 'decimal' },
  float: { type: 'text', inputmode: 'decimal' },
  date: { type: 'date' },
  'date-time': { type: 'datetime-local' },
};

// issue, project, user, group, tag, enum-value, field-value, version, state.
const ENTITIES = new Set([
  'issue',
  'project',
  'user',
  'group',
  'tag',
  'enum-value',
  'field-value',
  'version',
  'state',
]);

export function controlOf(kind: string): Control {
  return CONTROLS[kind] ?? { type: 'text' };
}

export function namesEntity(kind: string): boolean {
  return ENTITIES.has(kind);
}

/** The problem that says the line's action lacks its value; it carries the kind and the label. */
export function asksValue(problem: CommandProblem): boolean {
  return problem.code === 'cmd_value_expected' && typeof problem.params.kind === 'string';
}
