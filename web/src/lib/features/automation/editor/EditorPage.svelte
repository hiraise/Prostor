<script lang="ts">
  // The script editor (AUT-112). Left: the rule sets, and the modules of the open set. Right:
  // the module's text in CodeMirror, its compile problems (AUT-014) and the rule console
  // (AUT-115). Save answers with the set as it stands. Reading the set takes the read right,
  // changing it the edit right in every active attached project (ACC-043): the set's
  // `can_update` says which, and without it everything here only reads. A module of a
  // built-in set is edited as a local override (AUT-029), but not renamed or deleted.
  import ArrowLeft from '@lucide/svelte/icons/arrow-left';
  import Pencil from '@lucide/svelte/icons/pencil';
  import Plus from '@lucide/svelte/icons/plus';
  import Redo from '@lucide/svelte/icons/redo-2';
  import Trash2 from '@lucide/svelte/icons/trash-2';
  import Undo from '@lucide/svelte/icons/undo-2';
  import Workflow from '@lucide/svelte/icons/workflow';
  import { beforeNavigate, goto } from '$app/navigation';
  import { resolve } from '$app/paths';
  import { untrack } from 'svelte';

  import type { ModuleKind, RuleModuleView, RuleSetView } from '#lib/api/schema.gen.ts';
  import { PersonName } from '#lib/features/access/index.ts';
  import Time from '#lib/time/Time.svelte';
  import Button from '#lib/ui/Button.svelte';
  import Dialog from '#lib/ui/Dialog.svelte';
  import EmptyState from '#lib/ui/EmptyState.svelte';
  import IconButton from '#lib/ui/IconButton.svelte';
  import PageHeader from '#lib/ui/PageHeader.svelte';
  import TextField from '#lib/ui/TextField.svelte';
  import { showError } from '#lib/ui/toast.svelte.ts';

  import Badge from '../../admin/automation/Badge.svelte';
  import { kindLabel } from '../../admin/automation/needs.ts';
  import {
    deleteModule,
    draftOf,
    freshDraft,
    isDirty,
    NAME,
    saveModule,
    type Draft,
  } from './editor.ts';
  import { texts as m } from './messages.ts';
  import RuleConsole from './RuleConsole.svelte';
  import { TEMPLATE_KINDS } from './templates.ts';

  /** What the code editor's instance does besides its props. It comes from its own module,
   * loaded with this page. */
  interface CodeEditor {
    undoLast(): void;
    redoLast(): void;
    goTo(line: number): void;
  }

  /** What the console's instance does: a read again after a save. */
  interface ConsoleView {
    refresh(): Promise<void>;
  }

  interface Props {
    /** The open set, as the route loaded it. */
    set: RuleSetView;
    /** Every set the caller may read: the list on the left. */
    sets: readonly RuleSetView[];
  }

  let { set: loaded, sets }: Props = $props();

  /** The open set as it stands: the route's, then every change's answer. */
  let view = $state.raw<RuleSetView>(untrack(() => loaded));
  let current = $state<Draft | null>(null);
  let code: CodeEditor | undefined = $state();
  let consoleView: ConsoleView | undefined = $state();
  let adding = $state(false);
  let renaming = $state(false);
  let deleting = $state(false);
  let discarding = $state(false);
  let saving = $state(false);
  /** What goes on once the person drops the changes of the open module. */
  let afterDiscard: (() => void) | null = null;

  const canEdit = $derived(view.can_update);
  const dirty = $derived(current !== null && isDirty(current));
  /** A module of a built-in set keeps its name: the server knows it by that. */
  const mayRename = $derived(
    canEdit && current !== null && (current.stored === '' || !view.built_in),
  );
  const mayDelete = $derived(
    canEdit && current !== null && current.stored !== '' && !view.built_in,
  );
  /** Why the new name cannot be saved; null when it can. */
  const nameError = $derived.by(() => {
    if (current === null || !renaming) return null;
    const name = current.name.trim();
    const stored = current.stored;
    if (!NAME.test(name)) return m.badName();
    if (view.modules.some((module) => module.name === name && name !== stored)) {
      return m.nameTaken();
    }
    return null;
  });

  function open(module: RuleModuleView): void {
    current = draftOf(module);
    renaming = false;
  }

  /** Opens another module; the changes of this one go first, when the person agrees. */
  function pick(module: RuleModuleView): void {
    if (!dirty) {
      open(module);
      return;
    }
    afterDiscard = () => open(module);
    discarding = true;
  }

  /** A new module of `kind`, from its template. */
  function add(kind: ModuleKind): void {
    const start = (): void => {
      current = freshDraft(kind, view.modules);
      renaming = false;
    };
    adding = false;
    if (!dirty) {
      start();
      return;
    }
    afterDiscard = start;
    discarding = true;
  }

  function discard(): void {
    const next = afterDiscard;
    afterDiscard = null;
    discarding = false;
    next?.();
  }

  function cancelDiscard(): void {
    afterDiscard = null;
    discarding = false;
  }

  // Leaving the page with an unsaved module asks the same question; the navigation that was
  // stopped goes on when the person drops the changes. A reload or a closed tab has only the
  // browser's own question.
  let leaving = false;

  beforeNavigate((navigation) => {
    if (!dirty || leaving) return;
    const to = navigation.to?.url;
    navigation.cancel();
    afterDiscard = () => {
      if (!to) return;
      leaving = true;
      // The address is the one the person asked for.
      // eslint-disable-next-line svelte/no-navigation-without-resolve
      void goto(to);
    };
    discarding = true;
  });

  function beforeunload(event: BeforeUnloadEvent): void {
    event.preventDefault();
  }

  /** The saved text and name back. */
  function cancel(): void {
    const stored = current?.stored;
    const saved = stored ? view.modules.find((module) => module.name === stored) : undefined;
    current = saved ? draftOf(saved) : null;
    renaming = false;
  }

  function cancelRename(): void {
    if (current && current.stored !== '') current.name = current.stored;
    renaming = false;
  }

  /** Saves; the answer is the set with what the compile found (AUT-014). */
  async function save(): Promise<void> {
    const draft: Draft | null = $state.snapshot(current);
    if (!draft || saving || renaming || nameError !== null) return;
    saving = true;
    try {
      const answer = await saveModule(view.id, { ...draft, name: draft.name.trim() });
      view = answer;
      const saved = answer.modules.find((module) => module.name === draft.name.trim());
      current = saved ? draftOf(saved) : null;
      await consoleView?.refresh();
    } catch (error) {
      showError(error);
    } finally {
      saving = false;
    }
  }

  async function remove(): Promise<void> {
    const name = current?.stored;
    if (!name) return;
    deleting = false;
    try {
      view = await deleteModule(view.id, name);
      current = null;
    } catch (error) {
      showError(error);
    }
  }
