<script lang="ts">
  // The confirm of a built-in set's restore (AUT-029): names what goes back and says the
  // price — custom changes are lost. One set or many; the caller owns the list's refresh.
  import type { RuleSetView } from '#lib/api/schema.gen.ts';
  import * as common from '#lib/i18n/messages/common.ts';
  import Button from '#lib/ui/Button.svelte';
  import Dialog from '#lib/ui/Dialog.svelte';
  import Notice from '#lib/ui/Notice.svelte';
  import { describeError } from '#lib/ui/toast.svelte.ts';

  import * as m from './messages.ts';
  import { restoreSets } from './sets.ts';

  interface Props {
    open?: boolean;
    /** The modified built-ins to reset; never empty. */
    sets: readonly Pick<RuleSetView, 'id' | 'title'>[];
    onrestored: (ids: number[]) => unknown;
  }

  let { open = $bindable(false), sets, onrestored }: Props = $props();

  let busy = $state(false);
  let problem = $state<string | null>(null);

  async function restore(): Promise<void> {
    busy = true;
    problem = null;
    try {
      const restored = await restoreSets(sets.map((set) => set.id));
      open = false;
      onrestored(restored);
    } catch (error) {
      problem = describeError(error).message;
    } finally {
      busy = false;
    }
  }
</script>

<Dialog bind:open title={m.restoreTitle()} size="sm">
  {#if problem}<Notice tone="danger">{problem}</Notice>{/if}
  <p>{m.restoreText()}</p>
  <ul>
    {#each sets as set (set.id)}
      <li>{set.title}</li>
    {/each}
  </ul>
  <div class="actions">
    <Button variant="ghost" onclick={() => (open = false)}>{common.cancel()}</Button>
    <Button
      variant="danger"
      loading={busy}
      disabled={busy}
      onclick={() => {
        void restore();
      }}
    >
      {m.restore()}
    </Button>
  </div>
</Dialog>

<style>
  ul {
    margin: 0;
    padding-left: 1.25rem;
  }

  li + li {
    margin-top: 0.25rem;
  }

  .actions {
    display: flex;
    justify-content: flex-end;
    gap: 0.5rem;
    margin-top: 1rem;
  }
</style>
