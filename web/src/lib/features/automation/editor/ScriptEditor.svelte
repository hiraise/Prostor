<script lang="ts" module>
  // CodeMirror 6, the text of a rule's module (AUT-112). The editor's page imports this
  // component by a dynamic import, so CodeMirror's chunk loads with that page alone and stays
  // out of the shell (`make size`). The colors are the app's own code palette.
  import { HighlightStyle, syntaxHighlighting } from '@codemirror/language';
  import { javascript } from '@codemirror/lang-javascript';
  import { linter, setDiagnostics, type Diagnostic } from '@codemirror/lint';
  import { Compartment, EditorState, Transaction } from '@codemirror/state';
  import { EditorView } from '@codemirror/view';
  import { tags } from '@lezer/highlight';
  import { basicSetup } from 'codemirror';

  const highlight = HighlightStyle.define([
    { tag: tags.comment, color: 'var(--code-comment)', fontStyle: 'italic' },
    {
      tag: [tags.keyword, tags.controlKeyword, tags.moduleKeyword],
      color: 'var(--code-keyword)',
    },
    { tag: [tags.string, tags.special(tags.string)], color: 'var(--code-string)' },
    { tag: [tags.number, tags.bool, tags.null, tags.atom], color: 'var(--code-number)' },
    { tag: [tags.typeName, tags.className, tags.namespace], color: 'var(--code-type)' },
    { tag: [tags.propertyName, tags.attributeName], color: 'var(--code-attribute)' },
    {
      tag: [
        tags.function(tags.variableName),
        tags.function(tags.propertyName),
        tags.definition(tags.variableName),
        tags.definition(tags.propertyName),
      ],
      color: 'var(--code-title)',
    },
    { tag: tags.meta, color: 'var(--code-meta)' },
  ]);

  const theme = EditorView.theme({
    '&': {
      backgroundColor: 'var(--code-bg)',
      color: 'var(--code-text)',
      border: '1px solid var(--color-border-control)',
      borderRadius: 'var(--radius-md)',
      fontSize: 'var(--text-sm)',
    },
    '&.cm-focused': { outline: 'var(--focus-width) solid var(--color-focus)' },
    '.cm-content': { fontFamily: 'var(--font-mono)', padding: 'var(--space-2) 0' },
    '.cm-line': { padding: '0 var(--space-3)' },
    '.cm-gutters': {
      backgroundColor: 'var(--code-bg)',
      color: 'var(--color-text-faint)',
      border: 'none',
      fontFamily: 'var(--font-mono)',
    },
    '.cm-activeLine': { backgroundColor: 'var(--color-hover)' },
    '.cm-activeLineGutter': { backgroundColor: 'var(--color-hover)' },
    '.cm-selectionBackground, &.cm-focused .cm-selectionBackground, ::selection': {
      backgroundColor: 'var(--color-selected)',
    },
    '.cm-cursor': { borderLeftColor: 'var(--color-text)' },
    '.cm-tooltip': {
      border: '1px solid var(--color-border)',
      borderRadius: 'var(--radius-md)',
      backgroundColor: 'var(--color-surface-raised)',
      color: 'var(--color-text)',
    },
  });
</script>

