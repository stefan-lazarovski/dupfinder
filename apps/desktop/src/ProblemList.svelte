<script lang="ts">
  import type { Problem } from './api'
  import { count } from './format'
  import SkippedList from './SkippedList.svelte'

  type Props = {
    problems: Problem[]
    ticked: ReadonlySet<number>
    disabled: boolean
    ontick: (id: number, on: boolean) => void
    onmove: () => void
  }
  let { problems, ticked, disabled, ontick, onmove }: Props = $props()

  let broken = $derived(problems.flatMap(({ id, ...rest }) => (id === null ? [] : [{ id, ...rest }])))
  let others = $derived(problems.filter((problem) => problem.id === null))
</script>

<div class="page">
  {#if broken.length > 0}
    <div class="row">
      <p class="grow">
        {count(broken.length, 'broken file')}. Files without any sound are ticked. If part of a song
        is left, listen first and tick the file yourself.
      </p>
      <button {disabled} hidden={ticked.size === 0} onclick={onmove}>
        Move {count(ticked.size, 'broken file')} to quarantine…
      </button>
    </div>
    <ul class="list">
      {#each broken as { id, path, detail } (id)}
        <li>
          <input
            type="checkbox"
            aria-label="Remove {path}"
            {disabled}
            checked={ticked.has(id)}
            onchange={(e) => ontick(id, e.currentTarget.checked)}
          />
          <div class="grow">
            <div class="path">{path}</div>
            <div class="muted">{detail}</div>
          </div>
        </li>
      {/each}
    </ul>
  {/if}
  {#if others.length > 0}
    <p class="muted">
      The files below could not be fully checked. They can be fine, so they are never moved from
      here. Play them to find out.
    </p>
  {/if}
  <SkippedList
    title="not fully checked"
    skipped={others.map(({ path, detail }) => ({ path, reason: detail }))}
  />
</div>

<style>
  li {
    content-visibility: auto;
    contain-intrinsic-height: auto 56px;
  }
</style>
