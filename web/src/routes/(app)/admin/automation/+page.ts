// The rule sets of the administration area (AUT-024); the name search and the kind of sets
// shown live in the address (UI-006).
import { fetchRuleSets, setKind } from '#lib/features/admin/index.ts';
import { canSeeAutomation } from '#lib/session/index.ts';

import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, url }) => {
  await parent();
  const query = url.searchParams.get('q')?.trim() ?? '';
  const kind = setKind(url.searchParams.get('kind'));
  if (!canSeeAutomation()) return { sets: null, query, kind };
  return { sets: await fetchRuleSets(), query, kind };
};
