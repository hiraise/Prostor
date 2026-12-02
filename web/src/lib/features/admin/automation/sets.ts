// Rule sets and the calls of the rule set screens (AUT-024): the list, attach and detach
// (AUT-020), the new-projects flag (AUT-021), needs setup and its auto-fix (AUT-018, AUT-019),
// and the package of a set — its download and upload (AUT-030). A set has no version of its own,
// so the list lives in the page's state, not the store: every call answers the set as it stands.
// The file and the form answers are plain `fetch` calls: `client.ts` sends JSON only.
import {
  API_BASE,
  ApiError,
  NetworkError,
  api,
  isErrorBody,
  reportApiError,
} from '#lib/api/client.ts';
import type { RuleSetView } from '#lib/api/schema.gen.ts';
import { can } from '#lib/session/index.ts';

/** Which sets the list shows. */
export type SetKind = 'all' | 'system' | 'custom';

/** The kind of the list, from its address (UI-006); every set by default. */
export function setKind(value: string | null): SetKind {
  return value === 'system' || value === 'custom' ? value : 'all';
}

/** Every rule set the caller may read (AUT-024); an instance has tens, so one page. */
export function fetchRuleSets(): Promise<RuleSetView[]> {
  return api.get('/rule-sets').then((page) => page.items);
}

/** One set as it stands now. */
export function fetchRuleSet(id: number): Promise<RuleSetView> {
  return api.get('/rule-sets/{id}', { path: { id } });
}

/** May upload a package: a set starts attached nowhere, which takes the low-level right
 * (ACC-043). Reactive. */
export function canImportSets(): boolean {
  return can('system.write');
}

/** May change what a set does in a project — attach, detach, auto-fix (ACC-043). Reactive. */
export function canChangeAttachment(project: number): boolean {
  return can('project.update', project);
}

/** The set as it stands after a call that answers nothing. */
async function changed(call: Promise<unknown>, id: number): Promise<RuleSetView> {
  await call;
  return api.get('/rule-sets/{id}', { path: { id } });
}

/** Attaches a set to a project: all its rules come enabled there (AUT-020). */
export function attachSet(id: number, project: number): Promise<RuleSetView> {
  return changed(api.post('/rule-sets/{id}/projects', { path: { id }, body: { project } }), id);
}

/** Detaches a set from a project (AUT-020). */
export function detachSet(id: number, project: number): Promise<RuleSetView> {
  return changed(
    api.delete('/rule-sets/{id}/projects/{project_id}', {
      path: { id, project_id: project },
    }),
    id,
  );
}

/** Turns the new-projects flag of a set on or off (AUT-021). */
export function setAutoAttach(id: number, on: boolean): Promise<RuleSetView> {
  return changed(api.patch('/rule-sets/{id}', { path: { id }, body: { auto_attach: on } }), id);
}

/**
 * Auto-fix in one project (AUT-019): creates everything fixable, or only what `keys` name. The
 * answer is the set with what still stands there, so the badge clears rule by rule.
 */
export function fixSet(
  id: number,
  project: number,
  keys: readonly string[] | null,
): Promise<RuleSetView> {
  return changed(
    api.post('/rule-sets/{id}/projects/{project_id}/fix', {
      path: { id, project_id: project },
      body: { fix: keys === null ? null : [...keys] },
    }),
    id,
  );
}

/** Restores built-in sets to their shipped definitions (AUT-029): custom changes are lost.
 * An empty list names every modified built-in; the answer names what went back. */
export function restoreSets(ids: readonly number[]): Promise<number[]> {
  return api.post('/rule-sets/restore', { body: { sets: [...ids] } }).then((page) => page.restored);
}

/** Copies a set under a new machine name (AUT-029's suggestion before an edit): every module's
 * effective text becomes the copy's own. The answer is the copy as it stands. */
export async function copySet(source: RuleSetView, machineName: string): Promise<RuleSetView> {
  const made = await api.post('/rule-sets', {
    body: { machine_name: machineName, title: source.title },
  });
  for (const module of source.modules) {
    await api.put('/rule-sets/{id}/modules/{name}', {
      path: { id: made.id, name: module.name },
      body: { kind: module.kind, text: module.text },
    });
  }
  return api.get('/rule-sets/{id}', { path: { id: made.id } });
}

/** A call the typed client cannot make: the answer is a file or the body a form. */
async function call(request: Promise<Response>): Promise<Response> {
  let response: Response;
  try {
    response = await request;
  } catch (cause) {
    const error = new NetworkError(cause);
    reportApiError(error);
    throw error;
  }
  if (response.ok) return response;
  const data: unknown = await response.json().catch(() => undefined);
  const error = new ApiError(
    response.status,
    isErrorBody(data) ? data : null,
    response.headers.get('x-request-id'),
  );
  reportApiError(error);
  throw error;
}

/** Saves bytes as the browser's own download; the object URL lives long enough for it. */
export function save(blob: Blob, name: string): void {
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  link.click();
  setTimeout(() => {
    URL.revokeObjectURL(url);
  }, 10_000);
}

/** Downloads one set as its package — one zip (AUT-030) — and answers the file's name. */
export async function downloadSet(id: number): Promise<string> {
  const response = await call(
    fetch(`${API_BASE}/rule-sets/${String(id)}/export`, {
      credentials: 'same-origin',
      headers: { accept: 'application/zip' },
    }),
  );
  const name =
    /filename="([^"]+)"/.exec(response.headers.get('content-disposition') ?? '')?.[1] ??
    'rule-set.zip';
  save(await response.blob(), name);
  return name;
}

/** Uploads a package (AUT-030): the set of the same machine name is replaced by it. */
export async function importSet(file: File): Promise<RuleSetView> {
  const body = new FormData();
  body.append('archive', file);
  const response = await call(
    fetch(`${API_BASE}/rule-sets/import`, {
      method: 'POST',
      body,
      credentials: 'same-origin',
      headers: { accept: 'application/json' },
    }),
  );
  return (await response.json()) as RuleSetView;
}
