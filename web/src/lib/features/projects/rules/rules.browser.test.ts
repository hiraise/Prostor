// The rules tab of a project's settings (AUT-023): the registry with toggles, what a rule lacks,
// the conflict path and the missing right, on a desktop and on a phone. Step 2.3d-2 adds the
// rule sets of the project (AUT-025): the list, the rules of one set with the switches of this
// project and the on-change order (AUT-026), attaching and detaching.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { page } from 'vitest/browser';
import { render } from 'vitest-browser-svelte';

import type {
  AccessMap,
  Project,
  ProjectModuleView,
  ProjectRuleSetsView,
  RuleModuleView,
  RuleSetView,
  RulesView,
  UserRef,
} from '#lib/api/schema.gen.ts';
import { BASE_LOCALE, setLocale } from '#lib/i18n/locale.svelte.ts';
import { setAccessForTests } from '#lib/session/index.ts';
import { store } from '#lib/store/index.ts';
import { toasts } from '#lib/ui/toast.svelte.ts';

import { expectAccessible, isPhone, smallTargets } from '../../../../test/a11y.ts';
import { fakeApi, failure, type FakeRequest, type FakeRoute } from '../../../../test/fake-api.ts';
import RulesTab from './RulesTab.svelte';

const ADMIN: AccessMap = {
  global: ['user.directory'],
  projects: [{ project_id: 1, permissions: ['project.full', 'project.update', 'project.basic'] }],
  capabilities: [],
};

/** Sees the project, cannot configure it. */
const READER: AccessMap = {
  global: [],
  projects: [{ project_id: 1, permissions: ['project.basic'] }],
  capabilities: [],
};

function project(extra: Partial<Project> = {}): Project {
  return {
    id: 1,
    key: 'ALPHA',
    name: 'Alpha',
    description: '',
    description_html: '',
    archived_at: null,
    created_at: '2026-10-01T09:00:00Z',
    default_audience: null,
    deletion: null,
    favorite: false,
    former_keys: [],
    kind: 'standard',
    logo_color: 1,
    logo_url: null,
    next_number: 1,
    owner: null,
    team: null,
    team_size: 1,
    template: 'blank',
    version: 1,
    ...extra,
  };
}

/** Three rules: one running, one off, one the project cannot run yet. */
function rules(): RulesView {
  return {
    version: 4,
    items: [
      {
        rule: 'parent_follows_subtasks',
        name: 'Parent follows subtasks',
        enabled: true,
        needs_setup: [],
      },
      {
        rule: 'component_owner',
        name: 'Component owner',
        enabled: false,
        needs_setup: [
          { code: 'field', params: { kind: 'enum', name: 'Components' } },
          { code: 'value', params: { field: 'State' } },
        ],
      },
      {
        rule: 'plus_one_vote',
        name: '+1 counts as a vote',
        enabled: true,
        needs_setup: [{ code: 'value', params: { field: 'State', value: 'Duplicate' } }],
      },
    ],
  };
}

/** The registry as the server answers it after the first rule is turned off. */
function toggled(): RulesView {
  const answer = rules();
  const items = answer.items.map((row) =>
    row.rule === 'parent_follows_subtasks' ? { ...row, enabled: false } : row,
  );
  return { ...answer, items };
}

function writes(calls: FakeRequest[]): FakeRequest[] {
  return calls.filter((call) => call.method !== 'GET');
}

/** The fake server with the tab's second load in place: the project holds no rule set unless a
 * route says otherwise. */
function standin(routes: Record<string, FakeRoute>): FakeRequest[] {
  return fakeApi({ 'GET /projects/1/rule-sets': { body: { items: [], version: 1 } }, ...routes });
}

afterEach(() => {
  vi.unstubAllGlobals();
  setAccessForTests(null);
  setLocale(BASE_LOCALE);
  toasts.clear();
  store.entities.table('issue').clear();
});

