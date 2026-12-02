<script lang="ts">
  // The details panel of a rule set (AUT-024): a side panel (a tall sheet on phones) with two
  // pages. «Проекты» — the attached projects with what they still lack (AUT-018), attaching and
  // detaching (AUT-020) and the new-projects flag (AUT-021). «Правила» — each rule with the
  // projects it needs setup in, what they lack and a fix (AUT-019). What happened is said inside
  // the panel: a toast sits behind the modal layer (design §9).
  import Plus from '@lucide/svelte/icons/plus';
  import { tick } from 'svelte';

  import type { Project, RuleSetView } from '#lib/api/schema.gen.ts';
  import { findProjects, ProjectLabel } from '#lib/features/projects/index.ts';
  import * as common from '#lib/i18n/messages/common.ts';
  import { can } from '#lib/session/index.ts';
  import { store } from '#lib/store/index.ts';
  import Button from '#lib/ui/Button.svelte';
  import Checkbox from '#lib/ui/Checkbox.svelte';
  import Dialog from '#lib/ui/Dialog.svelte';
  import Notice from '#lib/ui/Notice.svelte';
  import OptionList from '#lib/ui/OptionList.svelte';
  import { describeError } from '#lib/ui/toast.svelte.ts';

  import Badge from './Badge.svelte';
  import FixDialog from './FixDialog.svelte';
  import * as m from './messages.ts';
  import { changesOf, kindLabel } from './needs.ts';
  import RestoreDialog from './RestoreDialog.svelte';
  import {
    attachSet,
    canChangeAttachment,
    copySet,
    detachSet,
    fetchRuleSet,
    fixSet,
    setAutoAttach,
  } from './sets.ts';

  interface Props {
    /** The set whose details are open; `undefined` closes the panel. */
    set: RuleSetView | undefined;
    /** A change's answer: the set as it stands now. */
    onchanged: (set: RuleSetView) => void;
    /** A copy of a built-in set exists now (AUT-029): it joins the caller's list. */
    oncopied?: (set: RuleSetView) => void;
    onclose: () => void;
  }

  let { set, onchanged, oncopied, onclose }: Props = $props();

  /** The change event of a checkbox. */
  type Checked = Event & { currentTarget: EventTarget & HTMLInputElement };

  let open = $state(false);
  let page = $state<'projects' | 'rules'>('projects');
  let problem = $state<string | null>(null);
  let status = $state<string | null>(null);

  // The new-projects flag (AUT-021): the person's choice while it saves.
  let flag = $state<boolean | null>(null);
  let savingFlag = $state(false);

  // Attaching (AUT-020): the projects the person may change.
  let attaching = $state(false);
  let search = $state('');
  let candidates = $state.raw<Project[]>([]);
  let searching = $state(false);
  let chosen = $state<number[]>([]);
  let attachingBusy = $state(false);
  let detaching = $state<number | null>(null);
  let fixingIn = $state<number | null>(null);
  // The auto-fix dialog (AUT-019).
  let fixing = $state(false);
  // The restore confirm (AUT-029) and the copy a built-in edit suggests.
  let restoring = $state(false);
  let copying = $state(false);

  /** Copies the built-in set under a new machine name (AUT-029's suggestion before an edit). */
  async function copy(): Promise<void> {
    if (!set) return;
    copying = true;
    problem = null;
    try {
      const made = await copySet(set, `${set.machine_name}-copy`);
      oncopied?.(made);
      status = m.copiedToast({ name: made.title });
    } catch (error) {
      report(error);
    } finally {
      copying = false;
    }
  }

  // The attached projects by ID: their names and whether they are archived.
  let projects = $state.raw<Partial<Record<number, Project | null>>>({});

  // A set opens the panel afresh; a change's answer keeps it as it is.
  let shownId = $state<number | null>(null);
  $effect(() => {
    const setId = set?.id ?? null;
    if (setId === null) {
      open = false;
      shownId = null;
      return;
    }
    if (setId === shownId) return;
    shownId = setId;
    open = true;
    page = 'projects';
    problem = null;
    status = null;
  });

  $effect(() => {
    const attached = set?.attached ?? [];
    let current = true;
    for (const projectId of attached) {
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

  // The picker's options: a search a moment after typing stops.
  $effect(() => {
    if (!attaching) return;
    const typed = search.trim();
    let current = true;
    const timer = setTimeout(() => {
      searching = true;
      findProjects(typed).then(
        (found) => {
          if (!current) return;
          candidates = found.items;
          searching = false;
        },
        (error: unknown) => {
          if (!current) return;
          problem = describeError(error).message;
          searching = false;
        },
      );
    }, 250);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  });

  const offered = $derived(
    candidates.filter(
      (project) => canChangeAttachment(project.id) && !set?.attached.includes(project.id),
    ),
  );
  const fixableSomewhere = $derived(
    (set?.needs ?? []).some(
      (need) => canChangeAttachment(need.project) && need.unmet.some((unmet) => unmet.fixable),
    ),
  );

  function report(error: unknown): void {
    problem = describeError(error).message;
  }

  async function setFlag(on: boolean): Promise<void> {
    if (!set) return;
    const setId = set.id;
    flag = on;
    savingFlag = true;
    problem = null;
    try {
      onchanged(await setAutoAttach(setId, on));
      status = on ? m.autoAttachOn() : m.autoAttachOff();
    } catch (error) {
      report(error);
    } finally {
      flag = null;
      savingFlag = false;
    }
  }

  function choose(projectId: number, on: boolean): void {
    chosen = on ? [...chosen, projectId] : chosen.filter((other) => other !== projectId);
  }

  async function attach(): Promise<void> {
    if (!set || chosen.length === 0) return;
    const setId = set.id;
    attachingBusy = true;
    problem = null;
    try {
      for (const projectId of chosen) onchanged(await attachSet(setId, projectId));
      chosen = [];
      attaching = false;
      search = '';
      status = m.attachedStatus();
    } catch (error) {
      report(error);
    } finally {
      attachingBusy = false;
    }
  }

  async function detach(projectId: number): Promise<void> {
    if (!set) return;
    const setId = set.id;
    detaching = projectId;
    problem = null;
    try {
      onchanged(await detachSet(setId, projectId));
      status = m.detachedStatus();
    } catch (error) {
      report(error);
    } finally {
      detaching = null;
    }
  }

  /** A rule's fix in one project (AUT-019): everything fixable there. */
  async function fix(projectId: number): Promise<void> {
    if (!set) return;
    const setId = set.id;
    fixingIn = projectId;
    problem = null;
    try {
      onchanged(await fixSet(setId, projectId, null));
      status = m.fixedStatus();
    } catch (error) {
      report(error);
    } finally {
      fixingIn = null;
    }
  }

  // The tab strip: the arrows move between the tabs and select them (design §7).
  async function tabKey(event: KeyboardEvent, from: 'projects' | 'rules'): Promise<void> {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    event.preventDefault();
    page = from === 'projects' ? 'rules' : 'projects';
    await tick();
    const wanted = page === 'projects' ? 'tab-projects' : 'tab-rules';
    document.getElementById(`${String(set?.id)}-${wanted}`)?.focus();
  }

  function archived(projectId: number): boolean {
    const project = projects[projectId];
    return project !== undefined && project !== null && project.archived_at !== null;
  }
</script>

{#if set}
  <Dialog bind:open side="end" size="lg" title={set.title} {onclose}>
    <div class="head">
      <p class="machine">{m.machineName({ name: set.machine_name })}</p>
      <div class="badges">
        {#if set.built_in}<Badge tone="info">{m.systemBadge()}</Badge>{/if}
        {#if set.modified}<Badge tone="warning">{m.modifiedBadge()}</Badge>{/if}
        {#if set.auto_attach}<Badge>{m.autoAttachBadge()}</Badge>{/if}
        {#if set.needs.length > 0}<Badge tone="danger">{m.needsBadge()}</Badge>{/if}
      </div>
      {#if set.built_in && set.can_update}
        <div class="builtin-tools">
          <p class="hint">{m.copyHint()}</p>
          <div class="hint-actions">
            <Button size="sm" variant="ghost" loading={copying} disabled={copying} onclick={copy}>
              {m.copySet()}
            </Button>
            {#if set.modified}
              <Button size="sm" variant="ghost" onclick={() => (restoring = true)}>
                {m.restore()}
              </Button>
            {/if}
          </div>
        </div>
      {/if}
    </div>

    {#if problem}<Notice tone="danger">{problem}</Notice>{/if}
    {#if status}<p class="status" role="status">{status}</p>{/if}

    <div class="tabs">
      <div class="tablist" role="tablist" aria-label={m.panelTabs()}>
        <button
          type="button"
          role="tab"
          id="{set.id}-tab-projects"
          class="tab"
          aria-selected={page === 'projects'}
          aria-controls="{set.id}-page-projects"
          tabindex={page === 'projects' ? 0 : -1}
          onclick={() => {
            page = 'projects';
          }}
          onkeydown={(event) => tabKey(event, 'projects')}
        >
          {m.projectsTab()}
        </button>
        <button
          type="button"
          role="tab"
          id="{set.id}-tab-rules"
          class="tab"
          aria-selected={page === 'rules'}
          aria-controls="{set.id}-page-rules"
          tabindex={page === 'rules' ? 0 : -1}
          onclick={() => {
            page = 'rules';
          }}
          onkeydown={(event) => tabKey(event, 'rules')}
        >
          {m.rulesTab()}
          {#if set.needs.length > 0}<Badge tone="danger">{m.needsBadge()}</Badge>{/if}
        </button>
      </div>
      {#if fixableSomewhere}
        <Button
          size="sm"
          onclick={() => {
            fixing = true;
          }}
        >
          {m.fixAll()}
        </Button>
      {/if}
    </div>

    <div
      role="tabpanel"
      id="{set.id}-page-projects"
      aria-labelledby="{set.id}-tab-projects"
      hidden={page !== 'projects'}
    >
      {#if can('system.write')}
        <Checkbox
          label={m.autoAttachLabel()}
          hint={m.autoAttachHint()}
          checked={flag ?? set.auto_attach}
          disabled={savingFlag || !set.can_update}
          onchange={(event: Checked) => {
            void setFlag(event.currentTarget.checked);
          }}
        />
      {/if}

      <h3 class="section">{m.attachedProjects()}</h3>
      {#if set.attached.length === 0}
        <p class="muted">{m.noAttachedProjects()}</p>
      {:else}
        <ul class="projects">
          {#each set.attached as projectId (projectId)}
            {@const needs = set.needs.filter((need) => need.project === projectId)}
            <li class:attention={needs.length > 0}>
              <div class="line">
                <ProjectLabel id={projectId} link />
                {#if archived(projectId)}<Badge>{m.archivedBadge()}</Badge>{/if}
                <span class="action">
                  <Button
                    size="sm"
                    variant="ghost"
                    loading={detaching === projectId}
                    disabled={archived(projectId) || !canChangeAttachment(projectId)}
                    onclick={() => {
                      void detach(projectId);
                    }}
                  >
                    {m.detach()}
                  </Button>
                </span>
              </div>
              {#if needs.length > 0}
                <p class="needs">{m.lacksIn({ changes: changesOf(needs) })}</p>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}

      {#if attaching}
        <div class="attach">
          <OptionList
            label={m.chooseProjects()}
            mode="multiple"
            options={offered}
            key={(project: Project) => project.id}
            checked={(project: Project) => chosen.includes(project.id)}
            onchange={(project: Project, on: boolean) => choose(project.id, on)}
            bind:query={search}
            searchLabel={m.findProject()}
            loading={searching}
          >
            {#snippet option(project: Project)}
              {project.name}
            {/snippet}
            {#snippet secondary(project: Project)}
              {project.key}
            {/snippet}
          </OptionList>
          <div class="actions">
            <Button
              variant="primary"
              loading={attachingBusy}
              disabled={chosen.length === 0}
              onclick={() => {
                void attach();
              }}
            >
              {m.attach()}
            </Button>
            <Button
              variant="ghost"
              disabled={attachingBusy}
              onclick={() => {
                attaching = false;
              }}
            >
              {common.cancel()}
            </Button>
          </div>
        </div>
      {:else}
        <div class="actions">
          <Button
            icon={Plus}
            onclick={() => {
              attaching = true;
            }}
          >
            {m.attachProjects()}
          </Button>
        </div>
      {/if}
    </div>

    <div
      role="tabpanel"
      id="{set.id}-page-rules"
      aria-labelledby="{set.id}-tab-rules"
      hidden={page !== 'rules'}
    >
      {#if set.modules.length === 0}
        <p class="muted">{m.noRules()}</p>
      {:else}
        <ul class="rules">
          {#each set.modules as module (module.id)}
            {@const needs = set.needs.filter((need) => need.module === module.name)}
            <li class:attention={needs.length > 0}>
              <div class="line">
                <code class="rule-name">{module.name}</code>
                <Badge>{kindLabel(module.kind)}</Badge>
                {#if module.overridden}<Badge tone="warning">{m.overridden()}</Badge>{/if}
              </div>
              {#if module.problems && module.problems.length > 0}
                <Notice tone="danger">
                  <p class="problem">{m.notCompiled()}</p>
                  <ul class="problems">
                    {#each module.problems as found, index (index)}
                      <li>
                        {#if found.line !== null}{m.line()} {found.line}:
                        {/if}{found.message}
                      </li>
                    {/each}
                  </ul>
                </Notice>
              {/if}
              {#if module.kind !== 'helper'}
                {#if needs.length === 0}
                  <p class="muted">{m.worksIn()}</p>
                {:else}
                  <ul class="rule-projects">
                    {#each needs as need (need.project)}
                      <li>
                        <div class="line">
                          <ProjectLabel id={need.project} />
                          <span class="action">
                            <Button
                              size="sm"
                              variant="ghost"
                              loading={fixingIn === need.project}
                              disabled={!canChangeAttachment(need.project) ||
                                !need.unmet.some((unmet) => unmet.fixable)}
                              onclick={() => {
                                void fix(need.project);
                              }}
                            >
                              {m.fixIn()}
                            </Button>
                          </span>
                        </div>
                        <p class="needs">{m.lacksIn({ changes: changesOf([need]) })}</p>
                      </li>
                    {/each}
                  </ul>
                {/if}
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  </Dialog>
{/if}

{#if set?.modified}
  <RestoreDialog
    bind:open={restoring}
    sets={[set]}
    onrestored={() => {
      restoring = false;
      const id = set.id;
      void fetchRuleSet(id).then(onchanged).catch(report);
    }}
  />
{/if}

<FixDialog
  open={fixing}
  {set}
  {onchanged}
  onclose={() => {
    fixing = false;
  }}
  onfixed={() => {
    status = m.fixedStatus();
  }}
/>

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

  .builtin-tools {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2);
  }

  .hint {
    margin: 0;
    color: var(--color-text-muted);
    font-size: var(--text-sm);
  }

  .hint-actions {
    display: flex;
    gap: var(--space-2);
  }

  .status {
    margin: 0 0 var(--space-2);
    color: var(--color-success);
    font-size: var(--text-sm);
  }

  .tabs {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2) var(--space-3);
    margin: var(--space-4) 0;
    border-bottom: 1px solid var(--color-border);
  }

  .tablist {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-1);
  }

  /* The chosen tab: a saffron bar and aria-selected, never color alone. */
  .tab {
    display: inline-flex;
    align-items: center;
    gap: var(--space-1);
    min-height: var(--control-md);
    padding: 0 var(--space-3);
    border: 0;
    border-bottom: 2px solid transparent;
    background: none;
    color: var(--color-text-muted);
    font: inherit;
    font-weight: var(--weight-medium);
    cursor: pointer;
  }

  .tab:hover {
    color: var(--color-text);
  }

  .tab[aria-selected='true'] {
    border-bottom-color: var(--color-brand);
    color: var(--color-text);
    font-weight: var(--weight-semibold);
  }

  .section {
    margin: var(--space-4) 0 var(--space-2);
    font-size: var(--text-sm);
    font-weight: var(--weight-semibold);
  }

  .muted {
    margin: 0;
    color: var(--color-text-muted);
    font-size: var(--text-sm);
  }

  .line {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-1) var(--space-2);
    min-height: var(--control-md);
  }

  .action {
    margin-left: auto;
  }

  .projects,
  .rules,
  .rule-projects,
  .problems {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .projects,
  .rules {
    display: flex;
    flex-direction: column;
    border: 1px solid var(--color-border);
    border-radius: var(--radius-lg);
  }

  .projects > li,
  .rules > li {
    display: flex;
    flex-direction: column;
    gap: var(--space-1);
    padding: var(--space-2) var(--space-3);
  }

  .projects > li + li,
  .rules > li + li {
    border-top: 1px solid var(--color-border);
  }

  /* A project or rule that needs setup stands out by a tint and its line of changes. */
  .attention {
    background: var(--color-danger-bg);
  }

  .needs {
    margin: 0;
    color: var(--color-danger);
    font-size: var(--text-sm);
    overflow-wrap: anywhere;
  }

  .rule-name {
    font-size: var(--text-sm);
    overflow-wrap: anywhere;
  }

  .rule-projects {
    display: flex;
    flex-direction: column;
    gap: var(--space-2);
    margin-top: var(--space-2);
  }

  .problem {
    margin: 0;
    font-weight: var(--weight-medium);
  }

  .problems {
    margin: var(--space-1) 0 0;
    padding-left: var(--space-4);
    font-size: var(--text-sm);
  }

  .attach {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    margin-top: var(--space-4);
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
    margin-top: var(--space-3);
  }
</style>
