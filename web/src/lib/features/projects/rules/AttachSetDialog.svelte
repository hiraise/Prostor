<script lang="ts">
  // Attaching existing rule sets to the project (AUT-025): the sets the person may read and the
  // project does not hold yet, with a search — an instance has tens, so one page. A set attaches
  // only with a rule that compiles (AUT-001, AUT-014): such a set is listed but not offered.
  // What happened is said outside the dialog, in toasts (design §9).
  import type { RuleSetView } from '#lib/api/schema.gen.ts';
  import { fetchRuleSets } from '#lib/features/admin/automation/sets.ts';
  import * as a from '#lib/features/admin/automation/messages.ts';
  import * as common from '#lib/i18n/messages/common.ts';
  import Button from '#lib/ui/Button.svelte';
  import Dialog from '#lib/ui/Dialog.svelte';
  import ErrorState from '#lib/ui/ErrorState.svelte';
  import OptionList from '#lib/ui/OptionList.svelte';
  import Spinner from '#lib/ui/Spinner.svelte';

  import * as m from './messages.ts';

  interface Props {
    open: boolean;
    /** The sets the project holds already. */
    attached: readonly number[];
    /** The chosen sets: attach them; the list follows what stood. */
    onattach: (ids: number[]) => unknown;
    onclose: () => void;
  }

  let { open, attached, onattach, onclose }: Props = $props();

  /** Every set the person may read; `null` until the first answer. */
  let sets = $state.raw<RuleSetView[] | null>(null);
  let failed = $state<unknown>(null);
  let query = $state('');
  let chosen = $state<number[]>([]);
  let busy = $state(false);
  /** The ask in flight; an older answer, or one after the dialog closed, is dropped. */
  let reading = 0;

  async function reload(): Promise<void> {
    const turn = ++reading;
    failed = null;
    try {
      const found = await fetchRuleSets();
      if (turn === reading) sets = found;
    } catch (error) {
      if (turn === reading) failed = error;
    }
  }

  // Each opening starts afresh: the choice is empty and the sets are asked for again.
  $effect(() => {
    if (!open) return;
    chosen = [];
    query = '';
    void reload();
    return () => {
      reading += 1;
    };
  });

  const shown = $derived(
    (sets ?? []).filter(
      (set) =>
        !attached.includes(set.id) && set.title.toLowerCase().includes(query.trim().toLowerCase()),
    ),
  );

  /** The server attaches a set only when it holds a rule and nothing fails to compile. */
  function attachable(set: RuleSetView): boolean {
    return (
      set.modules.some((module) => module.kind !== 'helper') &&
      set.modules.every((module) => (module.problems ?? []).length === 0)
    );
  }

  function choose(id: number, on: boolean): void {
    chosen = on ? [...chosen, id] : chosen.filter((other) => other !== id);
  }

  async function attach(): Promise<void> {
    busy = true;
    try {
      await onattach([...chosen]);
    } finally {
      busy = false;
    }
  }
</script>

<Dialog {open} title={m.attachSet()} size="md" {onclose}>
  {#if failed !== null}
    <ErrorState error={failed} level={2} onretry={reload} />
  {:else if sets === null}
    <div class="loading"><Spinner /></div>
  {:else}
    <OptionList
      label={m.chooseSets()}
      mode="multiple"
      options={shown}
      key={(set: RuleSetView) => set.id}
      checked={(set: RuleSetView) => chosen.includes(set.id)}
      disabled={(set: RuleSetView) => !attachable(set)}
      onchange={(set: RuleSetView, on: boolean) => choose(set.id, on)}
      bind:query
      searchLabel={m.findSet()}
    >
      {#snippet option(set: RuleSetView)}
        {set.title}
      {/snippet}
      {#snippet secondary(set: RuleSetView)}
        {attachable(set) ? set.machine_name : m.cannotAttach()}
      {/snippet}
    </OptionList>
    <div class="actions">
      <Button
        variant="primary"
        loading={busy}
        disabled={chosen.length === 0}
        onclick={() => void attach()}
      >
        {a.attach()}
      </Button>
      <Button variant="ghost" disabled={busy} onclick={onclose}>{common.cancel()}</Button>
    </div>
  {/if}
</Dialog>

<style>
  .loading {
    display: flex;
    justify-content: center;
    padding: var(--space-8);
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
    margin-top: var(--space-4);
  }
</style>
