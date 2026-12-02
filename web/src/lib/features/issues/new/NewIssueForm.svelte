<script lang="ts">
  // The new-issue form (ISS-005…ISS-011), the same in the dialog and on the page: the summary
  // (focused) with the tag, star and link actions, the description with files, the text fields, the
  // draft's field panel with the project at its top (a disclosure on phones), and the visibility
  // picker below. Everything is saved to the draft as it
  // changes (`DraftSession`). «Создать» or Ctrl/⌘+Enter publishes it and opens the issue; opened
  // from a board's cell (`stay`) it closes back to the board instead, and the menu beside it has
  // «Создать и открыть» first. The menu creates and starts another form (ISS-008). A refusal for
  // required fields marks their rows and focuses the first (FLD-057).
  //
  // In the dialog the form takes the frame of the board's issue popup (`IssuePage embedded`,
  // D-082, owner, 2026-12-02): the dialog's own padding holds the metadata line — «Черновик» with
  // its save state, the visibility, the drafts menu, «Открыть на всю страницу» and the close button
  // — and under it the columns: the texts scroll on the left with the buttons beneath them, and the
  // field panel is a tile as wide as the person's panel, from the line down to the bottom padding.
  // On the page the header is the save state with the drafts menu, the buttons run along the bottom
  // and the visibility sits beside them (inside the field disclosure on phones).
  import { goto } from '$app/navigation';
  import ChevronDown from '@lucide/svelte/icons/chevron-down';
  import Ellipsis from '@lucide/svelte/icons/ellipsis';
  import Eye from '@lucide/svelte/icons/eye';
  import Link2 from '@lucide/svelte/icons/link-2';
  import Lock from '@lucide/svelte/icons/lock';
  import Maximize2 from '@lucide/svelte/icons/maximize-2';
  import Star from '@lucide/svelte/icons/star';
  import X from '@lucide/svelte/icons/x';
  import { tick } from 'svelte';
  import { MediaQuery } from 'svelte/reactivity';

  import { ApiError } from '#lib/api/client.ts';
  import type { Audience, Issue, Project, ProjectRef } from '#lib/api/schema.gen.ts';
  import { MarkdownEditor } from '#lib/features/content/index.ts';
  import { refusalText } from '#lib/features/fields/index.ts';
  import * as common from '#lib/i18n/messages/common.ts';
  import { preferences } from '#lib/session/index.ts';
  import { NARROW } from '#lib/theme/breakpoints.ts';
  import { announce } from '#lib/ui/announce.svelte.ts';
  import Button from '#lib/ui/Button.svelte';
  import IconButton from '#lib/ui/IconButton.svelte';
  import Menu from '#lib/ui/Menu.svelte';
  import type { MenuEntry } from '#lib/ui/menu.ts';
  import Notice from '#lib/ui/Notice.svelte';
  import Popover from '#lib/ui/Popover.svelte';
  import { showError, toasts } from '#lib/ui/toast.svelte.ts';

  import IssueSummaryField from '../IssueSummaryField.svelte';
  import { moveIssue, previewMove, setStar, setTag } from '../actions.ts';
  import AudiencePicker from '../audience/AudiencePicker.svelte';
  import { isRestricted } from '../audience/audience.ts';
  import FieldPanel from '../fields/FieldPanel.svelte';
  import { isMissing } from '../fields/field-values.ts';
  import { issueHref } from '../issues.ts';
  import AddLinkDialog from '../links/AddLinkDialog.svelte';
  import LinksPanel from '../links/LinksPanel.svelte';
  import { IssueLinksState } from '../links/links.svelte.ts';
  import * as m from '../messages.ts';
  import MetaStrip from '../page/MetaStrip.svelte';
  import TagChip from '../tags/TagChip.svelte';
  import TagPicker from '../tags/TagPicker.svelte';
  import type { DraftSession } from './drafts.svelte.ts';
  import DraftsMenu from './DraftsMenu.svelte';
  import ProjectChoice from './ProjectChoice.svelte';

  interface Props {
    session: DraftSession;
    /** The entry point's project key: first in the picker. */
    first?: string;
    /** The form is done: published (the issue, and whether to open it) or discarded from
     * `project`. */
    onfinish: (created?: Issue, project?: ProjectRef, open?: boolean) => void;
    /** The dialog's «Открыть на всю страницу». */
    onexpand?: () => void;
    /** The dialog's close button. */
    onclose?: () => unknown;
    /** «Создать» closes the form back to where it opened (a board's cell) instead of opening the
     * new issue, and the menu has «Создать и открыть» (ISS-008, owner, 2026-12-01). */
    stay?: boolean;
  }

  let { session, first, onfinish, onexpand, onclose, stay = false }: Props = $props();

  const id = $props.id();
  const narrow = new MediaQuery(NARROW, false);
  /** Shown in the dialog (`onclose` is given): the frame of the board's issue popup. */
  const dialog = $derived(onclose !== undefined);
  /** The field panel is as wide as the person made their panel on the issue page (UI-018). */
  const panelWidth = $derived(preferences.value('issue_panel_width'));
  const issue = $derived(session.issue);
  const textFields = $derived(
    issue?.fields.filter((entry) => entry.field.kind === 'text' && entry.editable) ?? [],
  );
  const canCreate = $derived(session.summary.trim() !== '');

  let fieldsOpen = $derived(!narrow.current);
  let form = $state<HTMLFormElement>();
  let summaryInput = $state<HTMLInputElement>();
  let busy = $state(false);
  let moving = $state(false);
  let problem = $state<string | null>(null);
  let summaryError = $state<string | null>(null);
  /** Fields the last refused publish named. */
  let invalid = $state<number[]>([]);
  /** Fields the last change of project cleared. */
  let dropped = $state<string[]>([]);
  let uploads = $state<number[]>([]);
  let restricted = $state(false);
  let tagging = $state(false);
  let linking = $state(false);

  /** The draft's links (LNK-007): those it started with, then those added here. */
  const draftLinks = $derived(
    session.id === null
      ? null
      : new IssueLinksState(session.id, { groups: [], can_link: true }, false),
  );

  const mobileActions = $derived.by((): MenuEntry[] => {
    const entries: MenuEntry[] = [
      {
        type: 'action',
        label: m.addTag(),
        onSelect: () => {
          tagging = true;
        },
      },
      {
        type: 'radio',
        label: m.starForMe(),
        checked: issue?.starred ?? false,
        onSelect: () => {
          if (issue) setStar(issue, !issue.starred).catch(failed);
        },
      },
    ];
    if (draftLinks) {
      entries.push({
        type: 'action',
        label: m.addLink(),
        onSelect: () => {
          linking = true;
        },
      });
    }
    return entries;
  });

  $effect(() => {
    draftLinks?.reload().catch(failed);
  });

  // An empty draft is deleted on close; its links count as content.
  $effect(() => {
    if (draftLinks?.loaded) session.links = draftLinks.total;
  });

  /** The draft's save state. In the dialog «Черновик» stands before it in the line, so the word is
   *  not repeated (owner, 2026-12-02). */
  const statusText = $derived.by(() => {
    if (session.status === 'saving') return dialog ? m.draftSavingShort() : m.draftSaving();
    if (session.status === 'saved') return dialog ? m.draftSavedShort() : m.draftSaved();
    if (session.status === 'failed') {
      return dialog ? m.draftNotSavedShort() : m.draftNotSaved();
    }
    return '';
  });

  // A new draft (opened, or after «Создать и открыть новую») starts at the summary.
  $effect(() => {
    if (session.id === null) return;
    restricted = isRestricted(session.issue?.audience ?? { users: [], groups: [] });
    problem = null;
    summaryError = null;
    invalid = [];
    dropped = [];
    void tick().then(() => summaryInput?.focus());
  });

  function failed(error: unknown): void {
    showError(error);
  }

  async function pick(project: Project): Promise<void> {
    const draft = issue;
    if (!draft) return;
    moving = true;
    problem = null;
    try {
      const preview = await previewMove(draft.id, project.id);
      await session.flush();
      await moveIssue(draft.id, project.id);
      dropped = preview.changes.map((change) => change.field.name);
      invalid = [];
    } catch (error) {
      problem = refusalText(error);
    } finally {
      moving = false;
    }
  }

  function changeAudience(next: Audience): void {
    if (restricted && next.users.length === 0 && next.groups.length === 0) return;
    session.setAudience(next).catch(failed);
  }

  /** Which fields a refusal names as missing; the empty required ones when it names none. */
  function missingOf(error: ApiError, draft: Issue): number[] {
    const named = (error.body?.fields ?? [])
      .map((entry) => /^fields\.(\d+)$/.exec(entry.path)?.[1])
      .filter((value): value is string => value !== undefined)
      .map(Number);
    return named.length > 0
      ? named
      : draft.fields.filter((entry) => isMissing(entry)).map((entry) => entry.field.id);
  }

  /** The menu beside «Создать» (ISS-008): from a board «Создать и открыть» comes first. */
  const ways = $derived.by((): MenuEntry[] => {
    const items: MenuEntry[] = [];
    if (stay) {
      items.push({
        type: 'action',
        label: m.createAndOpen(),
        disabled: !canCreate,
        onSelect: () => void create('open', true),
      });
    }
    items.push({
      type: 'action',
      label: m.createAndNew(),
      disabled: !canCreate,
      onSelect: () => void create('another'),
    });
    return items;
  });

  async function create(variant: 'open' | 'another' = 'open', open = !stay): Promise<void> {
    const draft = issue;
    if (!draft || busy || !canCreate) return;
    busy = true;
    problem = null;
    summaryError = null;
    invalid = [];
    try {
      const created = await session.publish();
      const readable = created.readable_id ?? String(created.id);
      toasts.show({
        tone: 'success',
        message: m.issueCreated({ id: readable }),
        action: {
          label: m.open(),
          // issueHref resolves the address.
          // eslint-disable-next-line svelte/no-navigation-without-resolve
          run: () => goto(issueHref(created)),
        },
      });
      if (variant === 'open') {
        onfinish(created, undefined, open);
        return;
      }
      uploads = [];
      await session.start({ project: draft.project.id });
    } catch (error) {
      if (error instanceof ApiError && error.code === 'invalid_request') {
        const paths = (error.body?.fields ?? []).map((entry) => entry.path);
        if (paths.includes('summary')) summaryError = refusalText(error);
        invalid = paths.includes('summary') && paths.length === 1 ? [] : missingOf(error, draft);
        if (invalid.length > 0) fieldsOpen = true;
        problem = invalid.length > 0 ? m.requiredMissing() : refusalText(error);
        announce(problem, 'assertive');
        await tick();
        form?.querySelector<HTMLElement>('[aria-invalid="true"], [data-invalid]')?.focus();
      } else {
        problem = refusalText(error);
      }
    } finally {
      busy = false;
    }
  }

  async function discard(): Promise<void> {
    busy = true;
    const project = issue?.project;
    try {
      await session.discard();
      onfinish(undefined, project);
    } catch (error) {
      problem = refusalText(error);
    } finally {
      busy = false;
    }
  }

  async function switchTo(draft: number): Promise<void> {
    await session.close().catch(failed);
    uploads = [];
    const found = await session.open(draft).catch((error: unknown) => {
      failed(error);
      return false;
    });
    if (!found) onfinish();
  }

  async function deleteAll(project: number): Promise<void> {
    await session.deleteAll();
    toasts.show({ tone: 'success', message: m.draftsDeleted() });
    uploads = [];
    await session.start({ project }).catch(failed);
  }

  function keydown(event: KeyboardEvent): void {
    if (event.key !== 'Enter' || !(event.ctrlKey || event.metaKey) || event.defaultPrevented) {
      return;
    }
    event.preventDefault();
    void create();
  }
