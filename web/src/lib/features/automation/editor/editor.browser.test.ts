// The script editor and the rule console (AUT-112, AUT-115), on a desktop and on a phone: a
// module opens with its text and its compile problems, a typed change saves and takes the
// compile's answer, a module starts from the template of its kind, a set the caller may only
// read stays read-only, the registered keys act, and the console follows the rule and the
// level, refreshes, and clears after a question.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { userEvent } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';

import type {
  AccessMap,
  RuleLogEntry,
  RuleModuleView,
  RuleSetView,
  UserRef,
} from '#lib/api/schema.gen.ts';
import { BASE_LOCALE, setLocale } from '#lib/i18n/locale.svelte.ts';
import { createMatchState, match } from '#lib/shortcuts/match.ts';
import { tables } from '#lib/shortcuts/tables/index.ts';
import { setAccessForTests } from '#lib/session/index.ts';
import { toasts } from '#lib/ui/toast.svelte.ts';

import { expectAccessible, isPhone, smallTargets } from '../../../../test/a11y.ts';
import { fakeApi, type FakeRequest, type FakeRoute } from '../../../../test/fake-api.ts';
import EditorPage from './EditorPage.svelte';
import { template } from './templates.ts';

const ADMIN: AccessMap = {
  global: ['system.read'],
  projects: [],
  capabilities: [],
};

const TEXT = "import { onChange } from 'prostor';\n";
const EDITOR = 'The script of the module';

/** The author of every module in these fixtures. */
const AUTHOR: UserRef = {
  id: 4,
  username: 'greta',
  full_name: 'Greta Rulekeeper',
  avatar_color: 3,
  avatar_url: null,
  kind: 'person',
  pseudonym: null,
  disabled: false,
};

function module(extra: Partial<RuleModuleView> = {}): RuleModuleView {
  return {
    id: 1,
    name: 'note',
    kind: 'on-change',
    text: TEXT,
    overridden: false,
    problems: [],
    updated_at: '2026-11-20T09:00:00Z',
    updated_by: AUTHOR,
    ...extra,
  };
}

function set(extra: Partial<RuleSetView> = {}): RuleSetView {
  return {
    id: 7,
    machine_name: 'triage',
    title: 'Triage',
    built_in: false,
    modified: false,
    auto_attach: false,
    settings: [],
    modules: [module()],
    attached: [1],
    needs: [],
    can_update: true,
    created_at: '2026-11-01T09:00:00Z',
    updated_at: '2026-11-20T09:00:00Z',
    ...extra,
  };
}

const LINES: RuleLogEntry[] = [
  {
    id: 3,
    module: 'note',
    project: 1,
    level: 'error',
    message: 'ctx is not defined',
    created_at: '2026-11-23T10:02:00Z',
  },
  {
    id: 2,
    module: 'note',
    project: 1,
    level: 'warn',
    message: 'the query is slow',
    created_at: '2026-11-23T10:01:00Z',
  },
  {
    id: 1,
    module: 'other',
    project: 1,
    level: 'info',
    message: 'ran',
    created_at: '2026-11-23T10:00:00Z',
  },
];

/** The fake server: the one set, an empty log, and what a route adds. */
function standin(routes: Record<string, FakeRoute>): FakeRequest[] {
  return fakeApi({ 'GET /rule-sets/7/log': { body: { items: [], next_cursor: null } }, ...routes });
}

/** The log's lines as the server filters them. */
function logAnswer(request: FakeRequest, lines: readonly RuleLogEntry[]): { body: unknown } {
  const rule = request.query.get('module');
  const level = request.query.get('level');
  const items = lines.filter(
    (line) => (rule === null || line.module === rule) && (level === null || line.level === level),
  );
  return { body: { items, next_cursor: null } };
}

function one(calls: FakeRequest[], method: string, path: string): FakeRequest | undefined {
  return calls.find((call) => call.method === method && call.path === path);
}

/**
 * An element of the code editor by its CodeMirror class; the last one when `last`. Throws
 * until the editor is on the page, so it sits in a poll while the page is still loading.
 */
