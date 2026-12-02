<script lang="ts">
  import Plus from '@lucide/svelte/icons/plus';
  import Upload from '@lucide/svelte/icons/upload';
  import Workflow from '@lucide/svelte/icons/workflow';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { onMount } from 'svelte';

  import type { Project, ProjectRuleSetView, RuleSetView } from '#lib/api/schema.gen.ts';
  // By file, not through the administration barrel: that one imports the projects barrel.
  import Badge from '#lib/features/admin/automation/Badge.svelte';
  import CreateSetDialog from '#lib/features/admin/automation/CreateSetDialog.svelte';
  import * as a from '#lib/features/admin/automation/messages.ts';
  import { canImportSets, importSet } from '#lib/features/admin/automation/sets.ts';
  import RestoreDialog from '#lib/features/admin/automation/RestoreDialog.svelte';
  import { getLocale } from '#lib/i18n/locale.svelte.ts';
  import { formatNumber } from '#lib/i18n/message.ts';
  import Time from '#lib/time/Time.svelte';
  import Button from '#lib/ui/Button.svelte';
  import EmptyState from '#lib/ui/EmptyState.svelte';
  import ErrorState from '#lib/ui/ErrorState.svelte';
  import FileButton from '#lib/ui/FileButton.svelte';
  import Spinner from '#lib/ui/Spinner.svelte';
  import { showError, toasts } from '#lib/ui/toast.svelte.ts';

  import * as m from './messages.ts';
  import AttachSetDialog from './AttachSetDialog.svelte';
  import SetRules from './SetRules.svelte';
  import { attachRuleSet, detachRuleSet, fetchProjectSets } from './sets.ts';

  // The rule sets attached to the project (AUT-025): rows with a visible checkbox to choose some
  // for detaching (D-019), the name that opens the set's rules, badges and the last update. Above
  // them, the ways to add a set: create one — empty; its rules are written in the script editor,
  // which opens on the answer (AUT-112) — attach an existing one, upload a package — imported
  // and attached at once (AUT-030). There is no save: every change takes effect at once (AUT-028), and the
  // group asks for its list again. The pieces a rule set shares with the administration list come
  // from there.
  interface Props {
    project: Project;
    /** The person may change the project's settings; the tools and the checkboxes follow it. */
    allowed: boolean;
  }

  let { project, allowed }: Props = $props();

  const uid = $props.id();
  /** The attached sets; `null` before the first load. `failed` holds the error of the last try. */
  let sets = $state.raw<ProjectRuleSetView[] | null>(null);
  let failed = $state<unknown>(null);
  let selected = $state<number[]>([]);
  /** The set whose rules are open; `null` closes the panel. */
  let opened = $state<number | null>(null);
  /** The modified built-in the restore confirm names (AUT-029). */
  let restoring = $state<ProjectRuleSetView | null>(null);
  let restoreOpen = $state(false);
  let creating = $state(false);
  let attaching = $state(false);
  let uploading = $state(false);
  let detaching = $state(false);

  const shown = $derived(sets?.find((set) => set.id === opened));
  const chosen = $derived(sets?.filter((set) => selected.includes(set.id)) ?? []);

  async function load(): Promise<void> {
    failed = null;
    try {
      const answer = await fetchProjectSets(project.id);
      sets = answer.items;
      // A set that left the project leaves the selection too.
      selected = selected.filter((id) => answer.items.some((set) => set.id === id));
    } catch (error) {
      failed = error;
    }
  }

  onMount(() => {
    void load();
  });

  function count(total: number): string {
    return formatNumber(getLocale(), total);
  }

  function toggle(id: number, on: boolean): void {
    selected = on ? [...selected, id] : selected.filter((other) => other !== id);
  }

  /** Attaches the chosen sets one by one; a refusal of one does not stop the others. */
  async function attach(ids: number[]): Promise<void> {
    attaching = false;
    let done = 0;
    for (const id of ids) {
      try {
        await attachRuleSet(id, project.id);
        done += 1;
      } catch (error) {
        showError(error);
      }
    }
    if (done === 1) toasts.show({ tone: 'success', message: a.attachedStatus() });
    else if (done > 1) {
      toasts.show({ tone: 'success', message: m.attachedMany({ count: count(done) }) });
    }
    await load();
  }

  async function detach(): Promise<void> {
    detaching = true;
    let done = 0;
    for (const id of selected) {
      try {
        await detachRuleSet(id, project.id);
        done += 1;
      } catch (error) {
        showError(error);
      }
    }
    selected = [];
    await load();
    if (done === 1) toasts.show({ tone: 'success', message: a.detachedStatus() });
    else if (done > 1) {
      toasts.show({ tone: 'success', message: m.detachedMany({ count: count(done) }) });
    }
    detaching = false;
  }

  /** The upload imports the package and attaches its set at once (AUT-025, AUT-030). A package
   * whose set cannot attach stays imported: the error says why, the list stays as it was. */
  async function upload(files: File[]): Promise<void> {
    const file = files[0];
    if (!file) return;
    uploading = true;
    try {
      const view = await importSet(file);
      if (!view.attached.includes(project.id)) await attachRuleSet(view.id, project.id);
      toasts.show({ tone: 'success', message: m.importedAttached({ name: view.title }) });
    } catch (error) {
      showError(error);
    } finally {
      uploading = false;
    }
    await load();
  }
