<script lang="ts">
  // The auto-fix of a rule set (AUT-019): what its rules lack, per project — a project and each
  // of its changes can be unchecked — created in one go; what stays manual is said, not hidden.
  // Problems are said inside the dialog (design §9).
  import type { Project, RuleSetView } from '#lib/api/schema.gen.ts';
  import * as common from '#lib/i18n/messages/common.ts';
  import { store } from '#lib/store/index.ts';
  import Button from '#lib/ui/Button.svelte';
  import Checkbox from '#lib/ui/Checkbox.svelte';
  import Dialog from '#lib/ui/Dialog.svelte';
  import Notice from '#lib/ui/Notice.svelte';
  import { describeError } from '#lib/ui/toast.svelte.ts';

  import * as m from './messages.ts';
  import { fixGroups, type FixGroup } from './needs.ts';
  import { fixSet } from './sets.ts';

  interface Props {
    open?: boolean;
    set?: RuleSetView;
    /** Only this project's changes; every project when absent. */
    project?: number | null;
    /** A change's answer: the set as it stands now. */
    onchanged: (set: RuleSetView) => void;
    /** The fix is done. */
    onfixed?: () => void;
    onclose?: () => void;
  }

  let {
    open = $bindable(false),
    set,
    project = null,
    onchanged,
    onfixed,
    onclose,
  }: Props = $props();

  /** The change event of a checkbox. */
  type Checked = Event & { currentTarget: EventTarget & HTMLInputElement };

  // What to create, per project.
  const groups = $derived(fixGroups(set ?? { needs: [] }, project));

  // The changes left out by the person.
  let skipped = $state<string[]>([]);
  let busy = $state(false);
  let problem = $state<string | null>(null);
  // The projects' names.
  let projects = $state.raw<Partial<Record<number, Project | null>>>({});

  // Every change is taken again at each opening.
  $effect(() => {
    if (open) {
      skipped = [];
      problem = null;
    }
  });

  $effect(() => {
    if (!open) return;
    let current = true;
    for (const group of groups) {
      const projectId = group.project;
      if (projects[projectId] !== undefined) continue;
      store.ensureEntity('project', projectId, { form: 'full', staleTimeMs: 60_000 }).then(
        (found) => {
          if (current) projects = { ...projects, [projectId]: found.current ?? null };
        },
        () => {
          if (current) projects = { ...projects, [projectId]: null };
        },
      );
    }
    return () => {
      current = false;
    };
  });

  const at = (projectId: number, key: string): string => `${String(projectId)}:${key}`;
  const skippedChange = (projectId: number, key: string): boolean =>
    skipped.includes(at(projectId, key));

  function skip(projectId: number, key: string, on: boolean): void {
    const name = at(projectId, key);
    skipped = on ? [...skipped, name] : skipped.filter((other) => other !== name);
  }

  function skipAll(group: FixGroup, on: boolean): void {
    const names = group.changes.map((change) => at(group.project, change.key));
    const rest = skipped.filter((other) => !names.includes(other));
    skipped = on ? [...rest, ...names] : rest;
  }

  const chosenCount = $derived(
    groups.reduce(
      (count, group) =>
        group.allowed
          ? count +
            group.changes.filter((change) => !skippedChange(group.project, change.key)).length
          : count,
      0,
    ),
  );

  async function create(): Promise<void> {
    if (!set) return;
    const setId = set.id;
    busy = true;
    problem = null;
    for (const group of groups) {
      if (!group.allowed) continue;
      const keys = group.changes
        .filter((change) => !skippedChange(group.project, change.key))
        .map((change) => change.key);
      if (keys.length === 0) continue;
      try {
        onchanged(await fixSet(setId, group.project, keys));
      } catch (error) {
        problem = describeError(error).message;
        busy = false;
        return;
      }
    }
    busy = false;
    open = false;
    onfixed?.();
  }
</script>

<Dialog bind:open size="lg" title={m.fixTitle()} description={m.fixDescription()} {onclose}>
  {#if problem}<Notice tone="danger">{problem}</Notice>{/if}
  {#if groups.every((group) => group.changes.length === 0)}
    <p class="muted">{m.nothingToCreate()}</p>
  {/if}
  <ul class="groups">
    {#each groups as group (group.project)}
      {@const kept = group.changes.filter(
        (change) => !skippedChange(group.project, change.key),
      ).length}
      {@const name = projects[group.project]?.name ?? `#${String(group.project)}`}
      <li>
        {#if group.changes.length > 0}
          <Checkbox
            class="project"
            label={name}
            checked={kept === group.changes.length}
            disabled={!group.allowed || busy}
            onchange={(event: Checked) => skipAll(group, !event.currentTarget.checked)}
          />
          <ul class="changes">
            {#each group.changes as change (change.key)}
              <li>
                <Checkbox
                  label={change.text}
                  checked={!skippedChange(group.project, change.key)}
                  disabled={!group.allowed || busy}
                  onchange={(event: Checked) =>
                    skip(group.project, change.key, !event.currentTarget.checked)}
                />
              </li>
            {/each}
          </ul>
        {:else}
          <p class="project">{name}</p>
        {/if}
        {#if !group.allowed}<p class="muted">{m.noRightToFix()}</p>{/if}
        {#if group.manual.length > 0}
          <p class="muted">{m.manualLeft({ changes: group.manual.join(', ') })}</p>
        {/if}
      </li>
    {/each}
  </ul>
  {#snippet footer()}
    <Button
      variant="primary"
      loading={busy}
      disabled={chosenCount === 0}
      onclick={() => {
        void create();
      }}
    >
      {m.createFixes()}
    </Button>
    <Button
      variant="ghost"
      disabled={busy}
      onclick={() => {
        open = false;
      }}
    >
      {common.cancel()}
    </Button>
  {/snippet}
</Dialog>

<style>
  .groups {
    display: flex;
    flex-direction: column;
    gap: var(--space-4);
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .groups > li {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
  }

  .groups > li + li {
    padding-top: var(--space-4);
    border-top: 1px solid var(--color-border);
  }

  .project {
    font-weight: var(--weight-medium);
  }

  .changes {
    display: flex;
    flex-direction: column;
    margin: 0;
    padding: 0 0 0 var(--space-5);
    list-style: none;
  }

  .muted {
    margin: 0;
    color: var(--color-text-muted);
    font-size: var(--text-sm);
    overflow-wrap: anywhere;
  }
</style>
