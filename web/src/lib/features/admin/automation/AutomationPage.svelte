<script lang="ts">
  // The rule sets of the instance (AUT-024): rows with the count of attached projects and the
  // last update, badges (system, modified, added to new projects, needs setup), the filter all /
  // system / user-created and the name filter, a selection to download as packages (AUT-030)
  // and the upload of a package. A row's name opens the details panel. Rows wrap on phones;
  // selection is a visible checkbox, never a hover action (D-019).
  import Download from '@lucide/svelte/icons/download';
  import Plus from '@lucide/svelte/icons/plus';
  import Upload from '@lucide/svelte/icons/upload';
  import Workflow from '@lucide/svelte/icons/workflow';
  import { goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { untrack } from 'svelte';

  import type { RuleSetView } from '#lib/api/schema.gen.ts';
  import { getLocale } from '#lib/i18n/locale.svelte.ts';
  import { formatNumber } from '#lib/i18n/message.ts';
  import Time from '#lib/time/Time.svelte';
  import Button from '#lib/ui/Button.svelte';
  import EmptyState from '#lib/ui/EmptyState.svelte';
  import FileButton from '#lib/ui/FileButton.svelte';
  import PageHeader from '#lib/ui/PageHeader.svelte';
  import Select, { type SelectOption } from '#lib/ui/Select.svelte';
  import TextField from '#lib/ui/TextField.svelte';
  import { showError, toasts } from '#lib/ui/toast.svelte.ts';

  import Badge from './Badge.svelte';
  import CreateSetDialog from './CreateSetDialog.svelte';
  import * as m from './messages.ts';
  import RestoreDialog from './RestoreDialog.svelte';
  import SetPanel from './SetPanel.svelte';
  import {
    canImportSets,
    downloadSet,
    fetchRuleSets,
    importSet,
    type SetKind,
    setKind,
  } from './sets.ts';

  interface Props {
    /** The rule sets the caller may read, from the route's load. */
    sets: RuleSetView[];
    /** The search the page opened with (from the address). */
    query?: string;
    /** The kind of sets the page opened with (from the address). */
    kind?: SetKind;
    /** The search or the kind changed; the route keeps them in the address (UI-006). */
    onsearch?: (text: string, kind: SetKind) => void;
  }

  let { sets, query = '', kind = 'all', onsearch }: Props = $props();

  /** The rows as they stand: the route's list, then every change's answer. */
  let rows = $state.raw<RuleSetView[]>(untrack(() => sets));
  let text = $state(untrack(() => query));
  let shownKind = $state<string>(untrack(() => kind));
  let reported = untrack(() => ({ text: query.trim(), kind }));
  let selected = $state<number[]>([]);
  let opened = $state<number | null>(null);
  /** The modified built-ins the confirm dialog is about to reset (AUT-029). */
  let restoring = $state<number[]>([]);
  let restoreOpen = $state(false);
  let uploading = $state(false);
  let downloading = $state(false);
  let creating = $state(false);

  const openedSet = $derived(opened === null ? undefined : rows.find((row) => row.id === opened));
  const kinds = $derived<SelectOption[]>([
    { value: 'all', label: m.kindAll() },
    { value: 'system', label: m.kindSystem() },
    { value: 'custom', label: m.kindCustom() },
  ]);

  // The rows filter as the person types; the address follows a moment after typing stops and a
  // new kind at once (UI-006).
  const shown = $derived(
    rows.filter((set) => {
      const wanted = setKind(shownKind);
      const kindMatches = wanted === 'all' || (wanted === 'system') === set.built_in;
      return kindMatches && set.title.toLowerCase().includes(text.trim().toLowerCase());
    }),
  );

  /** Any modified built-in stands in the list: the «restore all» of AUT-029 appears. */
  const anyModified = $derived(rows.some((row) => row.built_in && row.modified));
  /** The chosen rows, and whether every one is a built-in the restore may reset. */
  const chosen = $derived(rows.filter((row) => selected.includes(row.id)));
  const chosenBuiltIns = $derived(chosen.filter((row) => row.built_in));

  /** The restore went through (AUT-029): the list reloads, the toast says how many. */
  async function restored(ids: number[]): Promise<void> {
    selected = [];
    try {
      rows = await fetchRuleSets();
      toasts.show({
        tone: 'success',
        message:
          ids.length === 1
            ? m.restoreToast()
            : m.restoreToastMany({ count: formatNumber(getLocale(), ids.length) }),
      });
    } catch (error) {
      showError(error);
    }
  }

  $effect(() => {
    const typed = text.trim();
    const wanted = setKind(shownKind);
    const changedKind = wanted !== reported.kind;
    const timer = setTimeout(
      () => {
        if (typed !== reported.text || changedKind) {
          reported = { text: typed, kind: wanted };
          onsearch?.(typed, wanted);
        }
      },
      changedKind ? 0 : 250,
    );
    return () => {
      clearTimeout(timer);
    };
  });

  function toggle(id: number, on: boolean): void {
    selected = on ? [...selected, id] : selected.filter((other) => other !== id);
  }

  /** A change's answer takes the row's place; a new set joins the list. */
  function replace(view: RuleSetView): void {
    rows = rows.some((row) => row.id === view.id)
      ? rows.map((row) => (row.id === view.id ? view : row))
      : [view, ...rows];
  }

  /** The upload imports the package (AUT-030); its toast opens the set to attach it. */
  async function upload(files: File[]): Promise<void> {
    const file = files[0];
    if (!file) return;
    uploading = true;
    try {
      const view = await importSet(file);
      replace(view);
      toasts.show({
        tone: 'success',
        message: m.imported({ name: view.title }),
        action: {
          label: m.open(),
          run: () => {
            opened = view.id;
          },
        },
      });
    } catch (error) {
      showError(error);
    } finally {
      uploading = false;
    }
  }

  /** Each chosen set as its own package: one archive is one rule set (AUT-030). */
  async function download(): Promise<void> {
    downloading = true;
    try {
      for (const id of selected) await downloadSet(id);
      toasts.show({
        tone: 'success',
        message:
          selected.length === 1
            ? m.downloadedOne()
            : m.downloadedMany({ count: formatNumber(getLocale(), selected.length) }),
      });
      selected = [];
    } catch (error) {
      showError(error);
    } finally {
      downloading = false;
    }
  }
</script>

<PageHeader title={m.automation()}>
  {#snippet actions()}
    {#if canImportSets()}
      <Button icon={Plus} onclick={() => (creating = true)}>
        {m.createSet()}
      </Button>
    {/if}
    {#if canImportSets()}
      <FileButton
        accept=".zip,application/zip"
        icon={Upload}
        loading={uploading}
        onfiles={(files: File[]) => {
          void upload(files);
        }}
      >
        {m.uploadPackage()}
      </FileButton>
    {/if}
  {/snippet}
</PageHeader>

<div class="page">
  <p class="intro">{m.intro()}</p>

  <div class="tools">
    <TextField
      class="search"
      label={m.findSets()}
      type="search"
      bind:value={text}
      autocomplete="off"
      spellcheck="false"
    />
    <Select class="kind" label={m.showKind()} options={kinds} bind:value={shownKind} />
    {#if canImportSets() && anyModified}
      <Button
        class="restore-all"
        variant="ghost"
        size="sm"
        onclick={() => {
          restoring = rows.filter((row) => row.built_in && row.modified).map((row) => row.id);
          restoreOpen = true;
        }}
      >
        {m.restoreAll()}
      </Button>
    {/if}
  </div>

  {#if selected.length > 0}
    <div class="selection" role="group" aria-label={m.selection()}>
      <span class="count" aria-live="polite">
        {m.selectedCount({ count: formatNumber(getLocale(), selected.length) })}
      </span>
      <div class="selection-actions">
        <Button
          variant="ghost"
          onclick={() => {
            selected = [];
          }}
        >
          {m.clearSelection()}
        </Button>
        <Button
          icon={Download}
          loading={downloading}
          disabled={downloading}
          onclick={() => {
            void download();
          }}
        >
          {m.download()}
        </Button>
        {#if chosenBuiltIns.length === chosen.length}
          <Button
            onclick={() => {
              restoring = chosenBuiltIns.map((row) => row.id);
              restoreOpen = true;
            }}
          >
            {m.restoreSelected()}
          </Button>
        {/if}
      </div>
    </div>
  {/if}

  {#if shown.length === 0}
    <EmptyState
      icon={Workflow}
      title={m.noSetsFound()}
      description={m.noSetsFoundText()}
      level={2}
    />
  {:else}
    <ul class="list" aria-label={m.setList()}>
      {#each shown as set (set.id)}
        <li class="set">
          <div class="select">
            <label class="check">
              <input
                type="checkbox"
                aria-label={m.selectSet({ name: set.title })}
                checked={selected.includes(set.id)}
                onchange={(event) => {
                  toggle(set.id, event.currentTarget.checked);
                }}
              />
            </label>
          </div>
          <div class="text">
            <div class="title">
              <button
                type="button"
                class="name"
                onclick={() => {
                  opened = set.id;
                }}
              >
                {set.title}
              </button>
              <a
                class="edit"
                href={resolve('/(app)/admin/automation/[id]', { id: String(set.id) })}
              >
                {m.openEditor()}
              </a>
              {#if set.built_in}<Badge tone="info">{m.systemBadge()}</Badge>{/if}
              {#if set.modified}<Badge tone="warning">{m.modifiedBadge()}</Badge>{/if}
              {#if set.auto_attach}<Badge>{m.autoAttachBadge()}</Badge>{/if}
              {#if set.needs.length > 0}<Badge tone="danger">{m.needsBadge()}</Badge>{/if}
            </div>
            <div class="meta">
              <span>
                {#if set.attached.length === 0}
                  {m.noProjects()}
                {:else}
                  {m.projectsCount({ count: formatNumber(getLocale(), set.attached.length) })}
                {/if}
              </span>
              <span>{m.lastUpdated()} <Time value={set.updated_at} /></span>
            </div>
          </div>
        </li>
      {/each}
    </ul>
  {/if}
</div>

<CreateSetDialog
  bind:open={creating}
  oncreated={(set: RuleSetView) =>
    void goto(resolve('/(app)/admin/automation/[id]', { id: String(set.id) }))}
/>

<SetPanel
  set={openedSet}
  onchanged={replace}
  oncopied={replace}
  onclose={() => {
    opened = null;
  }}
/>

{#if restoring.length > 0}
  <RestoreDialog
    bind:open={restoreOpen}
    sets={rows.filter((row) => restoring.includes(row.id))}
    onrestored={(ids: number[]) => {
      restoring = [];
      void restored(ids);
    }}
  />
{/if}

<style>
  .page {
    display: flex;
    flex-direction: column;
    gap: var(--space-4);
    padding: var(--space-2) var(--space-6) var(--space-12);
  }

  .intro {
    max-width: 44rem;
    color: var(--color-text-muted);
  }

  .tools {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    gap: var(--space-3) var(--space-4);
  }

  .tools :global(.search) {
    flex: 1 1 18rem;
    max-width: 24rem;
  }

  .tools :global(.kind) {
    flex: 0 1 14rem;
  }

  .selection {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2) var(--space-4);
    padding: var(--space-2) var(--space-2) var(--space-2) var(--space-4);
    border-radius: var(--radius-lg);
    background: var(--color-selected);
  }

  .count {
    font-weight: var(--weight-medium);
    font-variant-numeric: tabular-nums;
  }

  .selection-actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  .list {
    margin: 0;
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

  @media (pointer: coarse) {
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

  /* The name reads as a link: it opens the set's details. */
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

  @media (width < 48rem) {
    .page {
      padding: var(--space-2) var(--space-4) var(--space-8);
    }

    .set {
      padding-right: var(--space-3);
    }
  }
  .set .edit {
    display: inline-flex;
    align-items: center;
    min-height: var(--control-md);
    color: var(--color-link);
    font-size: var(--text-sm);
  }
</style>