</script>

<section class="group" aria-labelledby="{uid}-title">
  <div class="head">
    <div class="heading">
      <h2 id="{uid}-title" class="group-title">{m.setsTitle()}</h2>
      <p class="lead">{m.setsLead()}</p>
    </div>
    {#if allowed}
      <div class="tools">
        {#if canImportSets()}
          <Button icon={Plus} onclick={() => (creating = true)}>{a.createSet()}</Button>
        {/if}
        <Button icon={Plus} onclick={() => (attaching = true)}>{m.attachSet()}</Button>
        {#if canImportSets()}
          <FileButton
            accept=".zip,application/zip"
            icon={Upload}
            loading={uploading}
            onfiles={(files: File[]) => void upload(files)}
          >
            {a.uploadPackage()}
          </FileButton>
        {/if}
      </div>
    {/if}
  </div>

  {#if failed !== null}
    <ErrorState error={failed} level={3} onretry={load} />
  {:else if sets === null}
    <div class="loading"><Spinner /></div>
  {:else if sets.length === 0}
    <EmptyState icon={Workflow} title={m.noSets()} description={m.noSetsText()} level={3} />
  {:else}
    {#if chosen.length > 0}
      <div class="selection" role="group" aria-label={a.selection()}>
        <span class="count" aria-live="polite">
          {a.selectedCount({ count: count(chosen.length) })}
        </span>
        <div class="actions">
          <Button variant="ghost" disabled={detaching} onclick={() => (selected = [])}>
            {a.clearSelection()}
          </Button>
          <Button
            variant="danger"
            loading={detaching}
            disabled={detaching}
            onclick={() => void detach()}
          >
            {m.detachSets()}
          </Button>
        </div>
      </div>
    {/if}
    <ul class="list" aria-label={m.attachedSets()}>
      {#each sets as set (set.id)}
        {@const rules = set.modules.filter((module) => module.kind !== 'helper').length}
        {@const lacks = set.modules.some((module) => module.unmet.length > 0)}
        <li class="set">
          {#if allowed}
            <div class="select">
              <label class="check">
                <input
                  type="checkbox"
                  aria-label={a.selectSet({ name: set.title })}
                  checked={selected.includes(set.id)}
                  onchange={(event) => toggle(set.id, event.currentTarget.checked)}
                />
              </label>
            </div>
          {/if}
          <div class="text">
            <div class="title">
              <button type="button" class="name" onclick={() => (opened = set.id)}>
                {set.title}
              </button>
              {#if set.built_in}<Badge tone="info">{a.systemBadge()}</Badge>{/if}
              {#if set.modified}<Badge tone="warning">{a.modifiedBadge()}</Badge>{/if}
              {#if lacks}<Badge tone="danger">{a.needsBadge()}</Badge>{/if}
              {#if set.modified && allowed}
                <button
                  type="button"
                  class="restore"
                  onclick={() => {
                    restoring = set;
                    restoreOpen = true;
                  }}
                >
                  {a.restore()}
                </button>
              {/if}
            </div>
            <div class="meta">
              <span>{m.rulesCount({ count: count(rules) })}</span>
              <span>{a.lastUpdated()} <Time value={set.updated_at} /></span>
            </div>
          </div>
        </li>
      {/each}
    </ul>
  {/if}
</section>

<CreateSetDialog
  bind:open={creating}
  oncreated={(set: RuleSetView) =>
    void goto(resolve('/(app)/admin/automation/[id]', { id: String(set.id) }))}
/>

<AttachSetDialog
  open={attaching}
  attached={sets?.map((set) => set.id) ?? []}
  onattach={(ids: number[]) => void attach(ids)}
  onclose={() => (attaching = false)}
/>

{#if restoring}
  <RestoreDialog
    bind:open={restoreOpen}
    sets={[restoring]}
    onrestored={() => {
      restoring = null;
      void load();
    }}
  />
{/if}

<SetRules
  project={project.id}
  set={shown}
  {allowed}
  onchanged={load}
  onclose={() => (opened = null)}
/>

<style>
  .group {
    margin: 0 var(--space-4) var(--space-6);
  }

  .restore {
    display: inline-flex;
    align-items: center;
    min-height: var(--control-md);
    border: none;
    background: none;
    padding: 0;
    color: var(--color-text-muted);
    font-size: var(--text-sm);
    text-decoration: underline;
    cursor: pointer;
  }

  .restore:hover {
    color: var(--color-text);
  }

  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    justify-content: space-between;
    gap: var(--space-3) var(--space-4);
  }

  .heading {
    flex: 1 1 16rem;
    min-width: 0;
  }

  .group-title {
    margin: var(--space-6) 0 0;
    font-size: var(--text-lg);
  }

  .lead {
    max-width: 44rem;
    margin: var(--space-1) 0 0;
    color: var(--color-text-muted);
  }

  /* May grow narrower than its buttons, so they wrap on a phone: a row wider than the screen
     scales the whole page down and nothing can be hit where it looks. */
  .tools {
    display: flex;
    flex: 0 1 auto;
    min-width: 0;
    flex-wrap: wrap;
    gap: var(--space-3);
    margin-top: var(--space-6);
  }

  .loading {
    display: flex;
    justify-content: center;
    padding: var(--space-8);
  }

  .selection {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2) var(--space-4);
    margin-top: var(--space-4);
    padding: var(--space-2) var(--space-2) var(--space-2) var(--space-4);
    border-radius: var(--radius-lg);
    background: var(--color-selected);
  }

  .count {
    font-weight: var(--weight-medium);
    font-variant-numeric: tabular-nums;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  .list {
    margin: var(--space-4) 0 0;
    padding: 0;
    border: 1px solid var(--color-border);
    border-radius: var(--radius-lg);
    background: var(--color-surface);
    list-style: none;
  }

  .set {
    display: flex;
    align-items: flex-start;
    gap: var(--space-1);
    padding: var(--space-2) var(--space-4) var(--space-3) var(--space-2);
  }

  .set + .set {
    border-top: 1px solid var(--color-border);
  }

  .select {
    flex: none;
    width: var(--control-md);
  }

  /* The whole square around the checkbox is the target. */
  .check {
    display: flex;
    align-items: center;
    justify-content: center;
    width: var(--control-md);
    height: var(--control-md);
    cursor: pointer;
  }

  .check input {
    width: 1rem;
    height: 1rem;
    margin: 0;
    accent-color: var(--color-ink);
  }

  .text {
    display: flex;
    flex: 1;
    flex-direction: column;
    gap: var(--space-1);
    min-width: 0;
    padding-left: var(--space-2);
  }

  .title {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-1) var(--space-2);
  }

  /* The name reads as a link: it opens the set's rules. */
  .name {
    display: inline-flex;
    align-items: center;
    min-height: var(--control-md);
    padding: 0;
    border: 0;
    background: none;
    color: var(--color-text);
    font: inherit;
    font-weight: var(--weight-medium);
    text-align: start;
    overflow-wrap: anywhere;
    cursor: pointer;
  }

  .name:hover {
    color: var(--color-link);
    text-decoration: underline;
  }

  .meta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-1) var(--space-3);
    color: var(--color-text-muted);
    font-size: var(--text-sm);
  }

  @media (pointer: coarse) {
    .check {
      width: 2.75rem;
      height: 2.75rem;
    }

    .check input {
      width: 1.25rem;
      height: 1.25rem;
    }

    /* A short name alone is too narrow a target (§11). */
    .name {
      min-width: 2.75rem;
      min-height: 2.75rem;
    }
  }

  @media (width < 48rem) {
    .set {
      padding-right: var(--space-3);
    }
  }
</style>
