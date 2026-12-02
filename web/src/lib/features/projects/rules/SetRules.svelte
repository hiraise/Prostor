<script lang="ts">
  import ArrowDownToLine from '@lucide/svelte/icons/arrow-down-to-line';
  import ArrowUpToLine from '@lucide/svelte/icons/arrow-up-to-line';

  import { ApiError } from '#lib/api/client.ts';
  import type { ProjectModuleView, ProjectRuleSetView } from '#lib/api/schema.gen.ts';
  import Badge from '#lib/features/admin/automation/Badge.svelte';
  import * as a from '#lib/features/admin/automation/messages.ts';
  import { kindLabel, needText } from '#lib/features/admin/automation/needs.ts';
  import { ReorderList } from '#lib/features/fields/index.ts';
  import Button from '#lib/ui/Button.svelte';
  import Dialog from '#lib/ui/Dialog.svelte';
  import IconButton from '#lib/ui/IconButton.svelte';
  import Notice from '#lib/ui/Notice.svelte';
  import { describeError } from '#lib/ui/toast.svelte.ts';

  import * as m from './messages.ts';
  import RuleSwitch from './RuleSwitch.svelte';
  import { fixRuleSetIn, orderRuleSet, setRuleEnabled } from './sets.ts';

  // The rules of one attached set in this project (AUT-025): a side panel (a tall sheet on
  // phones) where each rule has its switch — this project only (AUT-020) — and what it still
  // lacks here (AUT-018), with the auto-fix (AUT-019). The on-change rules run in the order
  // shown (AUT-026): dragging is a shortcut for a mouse; every row also moves to the top or to
  // the bottom, which works with a keyboard, a screen reader and a finger. A change takes effect
  // at once (AUT-028) and the panel asks for the project's sets again. What happened is said
  // inside the panel: a toast sits behind the modal layer (design §9).
  /** An on-change rule with its place in the order shown. */
  interface Placed {
    at: number;
    module: ProjectModuleView;
  }

  interface Props {
    project: number;
    /** The set whose rules are open; `undefined` closes the panel. */
    set: ProjectRuleSetView | undefined;
    /** The person may change the project's settings. */
    allowed: boolean;
    /** A change was made: ask for the project's sets again. */
    onchanged: () => unknown;
    onclose: () => void;
  }

  let { project, set, allowed, onchanged, onclose }: Props = $props();

  const uid = $props.id();

  let open = $state(false);
  let problem = $state<string | null>(null);
  let status = $state<string | null>(null);
  /** What the person chose at a switch while it saves, by module name. */
  let chosen = $state<Record<string, boolean>>({});
  /** The rule being switched; the other switches wait for it. */
  let switching = $state<string | null>(null);
  let ordering = $state(false);
  let fixing = $state(false);

  /** The set's rules; helper modules serve rules and are set up nowhere. */
  const rules = $derived((set?.modules ?? []).filter((module) => module.kind !== 'helper'));
  /** The on-change rules as the project runs them: the stored order, else by name (AUT-026). */
  const onChange = $derived(
    rules
      .filter((module) => module.kind === 'on-change')
      .sort(
        (x, y) =>
          (x.position ?? Number.MAX_SAFE_INTEGER) - (y.position ?? Number.MAX_SAFE_INTEGER) ||
          x.name.localeCompare(y.name),
      ),
  );
  const rest = $derived(rules.filter((module) => module.kind !== 'on-change'));
  /** The on-change rules with their place, which the list knows its rows by. */
  const rows = $derived(onChange.map((module, at): Placed => ({ at, module })));
  const lacks = $derived(rules.some((module) => module.unmet.length > 0));
  const fixable = $derived(rules.some((module) => module.unmet.some((need) => need.fixable)));

  // A set opens the panel afresh; a change's answer keeps it open, and its fresh rows end the
  // switches' waiting state.
  let shownId = $state<number | null>(null);
  $effect(() => {
    const setId = set?.id ?? null;
    if (setId === null) {
      open = false;
      shownId = null;
      return;
    }
    if (setId !== shownId) {
      shownId = setId;
      open = true;
      problem = null;
      status = null;
    }
    chosen = {};
  });

  function enabled(module: ProjectModuleView): boolean {
    return chosen[module.name] ?? module.enabled;
  }

  /** Turns a rule on or off in this project only (AUT-020); the row shows the choice at once,
   * a refusal puts the server's state back. */
  async function toggle(module: ProjectModuleView): Promise<void> {
    if (!set || switching !== null) return;
    const name = module.name;
    const on = !enabled(module);
    switching = name;
    chosen = { ...chosen, [name]: on };
    problem = null;
    try {
      await setRuleEnabled(set.id, project, name, on);
      status = on ? m.ruleOn() : m.ruleOff();
    } catch (error) {
      status = null;
      // A conflict is someone else's switch of the same rule: the list says which state won.
      problem =
        error instanceof ApiError && error.code === 'conflict'
          ? null
          : describeError(error).message;
    } finally {
      switching = null;
    }
    await onchanged();
    chosen = Object.fromEntries(Object.entries(chosen).filter(([key]) => key !== name));
  }

  /** The on-change rules by name with the one at `moving` right after `after` (`null`: the
   * first) — every rule once, the order the server stores (AUT-026). */
  function order(moving: number, after: number | null): string[] {
    const names = onChange.map((module) => module.name);
    const [name] = names.splice(moving, 1);
    if (name === undefined) return [];
    const at = after === null ? 0 : names.indexOf(onChange[after]?.name ?? '') + 1;
    names.splice(at, 0, name);
    return names;
  }

  /** The same with the rule placed last. */
  function orderLast(moving: number): string[] {
    const names = onChange.map((module) => module.name);
    const [name] = names.splice(moving, 1);
    return name === undefined ? [] : [...names, name];
  }

  /** A row was dropped: the rule at `moving` goes right after the one at `after` (`null`: first). */
  function move(moving: number, after: number | null): void {
    void saveOrder(order(moving, after));
  }

  async function saveOrder(names: string[]): Promise<void> {
    if (!set || names.length === 0) return;
    ordering = true;
    problem = null;
    try {
      await orderRuleSet(set.id, project, names);
      status = m.orderSaved();
    } catch (error) {
      status = null;
      problem = describeError(error).message;
    } finally {
      ordering = false;
    }
    await onchanged();
  }

  /** The auto-fix in this project (AUT-019): everything the rules lack and a fix can make. */
  async function fix(): Promise<void> {
    if (!set) return;
    fixing = true;
    problem = null;
    try {
      await fixRuleSetIn(set.id, project);
      status = a.fixedStatus();
    } catch (error) {
      status = null;
      problem = describeError(error).message;
    } finally {
      fixing = false;
    }
    await onchanged();
  }
