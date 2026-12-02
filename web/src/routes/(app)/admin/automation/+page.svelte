<script lang="ts">
  import { brand } from '#lib/i18n/messages/brand.ts';
  import { goto } from '$app/navigation';
  import { page } from '$app/state';

  import { adminMessages as m, AutomationPage, type SetKind } from '#lib/features/admin/index.ts';
  import { homeHref } from '#lib/shell/sections.ts';
  import ForbiddenState from '#lib/ui/ForbiddenState.svelte';
  import { withSearchParams } from '#lib/url/url.ts';

  import type { PageData } from './$types';

  let { data }: { data: PageData } = $props();

  // The search and the kind stay in the address without loading the page again (UI-006).
  function remember(text: string, kind: SetKind): void {
    const href = withSearchParams(page.url.href, { q: text, kind: kind === 'all' ? '' : kind });
    // The address is this page's own, with a new search parameter.
    // eslint-disable-next-line svelte/no-navigation-without-resolve
    void goto(href, { shallow: true, replace: true, state: page.state });
  }
</script>

<svelte:head><title>{m.automation()} · {brand()}</title></svelte:head>

{#if data.sets}
  <AutomationPage sets={data.sets} query={data.query} kind={data.kind} onsearch={remember} />
{:else}
  <ForbiddenState home={homeHref()} />
{/if}
