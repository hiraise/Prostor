<script lang="ts">
  import { brand } from '#lib/i18n/messages/brand.ts';
  import { texts } from '#lib/features/automation/editor/messages.ts';
  import EditorPage from '#lib/features/automation/editor/EditorPage.svelte';
  import { homeHref } from '#lib/shell/sections.ts';
  import ForbiddenState from '#lib/ui/ForbiddenState.svelte';

  import type { PageData } from './$types';

  let { data }: { data: PageData } = $props();
</script>

<svelte:head>
  <title>
    {data.set === null ? texts.title() : `${data.set.title} · ${texts.title()}`} · {brand()}
  </title>
</svelte:head>

{#if data.set === null}
  <ForbiddenState home={homeHref()} />
{:else}
  <!-- Another set is another page: the editor's state starts over. -->
  {#key data.set.id}
    <EditorPage set={data.set} sets={data.sets} />
  {/key}
{/if}