</script>

{#snippet rule(module: ProjectModuleView, at: number)}
  {@const needs = module.unmet.length > 0}
  <div class="line">
    <code class="rule-name" id="{uid}-{module.name}">{module.name}</code>
    {#if at < 0}<Badge>{kindLabel(module.kind)}</Badge>{/if}
    <span class="actions">
      {#if at >= 0}
        <IconButton
          icon={ArrowUpToLine}
          label={m.toTop({ name: module.name })}
          disabled={!allowed || ordering || at === 0}
          onclick={() => void saveOrder(order(at, null))}
        />
        <IconButton
          icon={ArrowDownToLine}
          label={m.toBottom({ name: module.name })}
          disabled={!allowed || ordering || at === onChange.length - 1}
          onclick={() => void saveOrder(orderLast(at))}
        />
      {/if}
      <RuleSwitch
        checked={enabled(module)}
        labelledby="{uid}-{module.name}"
        describedby={needs ? `${uid}-${module.name}-note` : undefined}
        disabled={!allowed || switching !== null}
        title={!allowed ? m.noRights() : undefined}
        onclick={() => void toggle(module)}
      />
    </span>
  </div>
  {#if needs}
    <p id="{uid}-{module.name}-note" class="needs">
      {a.lacksIn({ changes: module.unmet.map(needText).join(', ') })}
    </p>
  {/if}
{/snippet}

{#if set}
  <Dialog bind:open side="end" size="lg" title={set.title} {onclose}>
    <div class="head">
      <p class="machine">{a.machineName({ name: set.machine_name })}</p>
      <div class="badges">
        {#if set.built_in}<Badge tone="info">{a.systemBadge()}</Badge>{/if}
        {#if set.modified}<Badge tone="warning">{a.modifiedBadge()}</Badge>{/if}
        {#if lacks}<Badge tone="danger">{a.needsBadge()}</Badge>{/if}
      </div>
    </div>

    {#if problem}<Notice tone="danger">{problem}</Notice>{/if}
    {#if status}<p class="status" role="status">{status}</p>{/if}

    <div class="bar">
      <h3 class="section">{a.rulesTab()}</h3>
      {#if allowed && fixable}
        <Button size="sm" loading={fixing} disabled={fixing} onclick={() => void fix()}>
          {a.fixAll()}
        </Button>
      {/if}
    </div>
    <p class="muted">{m.projectOnly()}</p>

    {#if rules.length === 0}
      <p class="muted">{a.noRules()}</p>
    {:else}
      {#if onChange.length > 0}
        <h3 class="section">{m.onChangeOrder()}</h3>
        <ReorderList
          items={rows}
          key={(row: Placed) => row.at}
          label={a.kindOnChange()}
          sortable={allowed}
          busy={ordering}
          onmove={move}
        >
          {#snippet row(row: Placed)}
            {@render rule(row.module, row.at)}
          {/snippet}
        </ReorderList>
      {/if}
      {#if rest.length > 0}
        <h3 class="section">{m.otherRules()}</h3>
        <ul class="rules" aria-label={m.otherRules()}>
          {#each rest as module (module.name)}
            <li>{@render rule(module, -1)}</li>
          {/each}
        </ul>
      {/if}
    {/if}
  </Dialog>
{/if}

<style>
  .head {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    margin-bottom: var(--space-4);
  }

  .machine {
    margin: 0;
    color: var(--color-text-muted);
    font-size: var(--text-sm);
    overflow-wrap: anywhere;
  }

  .badges {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-1);
  }

  .status {
    margin: 0 0 var(--space-2);
    color: var(--color-success);
    font-size: var(--text-sm);
  }

  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2) var(--space-3);
    margin-bottom: var(--space-2);
  }

  .section {
    margin: var(--space-4) 0 var(--space-2);
    font-size: var(--text-sm);
    font-weight: var(--weight-semibold);
  }

  .bar .section {
    margin: 0;
  }

  .muted {
    margin: 0;
    color: var(--color-text-muted);
    font-size: var(--text-sm);
  }

  .line {
    display: flex;
    flex: 1;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-1) var(--space-2);
    min-height: calc(var(--control-md) + var(--space-2));
    padding: var(--space-1) var(--space-3) var(--space-1) 0;
  }

  .rule-name {
    overflow-wrap: anywhere;
  }

  .actions {
    display: flex;
    flex: none;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-1);
    margin-inline-start: auto;
  }

  .needs {
    margin: 0;
    padding: 0 var(--space-3) var(--space-2) 0;
    color: var(--color-text-muted);
    font-size: var(--text-sm);
  }

  /* The rules that take no order: the same rows without the grip's column. */
  .rules {
    margin: 0;
    padding: 0;
    border: 1px solid var(--color-border);
    border-radius: var(--radius-lg);
    background: var(--color-surface);
    list-style: none;
  }

  .rules li {
    padding-inline-start: var(--space-2);
  }

  .rules li + li {
    border-top: 1px solid var(--color-border);
  }

  .rules :global(.needs) {
    padding-inline-start: var(--space-2);
  }
</style>
