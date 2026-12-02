// The calls of the project tab's rule sets (AUT-025): the attached sets as the tab reads them,
// and the changes that take effect at once (AUT-028) — attach and detach (AUT-020), one rule's
// switch for this project only (AUT-020), the on-change order (AUT-026) and the auto-fix (AUT-019).
// A change answers nothing or only what it made, so the tab asks for its list again.
import { api } from '#lib/api/client.ts';
import type { ProjectRuleSetsView } from '#lib/api/schema.gen.ts';

/** The sets attached to the project, each with its rules' state there. */
export function fetchProjectSets(project: number): Promise<ProjectRuleSetsView> {
  return api.get('/projects/{id}/rule-sets', { path: { id: project } });
}

/** Attaches a set to the project: all its rules come enabled there (AUT-020). */
export async function attachRuleSet(id: number, project: number): Promise<void> {
  await api.post('/rule-sets/{id}/projects', { path: { id }, body: { project } });
}

/** Detaches a set from the project (AUT-020); its rules' state of this project goes with it. */
export async function detachRuleSet(id: number, project: number): Promise<void> {
  await api.delete('/rule-sets/{id}/projects/{project_id}', {
    path: { id, project_id: project },
  });
}

/** Turns one rule of a set on or off in this project only (AUT-020). */
export async function setRuleEnabled(
  id: number,
  project: number,
  module: string,
  enabled: boolean,
): Promise<void> {
  await api.patch('/rule-sets/{id}/projects/{project_id}', {
    path: { id, project_id: project },
    body: { module, enabled },
  });
}

/** Stores the order of the set's on-change rules in the project (AUT-026): every one of them,
 * by name, first first. */
export async function orderRuleSet(
  id: number,
  project: number,
  order: readonly string[],
): Promise<void> {
  await api.patch('/rule-sets/{id}/projects/{project_id}', {
    path: { id, project_id: project },
    body: { order: [...order] },
  });
}

/** The auto-fix in the project (AUT-019): creates everything the set's rules lack and a fix
 * can make; what stays manual remains in the rules' needs. */
export async function fixRuleSetIn(id: number, project: number): Promise<void> {
  await api.post('/rule-sets/{id}/projects/{project_id}/fix', {
    path: { id, project_id: project },
    body: { fix: null },
  });
}