</script>

<svelte:window onbeforeunload={dirty ? beforeunload : undefined} />

<PageHeader title={view.title}>
  {#snippet actions()}
    <Button variant="ghost" icon={ArrowLeft} href={resolve('/(app)/admin/automation')}>
      {m.back()}
    </Button>
  {/snippet}
</PageHeader>

<div class="page layout">
  <nav class="sidebar" aria-label={m.sets()}>
    <section class="block" aria-labelledby="editor-sets">
      <h2 class="heading" id="editor-sets">{m.sets()}</h2>
      <ul class="sets">
        {#each sets as item (item.id)}
          <li>
            <a
              class="item"
              class:open={item.id === view.id}
              aria-current={item.id === view.id ? 'page' : undefined}
              href={resolve('/(app)/admin/automation/[id]', { id: String(item.id) })}
            >
              {item.title}
            </a>
          </li>
        {/each}
      </ul>
    </section>

    <section class="block" aria-labelledby="editor-modules">
      <div class="block-head">
        <h2 class="heading" id="editor-modules">{m.modules()}</h2>
        {#if canEdit}
          <IconButton icon={Plus} label={m.addModule()} onclick={() => (adding = true)} />
        {/if}
      </div>
      <ul class="modules">
        {#each view.modules as module (module.id)}
          <li>
            <button
              type="button"
              class="item"
              class:open={current?.stored === module.name}
              onclick={() => pick(module)}
            >
              <span class="module-name">{module.name}</span>
              <span class="kind">{kindLabel(module.kind)}</span>
              {#if (module.problems ?? []).length > 0}
                <Badge tone="danger">{(module.problems ?? []).length}</Badge>
              {/if}
            </button>
          </li>
        {/each}
      </ul>
    </section>
  </nav>

  <main class="pane">
    {#if current}
      <header class="bar">
        {#if renaming}
          <div class="rename">
            <TextField
              label={m.newName()}
              bind:value={current.name}
              hint={m.nameHint()}
              error={nameError}
              autocomplete="off"
              spellcheck="false"
              onkeydown={(event: KeyboardEvent) => {
                if (event.key === 'Enter') {
                  event.preventDefault();
                  renaming = false;
                } else if (event.key === 'Escape') {
                  cancelRename();
                }
              }}
            />
          </div>
        {:else}
          <h2 class="name">{current.name}</h2>
          <span class="kind">{kindLabel(current.kind)}</span>
          {#if mayRename}
            <IconButton icon={Pencil} label={m.rename()} onclick={() => (renaming = true)} />
          {/if}
        {/if}
        {#if mayDelete}
          <IconButton icon={Trash2} label={m.delete()} onclick={() => (deleting = true)} />
        {/if}
        <IconButton
          icon={Undo}
          label={m.undo()}
          disabled={!canEdit}
          onclick={() => code?.undoLast()}
        />
        <IconButton
          icon={Redo}
          label={m.redo()}
          disabled={!canEdit}
          onclick={() => code?.redoLast()}
        />
        {#if canEdit}
          <Button variant="ghost" disabled={!dirty || saving} onclick={cancel}>
            {m.cancel()}
          </Button>
          <Button
            disabled={!dirty || renaming || nameError !== null}
            loading={saving}
            onclick={() => {
              void save();
            }}
          >
            {m.save()}
          </Button>
        {/if}
        <span class="state" aria-live="polite">
          {#if dirty}
            {m.unsaved()}
          {:else}
            <span>{m.lastModifiedBy()}</span>
            {#if current.updated_by}<PersonName person={current.updated_by} />,
            {/if}
            <Time value={current.updated_at} />
          {/if}
        </span>
      </header>

      {#if !canEdit}<p class="note">{m.readonly()}</p>{/if}

      {#await import('./ScriptEditor.svelte') then { default: Editor }}
        <Editor
          bind:this={code}
          value={current.draft}
          readonly={!canEdit || saving}
          problems={current.problems}
          label={m.script()}
          onchange={(text: string) => {
            current = current === null ? null : { ...current, draft: text };
          }}
          onsave={() => {
            void save();
          }}
          onrename={() => {
            if (mayRename) renaming = true;
          }}
        />
      {/await}

      <section class="problems" aria-labelledby="editor-problems">
        <h2 class="heading" id="editor-problems">{m.problems()}</h2>
        {#if current.problems.length === 0}
          <p class="note">{m.noProblems()}</p>
        {:else}
          <ul class="problem-list">
            {#each current.problems as problem, index (index)}
              <li>
                <button type="button" class="problem" onclick={() => code?.goTo(problem.line ?? 1)}>
                  {#if problem.line !== null}{m.line({
                      line: problem.line,
                    })}:&#32;{/if}{problem.message}
                </button>
              </li>
            {/each}
          </ul>
        {/if}
      </section>
    {:else}
      <EmptyState
        icon={Workflow}
        title={m.pickModule()}
        description={m.pickModuleText()}
        level={2}
      />
    {/if}

    <!-- The console stays when no module is open: it then shows every rule's lines. -->
    <RuleConsole
      bind:this={consoleView}
      set={view.id}
      machine={view.machine_name}
      module={current === null || current.stored === '' ? null : current.stored}
      canUpdate={canEdit}
    />
  </main>
</div>

<Dialog open={adding} title={m.addModule()} size="sm" onclose={() => (adding = false)}>
  <ul class="kinds">
    {#each TEMPLATE_KINDS as kind (kind)}
      <li>
        <Button variant="secondary" onclick={() => add(kind)}>{kindLabel(kind)}</Button>
      </li>
    {/each}
  </ul>
</Dialog>

<Dialog open={deleting} title={m.deleteTitle()} size="sm" onclose={() => (deleting = false)}>
  <p>{m.deleteText({ name: current?.name ?? '' })}</p>
  {#snippet footer()}
    <Button variant="ghost" onclick={() => (deleting = false)}>{m.keep()}</Button>
    <Button
      variant="danger"
      onclick={() => {
        void remove();
      }}
    >
      {m.delete()}
    </Button>
  {/snippet}
</Dialog>

<Dialog open={discarding} title={m.discardTitle()} size="sm" onclose={cancelDiscard}>
  <p>{m.discardText({ name: current?.name ?? '' })}</p>
  {#snippet footer()}
    <Button variant="ghost" onclick={cancelDiscard}>{m.keep()}</Button>
    <Button variant="danger" onclick={discard}>{m.discard()}</Button>
  {/snippet}
</Dialog>

<style>
  .layout {
    display: grid;
    grid-template-columns: minmax(13rem, 17rem) minmax(0, 1fr);
    gap: var(--space-6);
    align-items: start;
  }
  .sidebar {
    display: grid;
    gap: var(--space-6);
    min-width: 0;
  }
  .block {
    display: grid;
    gap: var(--space-2);
    min-width: 0;
  }
  .block-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-2);
  }
  .heading {
    margin: 0;
    color: var(--color-text-muted);
    font-size: var(--text-sm);
    font-weight: var(--weight-semibold);
  }
  .sets,
  .modules,
  .kinds {
    display: grid;
    gap: var(--space-1);
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .kinds {
    gap: var(--space-2);
  }
  .item {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
    width: 100%;
    min-height: var(--control-md);
    padding: var(--space-2) var(--space-3);
    border: 0;
    border-radius: var(--radius-md);
    background: none;
    color: var(--color-text);
    font: inherit;
    text-align: left;
    text-decoration: none;
    cursor: pointer;
  }
  .item:hover {
    background: var(--color-hover);
  }
  .item.open {
    background: var(--color-selected);
  }
  .module-name,
  .name {
    font-family: var(--font-mono);
    overflow-wrap: anywhere;
  }
  .pane {
    display: grid;
    gap: var(--space-5);
    min-width: 0;
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
  }
  .name {
    margin: 0;
    font-size: var(--text-xl);
    font-weight: var(--weight-semibold);
  }
  .rename {
    flex: 1 1 14rem;
  }
  .kind,
  .state,
  .note {
    color: var(--color-text-muted);
    font-size: var(--text-sm);
  }
  .note {
    margin: 0;
  }
  .state {
    margin-inline-start: auto;
  }
  .problems {
    display: grid;
    gap: var(--space-2);
  }
  .problem-list {
    display: grid;
    gap: var(--space-1);
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .problem {
    min-height: var(--control-md);
    padding: var(--space-1) 0;
    border: 0;
    background: none;
    color: var(--color-danger);
    font: inherit;
    text-align: left;
    overflow-wrap: anywhere;
    cursor: pointer;
  }
  @media (width < 48rem) {
    .layout {
      grid-template-columns: minmax(0, 1fr);
    }
    .sidebar {
      grid-template-columns: repeat(auto-fit, minmax(11rem, 1fr));
    }
    .item,
    .problem {
      min-height: 2.75rem;
    }
    .state {
      width: 100%;
      margin-inline-start: 0;
    }
  }
</style>