describe('AUT-023: правила — вкладка', () => {
  it('lists the registry with switches; a switch PATCHes the rule with the version', async () => {
    setAccessForTests(ADMIN);
    const answer = toggled();
    const calls = standin({
      'GET /projects/1/rules': { body: rules() },
      'PATCH /projects/1/rules': { body: answer },
    });
    const screen = await render(RulesTab, { project: project() });

    const first = page.getByRole('switch', { name: 'Parent follows subtasks' });
    await expect.element(first).toHaveAttribute('aria-checked', 'true');
    await expect
      .element(page.getByRole('switch', { name: 'Component owner' }))
      .toHaveAttribute('aria-checked', 'false');

    await first.click();
    await expect.element(first).toHaveAttribute('aria-checked', 'false');
    expect(writes(calls)).toEqual([
      {
        method: 'PATCH',
        path: '/projects/1/rules',
        query: new URLSearchParams(),
        body: { rule: 'parent_follows_subtasks', enabled: false, version: 4 },
      },
    ]);
    // The answer's version replaces the tab's.
    const second = page.getByRole('switch', { name: 'Parent follows subtasks' });
    await second.click();
    await vi.waitFor(() => {
      expect(writes(calls).at(-1)?.body).toEqual({
        rule: 'parent_follows_subtasks',
        enabled: true,
        version: answer.version,
      });
    });

    expect(await smallTargets(screen.container, isPhone() ? 44 : 32)).toEqual([]);
    await expectAccessible(screen.container);
  });

  it('a conflict reloads the tab, puts the switch back and asks to repeat', async () => {
    setAccessForTests(ADMIN);
    let reloads = 0;
    const calls = standin({
      'GET /projects/1/rules': () => {
        reloads += 1;
        return { body: rules() };
      },
      'PATCH /projects/1/rules': failure(409, 'conflict'),
    });
    await render(RulesTab, { project: project() });

    await page.getByRole('switch', { name: 'Parent follows subtasks' }).click();
    await vi.waitFor(() => {
      expect(reloads).toBe(2);
    });
    await expect
      .element(page.getByRole('switch', { name: 'Parent follows subtasks' }))
      .toHaveAttribute('aria-checked', 'true');
    expect(toasts.items.map((toast) => toast.message)).toEqual(['The settings changed, try again']);
    expect(writes(calls).length).toBe(1);
  });

  it('what a rule lacks shows as a gray note with a link to the fields tab', async () => {
    setAccessForTests(ADMIN);
    standin({ 'GET /projects/1/rules': { body: rules() } });
    const screen = await render(RulesTab, { project: project() });

    const ownerRow = page.getByRole('listitem').filter({ hasText: 'Component owner' });
    await expect
      .element(ownerRow.getByText(/Needs setup:/))
      .toHaveTextContent(
        'Needs setup: missing the field “Components”; the set of “State” lacks values. Open “Fields”',
      );
    const link = ownerRow.getByRole('link', { name: 'Open “Fields”' });
    await expect.element(link).toHaveAttribute('href', '/projects/ALPHA/settings/fields');
    await expect.element(screen.getByText(/lacks the value “Duplicate”/)).toBeVisible();
    await expectAccessible(screen.container);
  });

  it('AUT-085: the scrum rule says what the project still lacks — fields and values', async () => {
    setAccessForTests(ADMIN);
    standin({
      'GET /projects/1/rules': {
        body: {
          version: 4,
          items: [
            {
              rule: 'scrum',
              name: 'Scrum',
              enabled: true,
              needs_setup: [
                { code: 'field', params: { kind: 'float', name: 'Story points' } },
                { code: 'value', params: { field: 'Type', value: 'Epic' } },
              ],
            },
          ],
        },
      },
    });
    const screen = await render(RulesTab, { project: project() });

    const row = page.getByRole('listitem').filter({ hasText: 'Scrum' });
    await expect
      .element(row.getByText(/Needs setup:/))
      .toHaveTextContent(
        'Needs setup: missing the field “Story points”; the set of “Type” lacks the value “Epic”. Open “Fields”',
      );
    await expect
      .element(row.getByRole('link', { name: 'Open “Fields”' }))
      .toHaveAttribute('href', '/projects/ALPHA/settings/fields');
    await expectAccessible(screen.container);
  });

  it('without the settings right every switch is disabled and says so', async () => {
    setAccessForTests(READER);
    standin({ 'GET /projects/1/rules': { body: rules() } });
    const screen = await render(RulesTab, { project: project() });

    for (const name of ['Parent follows subtasks', 'Component owner', '+1 counts as a vote']) {
      const control = page.getByRole('switch', { name });
      await expect.element(control).toBeDisabled();
      await expect
        .element(control)
        .toHaveAttribute('title', 'You cannot change this project’s settings');
    }
    await expectAccessible(screen.container);
  });
});