function part(cls: string, last = false): HTMLElement {
  const editor = document.querySelector<HTMLElement>('.cm-editor');
  const found = [...(editor?.querySelectorAll<HTMLElement>(cls) ?? [])];
  const node = last ? found[found.length - 1] : found[0];
  if (!node) throw new Error(`no ${cls} in the editor`);
  return node;
}

/** A key press on the element, as the shortcut tables read it: the physical key. */
function press(target: Element, code: string, init: KeyboardEventInit = {}): void {
  target.dispatchEvent(
    new KeyboardEvent('keydown', { code, key: code, bubbles: true, cancelable: true, ...init }),
  );
}

afterEach(() => {
  vi.unstubAllGlobals();
  setAccessForTests(null);
  setLocale(BASE_LOCALE);
  toasts.clear();
});

describe('AUT-112: the script editor', () => {
  it('opens a module with its text; a typed change saves, and the compile’s answer is listed', async () => {
    setAccessForTests(ADMIN);
    let current = set();
    const calls = standin({
      'PUT /rule-sets/7/modules/note': (request) => {
        const body = request.body as { kind: string; text: string };
        current = {
          ...current,
          modules: [
            module({
              text: body.text,
              problems: [{ line: 3, message: 'ctx is not defined' }],
            }),
          ],
        };
        return { body: current };
      },
    });
    const screen = await render(EditorPage, { set: current, sets: [current] });

    // The module is not open yet; its name and kind are in the list.
    await expect.element(screen.getByText('Pick a module')).toBeVisible();
    await screen.getByRole('button', { name: 'note On change' }).click();
    const editor = screen.getByRole('textbox', { name: EDITOR });
    await expect.element(editor).toBeVisible();
    await expect.element(screen.getByText('None: the module compiles.')).toBeVisible();
    await expect.element(screen.getByRole('button', { name: 'Save' })).toBeDisabled();

    // A new line at the end: the module has unsaved changes.
    await userEvent.click(part('.cm-line', true));
    await userEvent.keyboard('{End}{Enter}// typed');
    await expect.element(screen.getByText('Unsaved changes')).toBeVisible();
    await screen.getByRole('button', { name: 'Save' }).click();

    // The save sends the whole text; what the compile found is the problem list.
    expect(one(calls, 'PUT', '/rule-sets/7/modules/note')?.body).toEqual({
      kind: 'on-change',
      text: `${TEXT}\n// typed`,
    });
    const problem = screen.getByRole('button', { name: /ctx is not defined/ });
    await expect.element(problem).toBeVisible();
    await expect.element(screen.getByText('Unsaved changes')).not.toBeInTheDocument();
    await expect.element(screen.getByText('Last modified by')).toBeVisible();

    // The problem's line is where the cursor goes.
    await problem.click();
    await expect.poll(() => part('.cm-activeLine').textContent).toContain('// typed');

    // The editor's undo takes the line away again; Discard brings the saved text back.
    await screen.getByRole('button', { name: 'Undo' }).click();
    await expect.element(screen.getByText('Unsaved changes')).toBeVisible();
    await screen.getByRole('button', { name: 'Discard changes' }).click();
    await expect.element(screen.getByText('Unsaved changes')).not.toBeInTheDocument();
    await expect.poll(() => part('.cm-content').textContent).toContain('// typed');

    await expectAccessible(screen.container);
    expect(await smallTargets(screen.container, isPhone() ? 44 : 32)).toEqual([]);
  });

  it('adds a module from the template of its kind, under a free name, and saves it as new', async () => {
    setAccessForTests(ADMIN);
    let current = set();
    const calls = standin({
      'PUT /rule-sets/7/modules/action': (request) => {
        const body = request.body as { kind: string; text: string };
        current = {
          ...current,
          modules: [
            ...current.modules,
            module({ id: 2, name: 'action', kind: 'action', text: body.text }),
          ],
        };
        return { body: current };
      },
    });
    const screen = await render(EditorPage, { set: current, sets: [current] });

    await screen.getByRole('button', { name: 'Add a module' }).click();
    const dialog = screen.getByRole('dialog', { name: 'Add a module' });
    await expect.element(dialog.getByRole('button', { name: 'State machine' })).toBeVisible();
    await dialog.getByRole('button', { name: 'Action' }).click();

    // The template is in the editor, under the kind's name; it is not saved yet.
    await expect.element(screen.getByRole('heading', { name: 'action' })).toBeVisible();
    await expect.poll(() => part('.cm-content').textContent).toContain('export default action(');
    await expect.element(screen.getByText('Unsaved changes')).toBeVisible();
    await screen.getByRole('button', { name: 'Save' }).click();

    expect(one(calls, 'PUT', '/rule-sets/7/modules/action')?.body).toEqual({
      kind: 'action',
      text: template('action'),
    });
    await expect.element(screen.getByRole('button', { name: 'action Action' })).toBeVisible();
  });

  it('a set the caller may only read: the text is there, nothing changes it', async () => {
    setAccessForTests(ADMIN);
    const current = set({ can_update: false });
    standin({});
    const screen = await render(EditorPage, { set: current, sets: [current] });

    await screen.getByRole('button', { name: 'note On change' }).click();
    await expect.element(screen.getByText(/Read only/)).toBeVisible();
    await expect
      .element(screen.getByRole('button', { name: 'Add a module' }))
      .not.toBeInTheDocument();
    await expect.element(screen.getByRole('button', { name: 'Save' })).not.toBeInTheDocument();
    await expect.element(screen.getByRole('button', { name: 'Rename' })).not.toBeInTheDocument();
    await expect
      .element(screen.getByRole('button', { name: 'Clear the log' }))
      .not.toBeInTheDocument();
    // A read-only CodeMirror is no text box any more: it only shows the text.
    await expect.poll(() => part('.cm-content').getAttribute('contenteditable')).toBe('false');
    expect(part('.cm-content').textContent).toContain("import { onChange } from 'prostor';");
  });

  it('the registered keys act in the editor: save, rename, undo, redo (UI-024)', async () => {
    setAccessForTests(ADMIN);
    let current = set();
    const calls = standin({
      'PUT /rule-sets/7/modules/note': (request) => {
        const body = request.body as { kind: string; text: string };
        current = { ...current, modules: [module({ text: body.text })] };
        return { body: current };
      },
      'PUT /rule-sets/7/modules/shout': (request) => {
        const body = request.body as { kind: string; text: string };
        current = { ...current, modules: [module({ name: 'shout', text: body.text })] };
        return { body: current };
      },
      'DELETE /rule-sets/7/modules/note': { status: 204 },
      'GET /rule-sets/7': () => ({ body: current }),
    });
    const screen = await render(EditorPage, { set: current, sets: [current] });
    await screen.getByRole('button', { name: 'note On change' }).click();
    const editor = screen.getByRole('textbox', { name: EDITOR });
    await editor.click();

    // A line, undone by the key, typed again, saved by the key.
    await userEvent.keyboard('{End}{Enter}// one');
    await expect.element(screen.getByText('Unsaved changes')).toBeVisible();
    press(part('.cm-content'), 'KeyZ', { ctrlKey: true });
    await expect.poll(() => part('.cm-content').textContent).not.toContain('// one');
    await expect.element(screen.getByText('Last modified by')).toBeVisible();
    press(part('.cm-content'), 'KeyZ', { ctrlKey: true, shiftKey: true });
    await expect.poll(() => part('.cm-content').textContent).toContain('// one');
    expect(calls.filter((call) => call.method === 'PUT')).toHaveLength(0);
    press(part('.cm-content'), 'KeyS', { ctrlKey: true });
    await expect.poll(() => calls.filter((call) => call.method === 'PUT').length).toBe(1);
    await expect.element(screen.getByText('Last modified by')).toBeVisible();

    // F2 renames: the field takes the new name, Enter closes it, Save moves the module.
    press(part('.cm-content'), 'F2');
    const name = screen.getByRole('textbox', { name: 'New name' });
    await expect.element(name).toHaveValue('note');
    await name.fill('shout');
    await userEvent.keyboard('{Enter}');
    await screen.getByRole('button', { name: 'Save' }).click();
    const sent = () => calls.map((call) => `${call.method} ${call.path}`);
    await expect.poll(sent).toContain('PUT /rule-sets/7/modules/shout');
    await expect.poll(sent).toContain('DELETE /rule-sets/7/modules/note');
  });

  it('the table of the script context holds the editor’s keys and nothing of another context', () => {
    const state = createMatchState(() => false);
    const hit = (code: string, init: KeyboardEventInit = {}) =>
      match(new KeyboardEvent('keydown', { code, ...init }), tables, 'script', state)?.id;
    expect(hit('KeyS', { ctrlKey: true })).toBe('script.save');
    expect(hit('KeyS', { metaKey: true })).toBe('script.save');
    expect(hit('F2')).toBe('script.rename');
    expect(hit('KeyZ', { ctrlKey: true })).toBe('script.undo');
    expect(hit('KeyZ', { ctrlKey: true, shiftKey: true })).toBe('script.redo');
    expect(hit('KeyB', { ctrlKey: true })).toBeUndefined();
  });
});

