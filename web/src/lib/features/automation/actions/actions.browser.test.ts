// The action surfaces of the issue page (AUT-007–AUT-009), on a desktop and on a phone: the
// «Ещё» menu lists the project's actions under their group and runs one over the issue; an action
// that asks for a value shows an ellipsis and opens the dialog, which sends what was typed and
// stays open on a refusal; the menus of a comment and of a file name their entity in the run.
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';

import type { ActionItem, Attachment, Issue } from '#lib/api/schema.gen.ts';
import { BASE_LOCALE, setLocale } from '#lib/i18n/locale.svelte.ts';
import { toasts } from '#lib/ui/toast.svelte.ts';

import { expectAccessible } from '../../../../test/a11y.ts';
import { fakeApi, failure, type FakeRequest, type FakeRoute } from '../../../../test/fake-api.ts';
import CommentCard from '../../issues/comments/CommentCard.svelte';
import AttachmentMenu from '../../issues/files/AttachmentMenu.svelte';
import IssueActions from '../../issues/page/IssueActions.svelte';
import { comment, issue } from '../../issues/test-data.ts';
import ActionInputDialog from './ActionInputDialog.svelte';

const TARGET: Issue = issue();
const LISTED = `/issues/${String(TARGET.id)}/actions`;
const ESCALATE: ActionItem = { word: 'escalate', title: 'Escalate', input: null };
const SNOOZE: ActionItem = {
  word: 'snooze',
  title: 'Snooze',
  input: { kind: 'integer', label: 'Days' },
};
const LIST: FakeRoute = { body: { items: [ESCALATE, SNOOZE] } };
const FILE = { id: 41, version: 1, name: 'shot.png', can: {} } as unknown as Attachment;

/** The stand-in server: the issue's actions, and what a run answers. */
function standin(run: FakeRoute): FakeRequest[] {
  return fakeApi({ [`GET ${LISTED}`]: LIST, [`POST ${LISTED}`]: run });
}

function runOf(calls: FakeRequest[]): FakeRequest | undefined {
  return calls.find((call) => call.path === LISTED && call.method === 'POST');
}

/** The dialog's field and its «Run»; the dialog lives outside the rendered menus. */
function field(): HTMLInputElement {
  const found = document.querySelector<HTMLInputElement>('dialog[open] input');
  if (!found) throw new Error('the dialog has no field');
  return found;
}

function run(): HTMLButtonElement {
  const found = document.querySelector<HTMLButtonElement>('dialog[open] button[type="submit"]');
  if (!found) throw new Error('the dialog has no «Run»');
  return found;
}

/** Opens «Ещё», picks `Snooze…` and waits for its dialog. */
async function askSnooze(screen: Awaited<ReturnType<typeof render>>): Promise<void> {
  await userEvent.click(screen.getByRole('button', { name: 'More' }));
  await userEvent.click(screen.getByRole('menuitem', { name: 'Snooze…' }));
  await expect.poll(() => document.querySelector('dialog[open] input') !== null).toBe(true);
}

beforeAll(() => {
  setLocale(BASE_LOCALE);
});

afterEach(() => {
  vi.unstubAllGlobals();
  toasts.clear();
});

describe('AUT-007: the actions of the issue', () => {
  it('lists them under their group and runs one over the issue', async () => {
    const calls = standin({ body: { applied: true, messages: [] } });
    const screen = await render(IssueActions, {
      issue: TARGET,
      ondelete: () => undefined,
    });
    await render(ActionInputDialog);
    await userEvent.click(screen.getByRole('button', { name: 'More' }));
    const item = screen.getByRole('menuitem', { name: 'Escalate' });
    await expect.element(item).toBeVisible();
    await expect.element(screen.getByRole('group', { name: 'Automation' })).toBeVisible();
    await expectAccessible();

    await userEvent.click(item);
    expect(runOf(calls)?.body).toEqual({
      word: 'escalate',
      target: { kind: 'issue', id: TARGET.id },
    });
    await vi.waitFor(() => {
      expect(toasts.items.some((toast) => toast.message === '“Escalate” ran')).toBe(true);
    });
  });

  it('asks nothing without the right to change the issue', async () => {
    standin({ body: { applied: true, messages: [] } });
    const screen = await render(IssueActions, {
      issue: { ...TARGET, can: { ...TARGET.can, update: false } },
      ondelete: () => undefined,
    });
    await userEvent.click(screen.getByRole('button', { name: 'More' }));
    await expect.element(screen.getByRole('menuitem', { name: 'Copy link' })).toBeVisible();
    expect(document.querySelector('[role="group"]')).toBeNull();
  });
});

describe('AUT-009: the value an action asks for', () => {
  it('shows an ellipsis, asks in a dialog and sends the number that was typed', async () => {
    const calls = standin({ body: { applied: true, messages: [] } });
    const screen = await render(IssueActions, {
      issue: TARGET,
      ondelete: () => undefined,
    });
    await render(ActionInputDialog);
    await askSnooze(screen);
    await expect.element(field()).toBeVisible();
    await expect.element(run()).toBeDisabled();

    await userEvent.type(field(), '3');
    await expect.element(run()).toBeEnabled();
    await userEvent.click(run());
    expect(runOf(calls)?.body).toEqual({
      word: 'snooze',
      target: { kind: 'issue', id: TARGET.id },
      input: 3,
    });
    await expect.poll(() => document.querySelector('dialog[open]') === null).toBe(true);
  });

  it('keeps the dialog open when the server refuses the run', async () => {
    const calls = standin(failure(403, 'not_found'));
    const screen = await render(IssueActions, {
      issue: TARGET,
      ondelete: () => undefined,
    });
    await render(ActionInputDialog);
    await askSnooze(screen);
    await userEvent.type(field(), '3');
    await userEvent.click(run());
    await expect.poll(() => runOf(calls) !== undefined).toBe(true);
    await expect.element(run()).toBeEnabled();
    expect(document.querySelector('dialog[open]')).not.toBeNull();
  });
});

describe('AUT-008: comments and attachments', () => {
  it('runs the action over the comment', async () => {
    const calls = standin({ body: { applied: true, messages: [] } });
    const screen = await render(CommentCard, {
      comment: comment(5, 'Look at this'),
      changes: [],
      issue: TARGET,
    });
    await userEvent.click(screen.getByRole('button', { name: 'Comment actions' }));
    const item = screen.getByRole('menuitem', { name: 'Escalate' });
    await expect.element(item).toBeVisible();
    await userEvent.click(item);
    expect(runOf(calls)?.body).toEqual({
      word: 'escalate',
      target: { kind: 'comment', id: 5 },
    });
  });

  it('runs the action over the file', async () => {
    const calls = standin({ body: { applied: true, messages: [] } });
    const screen = await render(AttachmentMenu, {
      file: FILE,
      issue: TARGET,
      onaction: () => undefined,
    });
    await userEvent.click(screen.getByRole('button', { name: 'Actions with shot.png' }));
    const item = screen.getByRole('menuitem', { name: 'Escalate' });
    await expect.element(item).toBeVisible();
    await userEvent.click(item);
    expect(runOf(calls)?.body).toEqual({
      word: 'escalate',
      target: { kind: 'attachment', id: 41 },
    });
  });
});