<script lang="ts">
  import { redo, undo } from '@codemirror/commands';
  import { untrack } from 'svelte';

  import type { RuleProblem } from '#lib/api/schema.gen.ts';
  import { createMatchState, match } from '#lib/shortcuts/match.ts';
  import { enter, leave } from '#lib/shortcuts/registry.svelte.ts';
  import { tables } from '#lib/shortcuts/tables/index.ts';
  import { isTypingFocus } from '#lib/shortcuts/typing.ts';

  interface Props {
    value: string;
    /** Every change of the text. */
    onchange?: (text: string) => void;
    readonly?: boolean;
    /** The last compile's problems (AUT-014): underlined where the line is known. */
    problems?: readonly RuleProblem[];
    label: string;
    /** `Ctrl/⌘+S`. */
    onsave?: () => void;
    /** `F2`. */
    onrename?: () => void;
  }

  let {
    value,
    onchange,
    readonly = false,
    problems = [],
    label,
    onsave,
    onrename,
  }: Props = $props();

  // The `script` context (step 2.2 §3): while the editor holds the focus, the bindings of its
  // table act here first — in the capture phase, and the event stops, so the editor does not
  // act on the same key twice. The global table stays the shell's.
  const SCRIPT_TABLES = { ...tables, global: [] };
  const keys = createMatchState(isTypingFocus);
  const editable = new Compartment();

  let host: HTMLDivElement | undefined = $state();
  let view: EditorView | null = null;

  /** The document becomes `text` without a history step. */
  function replace(text: string): void {
    if (!view) return;
    view.dispatch({
      changes: { from: 0, to: view.state.doc.length, insert: text },
      annotations: Transaction.addToHistory.of(false),
    });
  }

  /** The problems as the editor underlines them (AUT-014): the line each one names. */
  function diagnostics(state: EditorState, found: readonly RuleProblem[]): Diagnostic[] {
    return found.flatMap((problem) => {
      const line = state.doc.line(Math.max(1, Math.min(problem.line ?? 1, state.doc.lines)));
      return [
        { from: line.from, to: line.to, severity: 'error' as const, message: problem.message },
      ];
    });
  }

  $effect(() => {
    if (!host) return;
    const created = new EditorView({
      state: EditorState.create({
        doc: untrack(() => value),
        extensions: [
          basicSetup,
          javascript(),
          linter((): Diagnostic[] => []),
          theme,
          syntaxHighlighting(highlight),
          editable.of(EditorView.editable.of(true)),
          EditorView.lineWrapping,
          EditorView.contentAttributes.of({
            'aria-label': untrack(() => label),
            spellcheck: 'false',
          }),
          EditorView.updateListener.of((update) => {
            if (update.docChanged) onchange?.(update.state.doc.toString());
          }),
          EditorView.domEventHandlers({
            focus: () => {
              enter('script');
              return false;
            },
            blur: () => {
              leave('script');
              return false;
            },
          }),
        ],
      }),
      parent: host,
    });
    view = created;
    return () => {
      leave('script');
      created.destroy();
      view = null;
    };
  });

  // Text from outside — another module, or the saved text back — replaces the document.
  $effect(() => {
    const text = value;
    if (view && view.state.doc.toString() !== text) replace(text);
  });

  $effect(() => {
    view?.dispatch({ effects: editable.reconfigure(EditorView.editable.of(!readonly)) });
  });

  $effect(() => {
    if (view) setDiagnostics(view.state, diagnostics(view.state, problems));
  });

  function keydown(event: KeyboardEvent): void {
    const binding = match(event, SCRIPT_TABLES, 'script', keys);
    if (!binding) return;
    event.preventDefault();
    event.stopPropagation();
    if (binding.id === 'script.save') onsave?.();
    else if (binding.id === 'script.rename') onrename?.();
    else if (binding.id === 'script.undo' && view) undo(view);
    else if (binding.id === 'script.redo' && view) redo(view);
  }

  export function undoLast(): void {
    if (view) undo(view);
  }

  export function redoLast(): void {
    if (view) redo(view);
  }

  /** Puts the cursor on a line — a problem's — where the person sees it. */
  export function goTo(line: number): void {
    if (!view) return;
    const at = view.state.doc.line(Math.max(1, Math.min(line, view.state.doc.lines)));
    view.dispatch({
      selection: { anchor: at.from },
      effects: EditorView.scrollIntoView(at.from, { y: 'center' }),
    });
    view.focus();
  }
</script>

<div class="script-editor" bind:this={host} onkeydowncapture={keydown}></div>

<style>
  .script-editor {
    display: grid;
    min-width: 0;
  }
  .script-editor :global(.cm-editor) {
    max-height: 26rem;
  }
  .script-editor :global(.cm-scroller) {
    overflow: auto;
  }
</style>
