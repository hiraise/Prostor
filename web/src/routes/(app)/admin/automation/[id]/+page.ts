// The script editor of one rule set (AUT-112): the set with its modules, and every set the
// caller may read for the list beside it. A set the caller may not read opens nothing.
import { ApiError } from '#lib/api/client.ts';
import { fetchRuleSet } from '#lib/features/automation/editor/editor.ts';
import { fetchRuleSets } from '#lib/features/admin/automation/sets.ts';
import { canSeeAutomation } from '#lib/session/index.ts';

import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params }) => {
  if (!canSeeAutomation()) return { set: null, sets: [] };
  const id = Number(params.id);
  if (!/^\d+$/.test(params.id) || !Number.isSafeInteger(id)) return { set: null, sets: [] };
  try {
    const [set, sets] = await Promise.all([fetchRuleSet(id), fetchRuleSets()]);
    return { set, sets };
  } catch (error) {
    if (error instanceof ApiError && (error.code === 'not_found' || error.code === 'forbidden')) {
      return { set: null, sets: [] };
    }
    throw error;
  }
};
