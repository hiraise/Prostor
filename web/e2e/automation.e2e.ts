// The action rules end to end (step 2.3d-3: AUT-007–AUT-009, CMD-022), on a desktop and on a
// phone. A set with two action rules is attached to a project: the issue's «Ещё» lists them under
// «Automation»; one runs at once and changes the issue, the one that asks for a value shows an
// ellipsis, opens its dialog and gets what was typed. The selection toolbar's «Automation» opens
// the command dialog on the action words, and the dialog asks for the value under the line.
import { expect, test, type Page } from '@playwright/test';

import type { Issue, IssueAnswer, Project, RuleSetView } from '../src/lib/api/schema.gen.ts';
import { signIn } from './issues.ts';

async function createIssue(page: Page, project: number, summary: string): Promise<Issue> {
  const created = await page.request.post('/api/v1/issues', { data: { project, summary } });
  expect(created.status()).toBe(201);
  return ((await created.json()) as IssueAnswer).issue;
}

/** Saves an action module of the set; it must compile. */
async function saveAction(page: Page, set: number, name: string, text: string): Promise<void> {
  const saved = await page.request.put(`/api/v1/rule-sets/${String(set)}/modules/${name}`, {
    data: { kind: 'action', text },
  });
  expect(saved.ok(), await saved.text()).toBeTruthy();
  const view = (await saved.json()) as RuleSetView;
  expect(view.modules.find((module) => module.name === name)?.problems).toEqual([]);
}

/** The answer of the next run of an action over the issue. */
function nextRun(page: Page): Promise<boolean> {
  return page
    .waitForResponse(
      (response) => response.url().includes('/actions') && response.request().method() === 'POST',
    )
    .then((response) => response.ok());
}

test('AUT-007, AUT-009, CMD-022: action rules on the issue page and in the list', async ({
  page,
}, testInfo) => {
  const phone = testInfo.project.name === 'phone';
  const suffix = `${phone ? 'P' : 'D'}${String(Date.now()).slice(-6)}`;
  const key = `Z${suffix}`;
  // The words are unique across the instance, and both profiles share one.
  const words = { escalate: `e-${suffix.toLowerCase()}`, snooze: `s-${suffix.toLowerCase()}` };

  await signIn(page);
  const made = await page.request.post('/api/v1/projects', {
    data: { name: `Flows ${suffix}`, key, template: 'blank' },
  });
  expect(made.status()).toBe(201);
  const project = (await made.json()) as Project;
  const created = await page.request.post('/api/v1/rule-sets', {
    data: { machine_name: `acts-${suffix.toLowerCase()}`, title: `Flows ${suffix}` },
  });
  expect(created.status(), await created.text()).toBe(201);
  const set = (await created.json()) as RuleSetView;
  await saveAction(
    page,
    set.id,
    'escalate',
    `import { action } from 'prostor';

export default action({
  title: 'Escalate',
  command: '${words.escalate}',
  run(ctx) { ctx.issue.summary = 'Escalated: ' + ctx.issue.summary; },
});
`,
  );
  await saveAction(
    page,
    set.id,
    'snooze',
    `import { action } from 'prostor';

export default action({
  title: 'Snooze',
  command: '${words.snooze}',
  input: { type: 'integer', label: 'Days' },
  run(ctx) { ctx.issue.summary = ctx.issue.summary + ' [+' + ctx.input + ']'; },
});
`,
  );
  const joined = await page.request.post(`/api/v1/rule-sets/${String(set.id)}/projects`, {
    data: { project: project.id },
  });
  expect(joined.status()).toBe(204);
  const issue = await createIssue(page, project.id, 'A slow widget');
  const href = `/issues/${issue.readable_id ?? String(issue.id)}`;

  // AUT-007: the group of the «Ещё» menu; the action runs over the issue and changes it.
  await page.goto(href);
  const more = page.getByRole('button', { name: 'More', exact: true });
  await more.click();
  const menu = page.getByRole('menu');
  await expect(menu.getByRole('group', { name: 'Automation' })).toBeVisible();
  const first = nextRun(page);
  await menu.getByRole('menuitem', { name: 'Escalate', exact: true }).click();
  expect(await first).toBeTruthy();
  await page.reload();
  await expect(page.getByText('Escalated: A slow widget').first()).toBeVisible();

  // AUT-009: the ellipsis says the action asks for something; the dialog gets it.
  await more.click();
  await menu.getByRole('menuitem', { name: 'Snooze…', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Snooze', exact: true });
  await expect(dialog.getByRole('button', { name: 'Run', exact: true })).toBeDisabled();
  await dialog.getByLabel('Days').fill('3');
  const second = nextRun(page);
  await dialog.getByRole('button', { name: 'Run', exact: true }).click();
  expect(await second).toBeTruthy();
  await page.reload();
  await expect(page.getByText('Escalated: A slow widget [+3]').first()).toBeVisible();

  // QRY-084, CMD-022: the toolbar's entry opens the command dialog on the action words.
  await page.goto(`/issues?project=${key}`);
  // QRY-083: the phone's «Select» turns the selection mode on; the desktop's checkboxes are there.
  if (phone) {
    await page.getByRole('button', { name: 'List settings' }).click();
    await page.getByRole('menuitem', { name: 'Select' }).click();
  }
  await page
    .getByRole('checkbox', { name: /^Select \S+-\d+$/ })
    .first()
    .click();
  // The suggestions come with the assist's answer, after its pause: wait for it before the arrow.
  const assisted = page.waitForResponse((response) => response.url().endsWith('/commands/assist'));
  await page.getByRole('button', { name: 'Automation', exact: true }).click();
  await assisted;
  const commands = page.getByRole('dialog', { name: 'Commands', exact: true });
  const line = commands.getByRole('combobox', { name: 'Command' });
  await expect(line).toHaveValue('action ');
  await line.press('ArrowDown');
  await commands
    .getByRole('option')
    .filter({ hasText: new RegExp(`\\b${words.snooze}\\b`) })
    .click();
  // The value is asked under the line, and goes with the apply.
  await commands.getByLabel('Days').fill('3');
  const applied = page.waitForResponse(
    (response) => response.url().endsWith('/commands') && response.request().method() === 'POST',
  );
  await commands.getByRole('button', { name: 'Apply', exact: true }).click();
  expect((await applied).ok()).toBeTruthy();
  await page.goto(href);
  await expect(page.getByText('Escalated: A slow widget [+3] [+3]').first()).toBeVisible();
});
