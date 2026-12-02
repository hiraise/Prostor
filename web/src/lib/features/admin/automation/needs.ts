// Needs setup as the screens say it (AUT-018, AUT-019): one unmet requirement as a line, the
// key the auto-fix knows a fixable one by, and the changes a set lacks in a project. Shared by
// the administration list's details panel and the project «Правила» tab (part 2.3d-2).
import type { RuleNeedView, RuleSetNeed, RuleSetView } from '#lib/api/schema.gen.ts';
import { getLocale } from '#lib/i18n/locale.svelte.ts';
import { formatNumber } from '#lib/i18n/message.ts';

import * as m from './messages.ts';
import { canChangeAttachment } from './sets.ts';

const kindNames = {
  'on-change': m.kindOnChange,
  'on-schedule': m.kindOnSchedule,
  action: m.kindAction,
  'state-machine': m.kindStateMachine,
  helper: m.kindHelper,
} as const;

/** The name of a rule's kind as the screens say it. */
export function kindLabel(kind: string): string {
  const name = Object.hasOwn(kindNames, kind)
    ? kindNames[kind as keyof typeof kindNames]
    : undefined;
  return name?.() ?? kind;
}

/** The words of one unmet requirement: what a rule lacks in a project. */
export function needText(need: RuleNeedView): string {
  const name = need.name ?? need.alias;
  switch (need.kind) {
    case 'field':
      return m.needField({ name });
    case 'value':
      return m.needValue({ name, field: need.field ?? need.alias });
    case 'user':
      return m.needUser({ name });
    case 'group':
      return m.needGroup({ name });
    case 'project':
      return m.needProject({ name });
    case 'issue':
      return m.needIssue({ id: formatNumber(getLocale(), need.id ?? 0) });
    case 'tag':
      return m.needTag({ name });
    case 'search':
      return m.needSearch({ name });
    case 'link':
      return need.inward === null
        ? m.needLink({ name })
        : m.needDirectedLink({ from: name, to: need.inward });
    case 'time-tracking':
      return m.needTimeTracking();
    default:
      return name;
  }
}

/** The key the auto-fix knows a fixable need by (`field:stage`, `value:stage:done`,
 * `link:depends`); `null` for what stays manual. */
export function fixKey(need: RuleNeedView): string | null {
  if (!need.fixable) return null;
  switch (need.kind) {
    case 'field':
      return `field:${need.alias}`;
    case 'value':
      return `value:${need.field ?? ''}:${need.alias}`;
    case 'link':
      return `link:${need.alias}`;
    default:
      return null;
  }
}

/** What rules lack among these rows, each change once, as one line. */
export function changesOf(needs: readonly RuleSetNeed[]): string {
  const changes = new Set<string>();
  for (const need of needs) {
    for (const unmet of need.unmet) changes.add(needText(unmet));
  }
  return [...changes].join(', ');
}

/** One change the auto-fix can make: what it is in words, and the key the server knows it by. */
export interface FixChange {
  key: string;
  text: string;
}

/** One project's needs setup (AUT-019): what may be created there, and what stays manual. */
export interface FixGroup {
  project: number;
  /** The person may change the project, so the fix may write there. */
  allowed: boolean;
  changes: FixChange[];
  manual: string[];
}

/** The auto-fix's work of a set, per project: each change once however many rules need it. */
export function fixGroups(set: Pick<RuleSetView, 'needs'>, project: number | null): FixGroup[] {
  const byProject = new Map<number, FixGroup>();
  const seen = new Set<string>();
  for (const need of set.needs) {
    if (project !== null && need.project !== project) continue;
    let group = byProject.get(need.project);
    if (!group) {
      group = {
        project: need.project,
        allowed: canChangeAttachment(need.project),
        changes: [],
        manual: [],
      };
      byProject.set(need.project, group);
    }
    for (const unmet of need.unmet) {
      const key = fixKey(unmet);
      if (key === null) {
        const text = needText(unmet);
        if (!group.manual.includes(text)) group.manual.push(text);
        continue;
      }
      const at = `${String(need.project)}:${key}`;
      if (seen.has(at)) continue;
      seen.add(at);
      group.changes.push({ key, text: needText(unmet) });
    }
  }
  return [...byProject.values()];
}
