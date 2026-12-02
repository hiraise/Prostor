<script lang="ts">
  // The rule console (AUT-115): what the rules of a set printed and what broke — the rule
  // log's lines for the rule open in the editor, by level; refreshed, downloaded as a text
  // file, or cleared by one who may edit the set. A page is 100 lines; older ones load when
  // asked. What the rules print goes to this log and nowhere else — never to the browser's
  // own console.
  import Download from '@lucide/svelte/icons/download';
  import Refresh from '@lucide/svelte/icons/refresh-cw';
  import Trash2 from '@lucide/svelte/icons/trash-2';

  import type { RuleLogEntry } from '#lib/api/schema.gen.ts';
  import Time from '#lib/time/Time.svelte';
  import Button from '#lib/ui/Button.svelte';
  import Dialog from '#lib/ui/Dialog.svelte';
  import IconButton from '#lib/ui/IconButton.svelte';
  import { showError } from '#lib/ui/toast.svelte.ts';

  import { save } from '../../admin/automation/sets.ts';
  import { clearLog, fetchLog, LEVELS, type Level } from './editor.ts';
  import { texts as m } from './messages.ts';

  interface Props {
    set: number;
    /** The set's machine name: the downloaded file is named after it. */
    machine: string;
    /** The rule open in the editor; null shows every rule's lines. */
    module: string | null;
    /** May clear the log: the edit right of the set. */
    canUpdate: boolean;
  }

  let { set, machine, module, canUpdate }: Props = $props();
  const id = $props.id();

  let level = $state<Level | null>(null);
  let lines = $state.raw<RuleLogEntry[]>([]);
  let next = $state<number | null>(null);
  let loading = $state(false);
  let confirming = $state(false);
  /** Counts the reads: the answer of an older rule, level or page never lands. */
  let read = 0;

  /** Reads a page for a rule and a level — the first, or the one after `after` — and keeps
   * the lines that were there when more come. */
  async function page(
    set: number,
    rule: string | null,
    chosen: Level | null,
    after: number | null,
  ): Promise<void> {
    const mine = ++read;
    loading = true;
    try {
      const found = await fetchLog(set, rule, chosen, after);
      if (mine !== read) return;
      lines = after === null ? found.items : [...lines, ...found.items];
      next = found.next_cursor;
    } catch (error) {
      if (mine === read) showError(error);
    } finally {
      if (mine === read) loading = false;
    }
  }

  /** Reads the first page for the rule and the level as they stand: after a save, or when
   * the person asks. */
  export function refresh(): Promise<void> {
    return page(set, module, level, null);
  }

  function levelName(value: string): string {
    return value === 'error' ? m.error() : value === 'warn' ? m.warn() : m.info();
  }

  /** The lines shown, as a text file: when, level, rule, what was said. */
  function download(): void {
    const text = lines
      .map((line) => `${line.created_at} ${line.level} ${line.module}: ${line.message}`)
      .join('\n');
    save(
      new Blob([text], { type: 'text/plain; charset=utf-8' }),
      `${module === null ? machine : `${machine}-${module}`}.log`,
    );
  }

  async function clear(): Promise<void> {
    confirming = false;
    try {
      await clearLog(set);
      await refresh();
    } catch (error) {
      showError(error);
    }
  }

  // The lines follow the rule and the level; the console starts on them.
  $effect(() => {
    void page(set, module, level, null);
  });
</script>