</script>

{#snippet statusLine()}
  <p class="status" role="status" data-idle={statusText === ''}>{statusText}</p>
{/snippet}

{#snippet draftTools(draft: Issue)}
  <DraftsMenu
    current={session.id}
    onchoose={(draft: number) => void switchTo(draft)}
    ondeleteall={() => deleteAll(draft.project.id)}
  />
  {#if onexpand}
    <IconButton icon={Maximize2} label={m.openFullPage()} onclick={onexpand} />
  {/if}
  {#if onclose}<IconButton icon={X} label={common.close()} onclick={onclose} />{/if}
{/snippet}

{#snippet visibilityControl(draft: Issue, below: boolean)}
  <Popover label={m.visibility()} placement={{ side: below ? 'bottom' : 'top', align: 'start' }}>
    {#snippet trigger(props)}
      <Button variant="ghost" icon={restricted ? Lock : Eye} {...props}>
        {restricted ? m.audienceChosen() : m.visibleToAll()}
      </Button>
    {/snippet}
    <div class="audience">
      <AudiencePicker
        project={draft.project.id}
        reporter={draft.reporter}
        bind:value={() => draft.audience, changeAudience}
        bind:restricted
      />
    </div>
  </Popover>
{/snippet}

{#if issue}
  <!-- Ctrl/⌘+Enter anywhere in the form creates the issue. -->
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <form
    class={['form', { dialog }]}
    aria-label={m.newIssueForm()}
    aria-describedby="{id}-hint"
    style:--panel-width={dialog ? `${String(panelWidth / 10)}rem` : undefined}
    bind:this={form}
    onsubmit={(event) => {
      event.preventDefault();
      void create();
    }}
    onkeydown={keydown}
    onfocusout={() => void session.flush().catch(() => undefined)}
  >
    {#if dialog}
      <MetaStrip {issue} embedded>
        {#snippet facts()}
          {@render statusLine()}
        {/snippet}
        {#snippet corner()}
          {#if !narrow.current}{@render visibilityControl(issue, true)}{/if}
          {@render draftTools(issue)}
        {/snippet}
      </MetaStrip>
    {:else}
      <div class="bar">
        {@render statusLine()}
        {@render draftTools(issue)}
      </div>
    {/if}

    {#if problem}<Notice tone="danger">{problem}</Notice>{/if}

    <div class="layout">
      <div class="main">
        <div class="title">
          <div class="summary-row">
            <div class="summary">
              <IssueSummaryField
                label={m.summary()}
                bind:value={session.summary}
                bind:input={summaryInput}
                error={summaryError}
                placeholder={m.summary()}
                oninput={() => {
                  session.typed();
                }}
              />
            </div>
            <div class="summary-actions">
              <TagPicker {issue} bind:open={tagging} icon={!narrow.current} bare={narrow.current} />
              {#if !narrow.current}
                <IconButton
                  icon={Star}
                  label={m.starForMe()}
                  pressed={issue.starred}
                  onclick={() => {
                    setStar(issue, !issue.starred).catch(failed);
                  }}
                />
                {#if draftLinks}
                  <IconButton icon={Link2} label={m.addLink()} onclick={() => (linking = true)} />
                {/if}
              {:else}
                <Menu
                  label={m.more()}
                  items={mobileActions}
                  placement={{ side: 'bottom', align: 'end' }}
                >
                  {#snippet trigger(props)}
                    <IconButton icon={Ellipsis} label={m.more()} {...props} />
                  {/snippet}
                </Menu>
              {/if}
            </div>
          </div>
          {#if issue.tags.length > 0}
            <ul class="tags" aria-label={m.tags()}>
              {#each issue.tags as tag (tag.id)}
                <li>
                  <TagChip
                    {tag}
                    onremove={() => {
                      setTag(issue, tag, false).catch(failed);
                    }}
                  />
                </li>
              {/each}
            </ul>
          {/if}
        </div>
        <MarkdownEditor
          label={m.description()}
          bind:value={session.description}
          issue={issue.id}
          rows={8}
          placeholder={m.description()}
          oninput={() => {
            session.typed();
          }}
          upload={(file: File) => session.upload(file)}
          bind:uploads
          compact
          grow={dialog}
        />
        {#each textFields as entry (entry.field.id)}
          <MarkdownEditor
            label={entry.field.name}
            bind:value={
              () => session.texts[entry.field.id] ?? entry.text ?? '',
              (text: string) => {
                session.texts[entry.field.id] = text;
              }
            }
            issue={issue.id}
            rows={4}
            oninput={() => {
              session.typedField(entry.field.id);
            }}
          />
        {/each}
        {#if draftLinks && draftLinks.total > 0}
          <LinksPanel {issue} links={draftLinks} onadd={() => (linking = true)} />
        {/if}
      </div>

      <details class="fields" bind:open={fieldsOpen}>
        <summary><span>{m.fields()}</span><ChevronDown size={16} aria-hidden="true" /></summary>
        <aside class="side" aria-label={m.fields()}>
          <FieldPanel {issue} {invalid} loadBoards>
            {#snippet project()}
              <ProjectChoice value={issue.project} {first} disabled={moving} onpick={pick} />
            {/snippet}
          </FieldPanel>
          {#if dropped.length > 0}
            <Notice tone="warning">{m.movedDropped({ names: dropped.join(', ') })}</Notice>
          {/if}
          {#if narrow.current}
            <div class="mobile-visibility">{@render visibilityControl(issue, false)}</div>
          {/if}
        </aside>
      </details>

      <p class="hint" id="{id}-hint">{m.createHint()}</p>
      <div class="buttons">
        <div class="create">
          <Button type="submit" variant="primary" loading={busy} disabled={!canCreate}
            >{m.createIssue()}</Button
          >
          <Menu label={m.createVariants()} placement={{ side: 'top', align: 'end' }} items={ways}>
            {#snippet trigger(props)}
              <Button
                icon={ChevronDown}
                variant="primary"
                aria-label={m.createVariants()}
                disabled={busy || !canCreate}
                {...props}
              />
            {/snippet}
          </Menu>
        </div>
        <Button variant="ghost" class="discard" disabled={busy} onclick={discard}
          >{m.discardDraft()}</Button
        >
        {#if !dialog && !narrow.current}{@render visibilityControl(issue, false)}{/if}
      </div>
    </div>
  </form>
  {#if draftLinks}
    <!-- Outside the form: Enter in its search must not create the issue. -->
    <AddLinkDialog bind:open={linking} {issue} links={draftLinks} />
  {/if}
{/if}

<style>
  .form {
    display: flex;
    flex-direction: column;
    gap: var(--space-4);
    min-width: 0;
  }

  .bar {
    display: flex;
    align-items: center;
    gap: var(--space-2);
  }

  .status {
    flex: 1;
    min-width: 0;
    color: var(--color-text-muted);
    font-size: var(--text-sm);
  }

  /* On the page the grid has three rows: the columns, the hint and the buttons under both. */
  .layout {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 18rem;
    grid-template-rows: auto auto auto;
    align-items: stretch;
    row-gap: var(--space-4);
  }

  .main {
    display: flex;
    flex-direction: column;
    gap: var(--space-4);
    min-width: 0;
    padding-inline-end: var(--space-6);
  }

  /* The title cluster, as the issue page's (`IssueHeader`): tags sit tight under the summary. */
  .title {
    display: flex;
    flex-direction: column;
    gap: var(--space-1_5);
  }

  .summary-row {
    display: flex;
    align-items: flex-start;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  .summary {
    flex: 1 1 12rem;
    min-width: 0;
  }

  .summary-actions {
    display: flex;
    align-items: center;
    gap: var(--space-1);
    padding-block-start: var(--space-1);
  }

  .fields {
    min-width: 0;
    border-inline-start: 1px solid var(--color-border);
    background: var(--color-surface-sunken);
  }

  .fields > summary {
    display: none;
  }

  .side {
    display: flex;
    flex-direction: column;
    gap: var(--space-3);
    min-width: 0;
    padding: var(--space-3) var(--space-4);
  }

  .tags {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-1_5);
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .hint {
    grid-column: 1 / -1;
    color: var(--color-text-muted);
    font-size: var(--text-sm);
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-start;
    gap: var(--space-2);
    padding-block-start: var(--space-3);
    border-block-start: 1px solid var(--color-border);
    grid-column: 1 / -1;
  }

  .buttons :global(.discard) {
    color: var(--color-danger);
  }

  .create {
    display: flex;
    gap: var(--space-0_5);
  }

  .audience {
    min-width: min(18rem, calc(100vw - 2rem));
  }

  /* The dialog: the frame of the board's issue popup (`IssuePage embedded`, D-082). The dialog's
     own padding is the frame — the metadata line, a notice if there is one, then the columns: the
     texts scroll under their buttons, and the field panel is a tile from the columns' top down to
     the bottom padding. The hint of the page is the editor's own here. */
  .form.dialog {
    flex: 1;
    gap: var(--space-3);
    min-height: 0;
  }

  .form.dialog .layout {
    flex: 1;
    grid-template-columns: minmax(0, 1fr) var(--panel-width, 18rem);
    grid-template-rows: minmax(0, 1fr) auto;
    row-gap: var(--space-3);
    min-height: 0;
    overflow: hidden;
  }

  .form.dialog .main {
    grid-row: 1;
    grid-column: 1;
    padding: 0 var(--space-3) 0 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    /* The scrollbar's room stays reserved: a long text does not make the editors narrower. */
    scrollbar-gutter: stable;
  }

  .form.dialog .fields {
    grid-row: 1 / span 2;
    grid-column: 2;
    overflow-y: auto;
    overscroll-behavior: contain;
  }

  .form.dialog .hint {
    display: none;
  }

  /* «Черновик · сохранён»: the state follows the word after a dot, and takes no room while idle. */
  .form.dialog .status:not([data-idle='true'])::before {
    content: '·';
    margin-inline-end: var(--space-2);
  }

  /* The buttons end the main column: no bar of their own, the panel's tile runs on beside them. */
  .form.dialog .buttons {
    grid-row: 2;
    grid-column: 1;
    flex-wrap: nowrap;
    padding: 0;
    border: 0;
    background: none;
  }

  @media (width < 64rem) {
    .layout {
      grid-template-columns: minmax(0, 1fr) min(18rem, 30%);
    }

    .form.dialog .layout {
      grid-template-columns: minmax(0, 1fr) min(var(--panel-width, 18rem), 30%);
    }
  }

  @media (width < 48rem) {
    .layout {
      display: flex;
      flex-direction: column;
      gap: var(--space-4);
    }

    .main {
      display: contents;
    }

    .title {
      order: -2;
    }

    .summary-actions {
      margin-inline-start: auto;
      padding-block-start: 0;
    }

    .fields {
      order: -1;
      border-inline-start: 0;
      border-block: 1px solid var(--color-border);
      background: transparent;
    }

    .fields > summary {
      display: flex;
      align-items: center;
      justify-content: space-between;
      min-height: var(--control-md);
      list-style: none;
      font-weight: var(--weight-medium);
      cursor: pointer;
    }

    .fields > summary::-webkit-details-marker {
      display: none;
    }

    .fields > summary :global(svg) {
      transition: transform var(--duration-normal) var(--ease-out);
    }

    .fields[open] > summary :global(svg) {
      transform: rotate(180deg);
    }

    .side {
      padding: var(--space-2) 0 0;
    }

    .mobile-visibility {
      padding-block-start: var(--space-2);
    }

    .mobile-visibility :global(.button) {
      justify-content: flex-start;
      width: 100%;
    }

    .form:not(.dialog) {
      padding-block-end: calc(4rem + var(--safe-bottom));
    }

    .buttons {
      position: fixed;
      inset-inline: 0;
      bottom: 0;
      z-index: 1;
      padding: var(--space-3) var(--space-4) calc(var(--space-3) + var(--safe-bottom));
      background: var(--color-surface-raised);
    }

    .hint {
      display: none;
    }
  }
</style>
