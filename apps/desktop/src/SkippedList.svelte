<script lang="ts">
  import type { Skipped } from './api'
  import { count } from './format'

  let { skipped, title = 'left alone' }: { skipped: Skipped[]; title?: string } = $props()
  const LIMIT = 200
</script>

{#if skipped.length > 0}
  <p>{count(skipped.length, 'file')} {title}:</p>
  <ul class="list">
    {#each skipped.slice(0, LIMIT) as { path, reason }}
      <li>
        <div class="grow">
          <div class="path">{path}</div>
          <div class="muted">{reason}</div>
        </div>
      </li>
    {/each}
    {#if skipped.length > LIMIT}
      <li class="muted">and {count(skipped.length - LIMIT, 'more file')}</li>
    {/if}
  </ul>
{/if}

<style>
  ul {
    overflow: auto;
    min-height: 60px;
  }
</style>