describe('AUT-115: the rule console', () => {
  it('shows the open rule’s lines, filters by level, refreshes, and clears after a question', async () => {
    setAccessForTests(ADMIN);
    let lines = [...LINES];
    let cleared = 0;
    const calls = standin({
      'GET /rule-sets/7/log': (request) => logAnswer(request, lines),
      'DELETE /rule-sets/7/log': () => {
        cleared += 1;
        lines = [];
        return { status: 204 };
      },
    });
    const current = set();
    const screen = await render(EditorPage, { set: current, sets: [current] });
    const consoleView = screen.getByRole('region', { name: 'Console' });
    const list = consoleView.getByRole('list', { name: 'Log lines' });
    const item = (at: number) => list.getByRole('listitem').nth(at).element().textContent;
    const reads = () => calls.filter((call) => call.path === '/rule-sets/7/log');

    // No rule is open: every rule's lines.
    await expect.poll(() => list.element().textContent).toContain('ran');
    expect(reads().at(-1)?.query.get('module')).toBeNull();

    // The open rule's lines only, newest first; the level narrows them.
    await screen.getByRole('button', { name: 'note On change' }).click();
    await expect.poll(() => item(0)).toContain('ctx is not defined');
    await expect.poll(() => item(1)).toContain('the query is slow');
    await expect.element(list.getByRole('listitem').nth(2)).not.toBeInTheDocument();
    const asked = reads().at(-1);
    expect(asked?.query.get('module')).toBe('note');
    expect(asked?.query.get('level')).toBeNull();

    await consoleView.getByRole('button', { name: 'Errors' }).click();
    await expect.element(list.getByRole('listitem').nth(1)).not.toBeInTheDocument();
    await expect.poll(() => item(0)).toContain('ctx is not defined');
    const narrowed = reads().at(-1);
    expect(narrowed?.query.get('module')).toBe('note');
    expect(narrowed?.query.get('level')).toBe('error');

    // Refresh reads the same page again.
    const before = reads().length;
    await consoleView.getByRole('button', { name: 'Refresh' }).click();
    await expect.poll(() => reads().length).toBe(before + 1);

    // Clear asks first; confirmed, it empties the set's log and reads the empty page.
    await consoleView.getByRole('button', { name: 'Clear the log' }).click();
    const dialog = screen.getByRole('dialog', { name: 'Clear the log?' });
    expect(cleared).toBe(0);
    await dialog.getByRole('button', { name: 'Clear the log' }).click();
    await expect.poll(() => cleared).toBe(1);
    await expect.element(consoleView.getByText(/Nothing in the log yet/)).toBeVisible();
    await expect
      .element(consoleView.getByRole('button', { name: 'Download the log' }))
      .toBeDisabled();

    await expectAccessible(screen.container);
    expect(await smallTargets(screen.container, isPhone() ? 44 : 32)).toEqual([]);
  });
});