<section class="console" aria-labelledby="{id}-title">
  <header class="head">
    <h2 class="heading" id="{id}-title">{m.console()}</h2>
    <div class="levels" role="group" aria-label={m.levels()}>
      <button
        type="button"
        class="level"
        aria-pressed={level === null}
        onclick={() => (level = null)}
      >
        {m.allLevels()}
      </button>
      {#each LEVELS as option (option)}
        <button
          type="button"
          class="level"
          aria-pressed={level === option}
          onclick={() => (level = option)}
        >
          {levelName(option)}
        </button>
      {/each}
    </div>
    <div class="actions">
      <IconButton
        icon={Refresh}
        label={m.refresh()}
        onclick={() => {
          void refresh();
        }}
      />
      <IconButton
        icon={Download}
        label={m.download()}
        disabled={lines.length === 0}
        onclick={download}
      />
      {#if canUpdate}
        <IconButton
          icon={Trash2}
          label={m.clear()}
          disabled={lines.length === 0}
          onclick={() => (confirming = true)}
        />
      {/if}
    </div>
  </header>

  {#if loading && lines.length === 0}
    <p class="empty">{m.loading()}</p>
  {:else if lines.length === 0}
    <p class="empty">{m.noLines()}</p>
  {:else}
    <ol class="lines" aria-label={m.lines()} aria-busy={loading}>
      {#each lines as line (line.id)}
        <li class="line" data-level={line.level}>
          <span class="when"><Time value={line.created_at} /></span>
          <span class="level">{levelName(line.level)}</span>
          {#if module === null}<span class="rule">{line.module}</span>{/if}
          <span class="message">{line.message}</span>
        </li>
      {/each}
    </ol>
    {#if next !== null}
      <Button
        variant="ghost"
        size="sm"
        {loading}
        onclick={() => {
          void page(set, module, level, next);
        }}
      >
        {m.more()}
      </Button>
    {/if}
  {/if}
</section>

<Dialog open={confirming} title={m.clearTitle()} size="sm" onclose={() => (confirming = false)}>
  <p>{m.clearText()}</p>
  {#snippet footer()}
    <Button variant="ghost" onclick={() => (confirming = false)}>{m.keep()}</Button>
    <Button
      variant="danger"
      onclick={() => {
        void clear();
      }}
    >
      {m.clear()}
    </Button>
  {/snippet}
</Dialog>

<style>
  .console {
    display: grid;
    gap: var(--space-3);
    min-width: 0;
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2) var(--space-4);
  }
  .heading {
    margin: 0;
    font-size: var(--text-lg);
  }
  .levels {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-1);
  }
  .level {
    min-height: var(--control-md);
    padding: 0 var(--space-3);
    border: 1px solid var(--color-border-control);
    border-radius: var(--radius-full);
    background: none;
    color: var(--color-text);
    font: inherit;
    cursor: pointer;
  }
  .level[aria-pressed='true'] {
    background: var(--color-selected);
    border-color: var(--color-brand);
  }
  .actions {
    display: flex;
    gap: var(--space-1);
    margin-inline-start: auto;
  }
  .empty {
    margin: 0;
    color: var(--color-text-muted);
  }
  .lines {
    display: grid;
    gap: var(--space-1);
    margin: 0;
    padding: 0;
    list-style: none;
    font-family: var(--font-mono);
    font-size: var(--text-sm);
    overflow-wrap: anywhere;
  }
  .line {
    display: grid;
    grid-template-columns: auto auto minmax(0, 1fr);
    gap: var(--space-3);
    padding: var(--space-2) var(--space-3);
    border-radius: var(--radius-sm);
    background: var(--code-bg);
  }
  .line[data-level='error'] {
    box-shadow: inset 3px 0 0 var(--color-danger);
  }
  .line[data-level='warn'] {
    box-shadow: inset 3px 0 0 var(--color-warning);
  }
  .when {
    color: var(--color-text-muted);
  }
  .level {
    color: var(--color-text-muted);
  }
  .line[data-level='error'] > .level {
    color: var(--color-danger);
  }
  .line[data-level='warn'] > .level {
    color: var(--color-warning);
  }
  .message {
    white-space: pre-wrap;
  }
  @media (width < 48rem) {
    .level {
      min-height: 2.75rem;
      min-width: 2.75rem;
    }
    .actions {
      margin-inline-start: 0;
      width: 100%;
    }
  }
</style>
