<script lang="ts">
  import type { Snippet } from 'svelte'

  let { title, onclose, children }: { title: string; onclose: () => void; children: Snippet } =
    $props()
  let dialog: HTMLDialogElement
  $effect(() => dialog.showModal())
</script>

<dialog bind:this={dialog} {onclose} aria-label={title}>
  <h2>{title}</h2>
  {@render children()}
</dialog>

<style>
  dialog {
    width: min(560px, 90vw);
    max-height: 80vh;
    padding: 20px;
    border: 1px solid var(--line);
    border-radius: 10px;
    background: var(--panel);
    color: var(--text);
  }
  dialog[open] {
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  dialog::backdrop {
    background: rgb(0 0 0 / 0.45);
  }
</style>