/** A rule of the project tab's answer. */
function rule(
  name: string,
  kind: ProjectModuleView['kind'],
  extra: Partial<ProjectModuleView> = {},
): ProjectModuleView {
  return { name, kind, enabled: true, position: null, unmet: [], ...extra };
}

/** Two rule sets of the project: one with three on-change rules in the default order (by name),
 * a scheduled one and a helper; one built-in and modified, whose rule lacks a field. */
function sets(): ProjectRuleSetsView {
  return {
    version: 2,
    items: [
      {
        id: 7,
        machine_name: 'ordered',
        title: 'Ordered',
        built_in: false,
        modified: false,
        auto_attach: false,
        updated_at: '2026-11-20T09:00:00Z',
        modules: [
          rule('zenith', 'on-change'),
          rule('alpha', 'on-change'),
          rule('middle', 'on-change'),
          rule('nightly', 'on-schedule', { enabled: false }),
          rule('shared', 'helper'),
        ],
      },
      {
        id: 8,
        machine_name: 'triage',
        title: 'Triage',
        built_in: true,
        modified: true,
        auto_attach: true,
        updated_at: '2026-11-21T09:00:00Z',
        modules: [
          rule('triage', 'on-change', {
            position: 0,
            unmet: [
              {
                alias: 'urgency',
                field: null,
                field_kind: 'enum',
                fixable: true,
                id: null,
                inward: null,
                kind: 'field',
                multi: null,
                name: 'Urgency',
              },
            ],
          }),
        ],
      },
    ],
  };
}

/** A set of the administration list, as the attach dialog reads it. */
function packageOf(id: number, title: string, modules: RuleModuleView[]): RuleSetView {
  return {
    id,
    machine_name: title.toLowerCase(),
    title,
    built_in: false,
    modified: false,
    auto_attach: false,
    settings: [],
    modules,
    attached: [],
    needs: [],
    can_update: true,
    created_at: '2026-11-01T09:00:00Z',
    updated_at: '2026-11-01T09:00:00Z',
  };
}

/** The last to change a module of the set (AUT-112). */
const AUTHOR: UserRef = {
  id: 2,
  full_name: 'Lena Rule',
  username: 'lena',
  avatar_color: 2,
  avatar_url: null,
  disabled: false,
  kind: 'person',
  pseudonym: null,
};

const LOG: RuleModuleView = {
  id: 1,
  kind: 'on-change',
  name: 'log',
  overridden: false,
  problems: [],
  text: '',
  updated_at: '2026-11-01T09:00:00Z',
  updated_by: AUTHOR,
};

