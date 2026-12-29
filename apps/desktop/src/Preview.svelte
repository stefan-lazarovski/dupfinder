<script lang="ts">
  import { pictureUrl, type FileRow } from './api'

  let { file }: { file: FileRow } = $props()
  /** The file whose preview failed. HEIC and TIFF cannot be drawn here. */
  let failed = $state<number | null>(null)
  let extension = $derived(file.name.slice(file.name.lastIndexOf('.') + 1).toUpperCase())
</script>

{#if failed === file.id}
  <span class="none muted" title="No preview for this file">{extension}</span>
{:else}
  <img
    src={pictureUrl(file.id)}
    alt={file.name}
    decoding="async"
    draggable="false"
    onerror={() => (failed = file.id)}
  />
{/if}

<style>
  img,
  .none {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .none {
    display: grid;
    place-items: center;
    min-height: 60px;
    border: 1px dashed var(--line);
    border-radius: 4px;
  }
</style>
