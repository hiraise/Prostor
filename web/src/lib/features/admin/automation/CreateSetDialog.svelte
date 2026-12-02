<script lang="ts">
  // A new, empty set (AUT-112): its machine name and title. Its rules come in the script editor,
  // which the administration list opens on the answer; the project tab attaches the set at once.
  import Plus from '@lucide/svelte/icons/plus';
  import { untrack } from 'svelte';

  import type { RuleSetView } from '#lib/api/schema.gen.ts';
  import { createSet } from '#lib/features/automation/editor/editor.ts';
  import Button from '#lib/ui/Button.svelte';
  import Dialog from '#lib/ui/Dialog.svelte';
  import TextField from '#lib/ui/TextField.svelte';
  import { showError } from '#lib/ui/toast.svelte.ts';

  import * as m from './messages.ts';

  interface Props {
    open?: boolean;
    /** The set as the server made it. */
    oncreated: (set: RuleSetView) => void | Promise<void>;
  }

  let { open = $bindable(false), oncreated }: Props = $props();

  const uid = $props.id();
  let name = $state('');
  let title = $state('');
  let busy = $state(false);

  // Every opening starts empty.
  $effect(() => {
    if (!open) return;
    untrack(() => {
      name = '';
      title = '';
    });
  });

  async function submit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    busy = true;
    try {
      const set = await createSet(name.trim(), title.trim());
      open = false;
      await oncreated(set);
    } catch (error) {
      showError(error);
    } finally {
      busy = false;
    }
  }
</script>

<Dialog bind:open title={m.createSet()} description={m.createSetText()} dismissible={!busy}>
  <form id="{uid}-form" class="fields" onsubmit={submit}>
    <TextField
      label={m.createSetName()}
      bind:value={name}
      hint={m.setNameHint()}
      autocomplete="off"
      spellcheck="false"
      required
    />
    <TextField label={m.createSetTitle()} bind:value={title} autocomplete="off" required />
  </form>
  {#snippet footer()}
    <Button variant="ghost" disabled={busy} onclick={() => (open = false)}>
      {m.createSetCancel()}
    </Button>
    <Button type="submit" form="{uid}-form" icon={Plus} loading={busy}>
      {m.createSet()}
    </Button>
  {/snippet}
</Dialog>

<style>
  .fields {
    display: grid;
    gap: var(--space-4);
  }
</style>
