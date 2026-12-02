// The action rules of the project on the issue page (AUT-007–AUT-009, plan 2.3 §8.3): the «Ещё»
// menu of the issue and the menus of its comments and attachments list what the server offers
// for the issue — the rules whose guard answers true, nothing without the right to change it.
// An item that asks for a value opens the input dialog first. The run is the caller's own act:
// the answer says whether it ran and what the rules said.
import { api } from '#lib/api/client.ts';
import type { ActionItem, ActionTarget, Issue } from '#lib/api/schema.gen.ts';
import { showRuleMessages } from '#lib/ui/rule-messages.ts';
import { showError, toasts } from '#lib/ui/toast.svelte.ts';
import { SvelteMap, SvelteSet } from 'svelte/reactivity';

import * as m from './messages.ts';

/** An action waiting for its value (AUT-009): the state of the input dialog. */
export interface AskedAction {
  issue: number;
  target: ActionTarget;
  item: ActionItem;
}

const listed = new SvelteMap<number, ActionItem[]>();
const asking = new SvelteSet<number>();
let asked = $state<AskedAction | null>(null);

/** Asks for the issue's actions while its menu is only approached (focus, hover, press): the
 * group is there by the time the menu opens. Nothing without the right to change the issue —
 * the server answers empty there. */
export function askActions(issue: Issue): void {
  const id = issue.id;
  if (!issue.can.update || listed.has(id) || asking.has(id)) return;
  void load(id);
}

/** The actions known for the issue — the menus' group; empty until they arrive. */
export function actionsOf(issue: Pick<Issue, 'id'>): ActionItem[] {
  return listed.get(issue.id) ?? [];
}

async function load(id: number): Promise<void> {
  asking.add(id);
  try {
    const answer = await api.get('/issues/{id}/actions', { path: { id } });
    listed.set(id, answer.items);
  } catch {
    // No group this time; the next approach asks again.
  } finally {
    asking.delete(id);
  }
}

/** Drops what is known for the issue: its page is left, or a run may have moved a guard. */
export function forgetActions(id: number): void {
  listed.delete(id);
}

/** The action the input dialog asks the value of; `null` when the dialog is closed. */
export function askedAction(): AskedAction | null {
  return asked;
}

/** Runs the action at once, or opens the dialog that asks for its value first (AUT-009). */
export function startAction(issue: number, target: ActionTarget, item: ActionItem): void {
  if (item.input !== null) asked = { issue, target, item };
  else {
    runAction(issue, target, item).catch((error: unknown) => showError(error));
  }
}

export function cancelAction(): void {
  asked = null;
}

/** The typed text as the action gets it: a number where the kind asks for one, the text
 * otherwise — for the entity kinds a name or an ID, which the rule's script reads. */
export function valueOf(kind: string, text: string): unknown {
  const trimmed = text.trim();
  if (kind === 'integer' || kind === 'float') {
    const number = Number(trimmed);
    if (trimmed !== '' && Number.isFinite(number)) return number;
  }
  return text;
}

/** Runs the action over the entity as the signed-in person; rejects with the server's refusal.
 * The issue's actions are forgotten: a guard may answer differently now. */
export async function runAction(
  issue: number,
  target: ActionTarget,
  item: Pick<ActionItem, 'word' | 'title'>,
  input?: unknown,
): Promise<void> {
  const answer = await api.post('/issues/{id}/actions', {
    path: { id: issue },
    body: { word: item.word, target, ...(input === undefined ? {} : { input }) },
  });
  forgetActions(issue);
  showRuleMessages(answer.messages);
  toasts.show({
    tone: answer.applied ? 'success' : 'info',
    message: answer.applied ? m.ran({ title: item.title }) : m.notApplied({ title: item.title }),
  });
}
