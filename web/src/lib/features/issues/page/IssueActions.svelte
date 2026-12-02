<script lang="ts">
  // «Ещё» of the issue page (ISS-017, P1 part): the copy actions (UI-006), «Прикрепить файлы»,
  // «Клонировать» when the project allows it (AUT-066), the action rules of the project
  // (AUT-007), and «Удалить» for those who may delete.
  // Items without the right are not shown; on wide screens «Добавить тег» and «Связать» are
  // icons in the title row, on phones they join this menu.
  import Copy from '@lucide/svelte/icons/copy';
  import CopyPlus from '@lucide/svelte/icons/copy-plus';
  import Ellipsis from '@lucide/svelte/icons/ellipsis';
  import History from '@lucide/svelte/icons/history';
  import Terminal from '@lucide/svelte/icons/terminal';
  import Files from '@lucide/svelte/icons/files';
  import FileStack from '@lucide/svelte/icons/file-stack';
  import Link from '@lucide/svelte/icons/link';
  import ListTree from '@lucide/svelte/icons/list-tree';
  import SquarePlus from '@lucide/svelte/icons/square-plus';
  import Tag from '@lucide/svelte/icons/tag';
  import Paperclip from '@lucide/svelte/icons/paperclip';
  import Trash2 from '@lucide/svelte/icons/trash-2';
  import Zap from '@lucide/svelte/icons/zap';

  import type { Issue } from '#lib/api/schema.gen.ts';
  import {
    actionsOf,
    askActions,
    startAction,
  } from '#lib/features/automation/actions/actions.svelte.ts';
  import * as automation from '#lib/features/automation/actions/messages.ts';
  import * as common from '#lib/i18n/messages/common.ts';
  import { can } from '#lib/session/index.ts';
  import { copyLink, copyText } from '#lib/ui/copy.ts';
  import IconButton from '#lib/ui/IconButton.svelte';
  import Menu, { type MenuEntry } from '#lib/ui/Menu.svelte';

  import { askCloning, cloneAsDrafts, cloneIssue, cloning, cloningKnown } from '../clone.svelte.ts';
  import { issueHref } from '../issues.ts';
  import * as m from '../messages.ts';

  interface Props {
    issue: Issue;
    ondelete: () => unknown;
    /** «Прикрепить файлы», for those who may (CNT-017). */
    onattach?: () => unknown;
    /** «Новая подзадача», «Новая связанная задача…» (ISS-009). */
    onsubtask?: () => unknown;
    onnewlinked?: () => unknown;
    /** «Отметить как дубликат…» (LNK-015). */
    onduplicate?: () => unknown;
    /** «Команды…» (step 2.1 §6, ISS-017). */
    oncommands?: () => unknown;
    /** «Повторить последнюю команду»; absent when nothing was applied in this tab yet. */
    onrepeat?: () => unknown;
    /** On phones the title's tag and link actions join this menu. */
    compact?: boolean;
    ontag?: () => unknown;
    onlink?: () => unknown;
  }

  let {
    issue,
    ondelete,
    onattach,
    onsubtask,
    onnewlinked,
    onduplicate,
    oncommands,
    onrepeat,
    compact = false,
    ontag,
    onlink,
  }: Props = $props();

  // The project's `clone_issue` toggle (AUT-066), looked up before the menu can open and cached
  // per project in the clone module: the items appear when it lands. The project's action rules
  // (AUT-007) are asked for the same way.
  function prepare(): void {
    if (!issue.draft) askCloning(issue.project.id);
    askActions(issue);
  }
  const mayClone = $derived(
    !issue.draft && cloningKnown(issue.project.id) && can('issue.create', issue.project.id),
  );

  const items = $derived.by((): MenuEntry[] => {
    const readable = issue.readable_id;
    const entries: MenuEntry[] = [];
    if (compact && ontag) {
      entries.push({ type: 'action', label: m.addTag(), icon: Tag, onSelect: () => void ontag() });
    }
    if (compact && onlink) {
      entries.push({
        type: 'action',
        label: m.linkAction(),
        icon: Link,
        onSelect: () => void onlink(),
      });
    }
    if (compact && entries.length > 0) entries.push({ type: 'separator' });
    if (readable) {
      entries.push(
        {
          type: 'action',
          label: m.copyId(),
          icon: Copy,
          onSelect: () => void copyText(readable, m.idCopied({ id: readable })),
        },
        {
          type: 'action',
          label: common.copyLink(),
          icon: Link,
          onSelect: () => void copyLink(issueHref(issue)),
        },
        {
          type: 'action',
          label: m.copyIdAndSummary(),
          icon: Copy,
          onSelect: () => void copyText(`${readable} ${issue.summary}`.trim()),
        },
      );
    }
    if (onattach) {
      entries.push({
        type: 'action',
        label: m.attachFiles(),
        icon: Paperclip,
        onSelect: () => void onattach(),
      });
    }
    const before = entries.length;
    if (oncommands) {
      entries.push({
        type: 'action',
        label: m.commandsMenu(),
        icon: Terminal,
        onSelect: () => void oncommands(),
      });
      if (onrepeat) {
        entries.push({
          type: 'action',
          label: m.repeatMenu(),
          icon: History,
          onSelect: () => void onrepeat(),
        });
      }
    }
    if (onsubtask) {
      entries.push({
        type: 'action',
        label: m.newSubtask(),
        icon: ListTree,
        onSelect: () => void onsubtask(),
      });
    }
    if (onnewlinked) {
      entries.push({
        type: 'action',
        label: m.newLinkedIssue(),
        icon: SquarePlus,
        onSelect: () => void onnewlinked(),
      });
    }
    if (onduplicate) {
      entries.push({
        type: 'action',
        label: m.markDuplicate(),
        icon: CopyPlus,
        onSelect: () => void onduplicate(),
      });
    }
    if (mayClone) {
      const busy = cloning(issue.id);
      entries.push(
        {
          type: 'action',
          label: m.clone(),
          icon: Files,
          disabled: busy,
          onSelect: () => void cloneIssue(issue),
        },
        {
          type: 'action',
          label: m.cloneAsDraft(),
          icon: FileStack,
          disabled: busy,
          onSelect: () => void cloneAsDrafts([issue]),
        },
      );
    }
    const actions = issue.can.update ? actionsOf(issue) : [];
    if (actions.length > 0) {
      if (entries.length > 0) entries.push({ type: 'separator' });
      entries.push({
        type: 'group',
        label: automation.group(),
        items: actions.map((action) => ({
          type: 'action' as const,
          // One that asks for a value opens a dialog first: the ellipsis says so (AUT-009).
          label: action.input !== null ? `${action.title}…` : action.title,
          icon: Zap,
          onSelect: () => startAction(issue.id, { kind: 'issue', id: issue.id }, action),
        })),
      });
    }
    if (before > 0 && entries.length > before) entries.splice(before, 0, { type: 'separator' });
    if (issue.can.delete) {
      if (entries.length > 0) entries.push({ type: 'separator' });
      entries.push({
        type: 'action',
        label: m.deleteIssue(),
        icon: Trash2,
        danger: true,
        onSelect: () => void ondelete(),
      });
    }
    return entries;
  });
</script>

{#if items.length > 0}
  <Menu label={m.actions()} {items} placement={{ side: 'bottom', align: 'end' }}>
    {#snippet trigger(props)}
      <IconButton
        icon={Ellipsis}
        variant="secondary"
        label={m.more()}
        onfocus={prepare}
        onpointerenter={prepare}
        onpointerdown={prepare}
        {...props}
      />
    {/snippet}
  </Menu>
{/if}
