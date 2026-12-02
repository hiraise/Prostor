<script lang="ts">
  // The on/off switch of a rule: a track with a knob; the state never rests on color alone
  // (UI-032). Its name comes from the rule's own label, its note from what the rule lacks. The
  // whole control is the target, so it keeps the smallest touch size (§11).
  interface Props {
    checked: boolean;
    labelledby: string;
    describedby?: string;
    disabled?: boolean;
    /** Why the switch cannot move; the tooltip. */
    title?: string;
    onclick: () => void;
  }

  let { checked, labelledby, describedby, disabled = false, title, onclick }: Props = $props();
</script>

<button
  type="button"
  role="switch"
  aria-checked={checked}
  aria-labelledby={labelledby}
  aria-describedby={describedby}
  {disabled}
  {title}
  {onclick}
>
  <span class="knob" aria-hidden="true"></span>
</button>

<style>
  button {
    flex: none;
    display: flex;
    align-items: center;
    width: 3rem;
    height: 2rem;
    padding: 2px;
    border: 1px solid var(--color-border-control);
    border-radius: var(--radius-full);
    background: var(--color-surface);
    cursor: pointer;
    transition: background 120ms ease;
  }

  button[aria-checked='true'] {
    background: var(--color-brand);
    border-color: var(--color-brand);
    justify-content: flex-end;
  }

  button:disabled {
    cursor: not-allowed;
    opacity: 0.6;
  }

  .knob {
    width: calc(2rem - 6px);
    height: calc(2rem - 6px);
    border-radius: var(--radius-full);
    background: var(--color-surface);
    box-shadow: 0 1px 2px rgb(0 0 0 / 25%);
    transition: background 120ms ease;
  }

  button:not([aria-checked='true']) .knob {
    background: var(--color-border-control);
  }

  @media (pointer: coarse) {
    button {
      width: 3.5rem;
      height: 2.75rem;
    }

    .knob {
      width: calc(2.75rem - 8px);
      height: calc(2.75rem - 8px);
    }
  }

  @media (forced-colors: active) {
    button {
      border-color: ButtonBorder;
    }

    button[aria-checked='true'] .knob {
      background: HighlightText;
    }
  }
</style>
