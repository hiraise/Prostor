// The state and the calls of the script editor (AUT-112) and of the console (AUT-115): a
// module as the editor holds it against what the server has, the save (a rename is two
// calls), the delete, the log pages and their clearing. The API answers every change with the
// set as it stands; the editor's page keeps that, as the admin list does.
import { api } from '#lib/api/client.ts';
import type {
  ModuleKind,
  RuleLogView,
  RuleModuleView,
  RuleProblem,
  RuleSetView,
  UserRef,
} from '#lib/api/schema.gen.ts';

import { freshName, template } from './templates.ts';

/** One module as the editor holds it: what the server has, and what the person typed. */
export interface Draft {
  kind: ModuleKind;
  /** The name to save under; it changes as the person renames. */
  name: string;
  /** The name the server knows the module by; empty for a module not saved yet. */
  stored: string;
  /** The text the server has; empty for a module not saved yet. */
  text: string;
  /** What the editor shows. */
  draft: string;
  /** The last compile's problems (AUT-014): of the saved text until the next save. */
  problems: RuleProblem[];
  updated_at: string;
  updated_by: UserRef | null;
}

export function fetchRuleSet(id: number): Promise<RuleSetView> {
  return api.get('/rule-sets/{id}', { path: { id } });
}

export function draftOf(module: RuleModuleView): Draft {
  return {
    kind: module.kind,
    name: module.name,
    stored: module.name,
    text: module.text,
    draft: module.text,
    problems: module.problems ?? [],
    updated_at: module.updated_at,
    updated_by: module.updated_by,
  };
}

/** A module not saved yet: the template of its kind, under a name the set does not use. */
export function freshDraft(kind: ModuleKind, modules: readonly RuleModuleView[]): Draft {
  return {
    kind,
    name: freshName(
      kind,
      modules.map((module) => module.name),
    ),
    stored: '',
    text: '',
    draft: template(kind),
    problems: [],
    updated_at: '',
    updated_by: null,
  };
}

/** Whether the module differs from what the server has. */
export function isDirty(draft: Draft): boolean {
  return draft.stored === '' || draft.draft !== draft.text || draft.name !== draft.stored;
}

/** A module name as the server takes it (`machine_name`). */
export const NAME = /^[a-z0-9](?:[a-z0-9.-]*[a-z0-9])?$/;

/**
 * Saves the module; the answer is the set with the compile's problems (AUT-014). A rename
 * saves under the new name and then removes the old one — the set is read again, since the
 * removal answers nothing.
 */
export async function saveModule(set: number, draft: Draft): Promise<RuleSetView> {
  const view = await api.put('/rule-sets/{id}/modules/{name}', {
    path: { id: set, name: draft.name },
    body: { kind: draft.kind, text: draft.draft },
  });
  if (draft.stored !== '' && draft.stored !== draft.name) {
    await api.delete('/rule-sets/{id}/modules/{name}', {
      path: { id: set, name: draft.stored },
    });
    return api.get('/rule-sets/{id}', { path: { id: set } });
  }
  return view;
}

export async function deleteModule(set: number, name: string): Promise<RuleSetView> {
  await api.delete('/rule-sets/{id}/modules/{name}', { path: { id: set, name } });
  return api.get('/rule-sets/{id}', { path: { id: set } });
}

/** A new set: its rules come in the editor. */
export function createSet(machine_name: string, title: string): Promise<RuleSetView> {
  return api.post('/rule-sets', { body: { machine_name, title } });
}

/** The levels of the rule log. */
export type Level = 'error' | 'warn' | 'info';
export const LEVELS: readonly Level[] = ['error', 'warn', 'info'];

/** A page of the set's log (AUT-115): one rule's and one level's lines when asked. */
export function fetchLog(
  set: number,
  module: string | null,
  level: Level | null,
  cursor: number | null,
): Promise<RuleLogView> {
  return api.get('/rule-sets/{id}/log', {
    path: { id: set },
    query: {
      module: module ?? undefined,
      level: level ?? undefined,
      cursor: cursor ?? undefined,
    },
  });
}

/** Empties the set's log; the edit right of the set. */
export async function clearLog(set: number): Promise<void> {
  await api.delete('/rule-sets/{id}/log', { path: { id: set } });
}
