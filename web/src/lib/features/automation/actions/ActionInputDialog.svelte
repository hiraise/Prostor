<script lang="ts">
  // The value an action asks for (AUT-009): one field of the kind the rule declared — a date, a
  // moment, a number or a text; for the entity kinds the text is a name or an ID. The server
  // checks the shape again, and its refusal stays in the dialog.
  import { untrack } from 'svelte';

  import { refusalText } from '#lib/features/fields/index.ts';
  import * as common from '#lib/i18n/messages/common.ts';
  import Button from '#lib/ui/Button.svelte';
  import Dialog from '#lib/ui/Dialog.svelte';
  import Notice from '#lib/ui/Notice.svelte';
  import TextField from '#lib/ui/TextField.svelte';

  import { askedAction, cancelAction, runAction, valueOf } from './actions.svelte.ts';
  import { controlOf, namesEntity } from './input.ts';
  import * as m from './messages.ts';

  const id = $props.id();
  const asked = $derived(askedAction());
  const input = $derived(asked === null ? null : asked.item.input);
  const control = $derived(input === null ? null : controlOf(input.kind));

  let open = $state(false);
  let text = $state('');
  let busy = $state(false);
  let problem = $state<string | null>(null);

  // A new ask opens the dialog with an empty field: the module's state is the ask.
  $effect(() => {
    if (askedAction() === null) return;
    untrack(() => {
      text = '';
      problem = null;
      busy = false;
    });
    open = true;
  });

  // The ask belongs to this page: leaving with the dialog open drops it.
  $effect(() => () => cancelAction());

  async function confirm(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (asked === null || input === null || text.trim() === '') return;
    const { issue, target, item } = asked;
    const value = valueOf(input.kind, text);
    busy = true;
    problem = null;
    try {
      await runAction(issue, target, item, value);
      cancelAction();
      open = false;
    } catch (error) {
      problem = refusalText(error);
    } finally {
      busy = false;
    }
  }
</script>

<Dialog
  bind:open
  title={asked?.item.title ?? ''}
  size="sm"
  dismissible={!busy}
  onclose={cancelAction}
>
  <form id="{id}-form" class="form" onsubmit={confirm}>
    {#if problem}<Notice tone="danger">{problem}</Notice>{/if}
    {#if input !== null && control !== null}
      <TextField
        label={input.label ?? m.value()}
        hint={namesEntity(input.kind) ? m.nameOrId() : undefined}
        type={control.type}
        inputmode={control.inputmode}
        maxlength={1000}
        bind:value={text}
      />
    {/if}
  </form>
  {#snippet footer()}
    <Button
      variant="ghost"
      disabled={busy}
      onclick={() => {
        open = false;
      }}>{common.cancel()}</Button
    >
    <Button
      variant="primary"
      type="submit"
      form="{id}-form"
      loading={busy}
      disabled={text.trim() === ''}>{m.confirm()}</Button
    >
  {/snippet}
</Dialog>

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: var(--space-4);
  }
</style>