describe('AUT-025, AUT-026: наборы правил — вкладка проекта', () => {
  it('lists the attached sets with badges and the last update; a name opens the rules, where a switch changes this project only', async () => {
    setAccessForTests(ADMIN);
    let current = sets();
    const calls = standin({
      'GET /projects/1/rule-sets': () => ({ body: current }),
      'PATCH /rule-sets/7/projects/1': (request) => {
        const body = request.body as { module: string; enabled: boolean };
        current = {
          ...current,
          items: current.items.map((set) =>
            set.id === 7
              ? {
                  ...set,
                  modules: set.modules.map((module) =>
                    module.name === body.module ? { ...module, enabled: body.enabled } : module,
                  ),
                }
              : set,
          ),
        };
        return { status: 204 };
      },
    });
    const screen = await render(RulesTab, { project: project() });

    const list = screen.getByRole('list', { name: 'Attached rule sets' });
    const triage = list.getByRole('listitem').filter({ hasText: 'Triage' });
    await expect.element(triage.getByText('System', { exact: true })).toBeVisible();
    await expect.element(triage.getByText('Modified', { exact: true })).toBeVisible();
    await expect.element(triage.getByText('Needs setup', { exact: true })).toBeVisible();
    await expect.element(triage.getByText('Rules: 1')).toBeVisible();
    await expect.element(triage.getByText(/^Updated /)).toBeVisible();

    // The name opens the rules: the on-change rules in the default order, by name; the other
    // kinds follow; a helper module serves rules and is not listed.
    await list.getByRole('button', { name: 'Ordered', exact: true }).click();
    const panel = screen.getByRole('dialog', { name: 'Ordered' });
    const onChange = panel.getByRole('list', { name: 'On change' });
    await expect.element(onChange).toHaveTextContent('alpha middle zenith');
    await expect
      .element(panel.getByRole('list', { name: 'Other rules' }).getByText('On schedule'))
      .toBeVisible();
    await expect.element(panel.getByText('shared', { exact: true })).not.toBeInTheDocument();

    // A switch changes one rule, in this project; the other rules stay as they were.
    const alpha = panel.getByRole('switch', { name: 'alpha' });
    await expect.element(alpha).toHaveAttribute('aria-checked', 'true');
    await alpha.click();
    await expect.element(alpha).toHaveAttribute('aria-checked', 'false');
    await expect.element(panel.getByText('The rule is off in this project')).toBeVisible();
    await expect
      .element(panel.getByRole('switch', { name: 'zenith' }))
      .toHaveAttribute('aria-checked', 'true');
    expect(writes(calls)).toEqual([
      {
        method: 'PATCH',
        path: '/rule-sets/7/projects/1',
        query: new URLSearchParams(),
        body: { module: 'alpha', enabled: false },
      },
    ]);

    expect(await smallTargets(screen.container, isPhone() ? 44 : 32)).toEqual([]);
    await expectAccessible(screen.container);
  });

  it('to the top and to the bottom send the whole order of the on-change rules; the list follows', async () => {
    setAccessForTests(ADMIN);
    let current = sets();
    const calls = standin({
      'GET /projects/1/rule-sets': () => ({ body: current }),
      'PATCH /rule-sets/7/projects/1': (request) => {
        const order = (request.body as { order: string[] }).order;
        current = {
          ...current,
          items: current.items.map((set) =>
            set.id === 7
              ? {
                  ...set,
                  modules: set.modules.map((module) => {
                    const at = order.indexOf(module.name);
                    return at === -1 ? module : { ...module, position: at };
                  }),
                }
              : set,
          ),
        };
        return { status: 204 };
      },
    });
    const screen = await render(RulesTab, { project: project() });

    await screen.getByRole('button', { name: 'Ordered', exact: true }).click();
    const panel = screen.getByRole('dialog', { name: 'Ordered' });
    const onChange = panel.getByRole('list', { name: 'On change' });
    await expect.element(onChange).toHaveTextContent('alpha middle zenith');

    // The first rule has nowhere higher, the last nowhere lower.
    await expect
      .element(panel.getByRole('button', { name: 'Move alpha to the top' }))
      .toBeDisabled();
    await expect
      .element(panel.getByRole('button', { name: 'Move zenith to the bottom' }))
      .toBeDisabled();

    await panel.getByRole('button', { name: 'Move middle to the top' }).click();
    await expect.element(onChange).toHaveTextContent('middle alpha zenith');
    await panel.getByRole('button', { name: 'Move zenith to the top' }).click();
    await expect.element(onChange).toHaveTextContent('zenith middle alpha');
    expect(writes(calls).map((call) => call.body)).toEqual([
      { order: ['middle', 'alpha', 'zenith'] },
      { order: ['zenith', 'middle', 'alpha'] },
    ]);
    await expect.element(panel.getByText('The order is saved')).toBeVisible();
  });

  it('a rule that lacks something says so, with the fix of everything a fix can make', async () => {
    setAccessForTests(ADMIN);
    let current = sets();
    const calls = standin({
      'GET /projects/1/rule-sets': () => ({ body: current }),
      'POST /rule-sets/8/projects/1/fix': () => {
        current = {
          ...current,
          items: current.items.map((set) =>
            set.id === 8
              ? { ...set, modules: set.modules.map((module) => ({ ...module, unmet: [] })) }
              : set,
          ),
        };
        return { status: 200, body: { needs: [] } };
      },
    });
    const screen = await render(RulesTab, { project: project() });
    await screen.getByRole('button', { name: 'Triage', exact: true }).click();
    const panel = screen.getByRole('dialog', { name: 'Triage' });
    await expect.element(panel.getByText('Needs setup: Field “Urgency”')).toBeVisible();
    await panel.getByRole('button', { name: 'Fix everything' }).click();
    await expect.element(panel.getByText('Setup created')).toBeVisible();
    await expect.element(panel.getByText('Needs setup', { exact: true })).not.toBeInTheDocument();
    expect(writes(calls)).toEqual([
      {
        method: 'POST',
        path: '/rule-sets/8/projects/1/fix',
        query: new URLSearchParams(),
        body: { fix: null },
      },
    ]);
  });

  it('without the right there are no tools, and the switches and the moves stay put', async () => {
    setAccessForTests(READER);
    const calls = standin({ 'GET /projects/1/rule-sets': { body: sets() } });
    const screen = await render(RulesTab, { project: project() });

    await expect
      .element(screen.getByRole('button', { name: 'Attach rule set' }))
      .not.toBeInTheDocument();
    await expect
      .element(screen.getByRole('checkbox', { name: 'Select Triage' }))
      .not.toBeInTheDocument();
    await screen.getByRole('button', { name: 'Ordered', exact: true }).click();
    const panel = screen.getByRole('dialog', { name: 'Ordered' });
    for (const name of ['zenith', 'alpha', 'middle', 'nightly']) {
      const control = panel.getByRole('switch', { name });
      await expect.element(control).toBeDisabled();
      await expect
        .element(control)
        .toHaveAttribute('title', 'You cannot change this project’s settings');
    }
    // The last rule could move, but the person may not change the project.
    await expect
      .element(panel.getByRole('button', { name: 'Move zenith to the top' }))
      .toBeDisabled();
    expect(writes(calls)).toEqual([]);
    await expectAccessible(screen.container);
  });

  it('attaches a chosen set and detaches the chosen ones; the list follows each answer', async () => {
    setAccessForTests(ADMIN);
    let attached = false;
    const calls = standin({
      'GET /projects/1/rule-sets': () => ({
        body: attached ? sets() : { items: [], version: 1 },
      }),
      'GET /rule-sets': {
        body: {
          items: [packageOf(7, 'Ordered', [LOG]), packageOf(9, 'Empty', [])],
        },
      },
      'POST /rule-sets/7/projects': () => {
        attached = true;
        return { status: 204 };
      },
      'DELETE /rule-sets/7/projects/1': () => {
        attached = false;
        return { status: 204 };
      },
    });
    const screen = await render(RulesTab, { project: project() });
    await expect.element(screen.getByText('No rule set is attached')).toBeVisible();

    // A set without a rule that compiles is listed but not offered.
    await screen.getByRole('button', { name: 'Attach rule set' }).click();
    const dialog = screen.getByRole('dialog', { name: 'Attach rule set' });
    await expect.element(dialog.getByRole('checkbox', { name: /Empty/ })).toBeDisabled();
    await dialog.getByRole('checkbox', { name: /Ordered/ }).click();
    await dialog.getByRole('button', { name: 'Attach', exact: true }).click();
    await expect.element(dialog).not.toBeInTheDocument();
    const list = screen.getByRole('list', { name: 'Attached rule sets' });
    await expect.element(list.getByRole('button', { name: 'Ordered', exact: true })).toBeVisible();
    expect(toasts.items.map((toast) => toast.message)).toEqual(['The rule set is attached']);

    // The chosen ones come off together.
    await list.getByRole('checkbox', { name: 'Select Ordered' }).click();
    await expect.element(screen.getByText('Selected: 1')).toBeVisible();
    await screen.getByRole('button', { name: 'Detach', exact: true }).click();
    await expect.element(screen.getByText('No rule set is attached')).toBeVisible();
    expect(toasts.items.map((toast) => toast.message)).toEqual([
      'The rule set is attached',
      'The rule set is detached',
    ]);
    expect(writes(calls)).toEqual([
      {
        method: 'POST',
        path: '/rule-sets/7/projects',
        query: new URLSearchParams(),
        body: { project: 1 },
      },
      { method: 'DELETE', path: '/rule-sets/7/projects/1', query: new URLSearchParams() },
    ]);
  });
});
