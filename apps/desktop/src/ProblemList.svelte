<script lang="ts">
  import type { Playable, Problem } from './api'
  import { count } from './format'

  type Props = {
    problems: Problem[]
    ticked: ReadonlySet<number>
    playing: number | null
    disabled: boolean
    ontick: (id: number, on: boolean) => void
    onplay: (file: Playable) => void
    onshow: (file: { id: number }) => void
    onmove: () => void
  }
  let { problems, ticked, playing, disabled, ontick, onplay, onshow, onmove }: Props = $props()

  let broken = $derived(problems.filter((problem) => problem.removable))
  let others = $derived(problems.filter((problem) => !problem.removable))

  function play(id: number, { path, seconds }: Problem) {
    const at = path.lastIndexOf('\\')
    onplay({ id, seconds, name: path.slice(at + 1), folder: path.slice(0, Math.max(at, 0)) })
  }
</script>

{#snippet row(problem: Problem)}
  {const { id, path, detail, removable, playable } = $derived(problem)}
  <li>
    {#if id !== null && removable}
      <input
        type="checkbox"
        aria-label="Remove {path}"
        {disabled}
        checked={ticked.has(id)}
        onchange={(e) => ontick(id, e.currentTarget.checked)}
      />
    {/if}
    {#if id !== null && playable}
      <button onclick={() => play(id, problem)} aria-label="Play {path}">
        {playing === id ? 'Pause' : 'Play'}
      </button>
    {/if}
    <div class="grow">
      <div class="path">{path}</div>
      <div class="muted">{detail}</div>
    </div>
    {#if id !== null}
      <button class="plain" onclick={() => onshow({ id })}>Show in folder</button>
    {/if}
  </li>
{/snippet}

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
      {#each broken as problem (problem.path)}
        {@render row(problem)}
      {/each}
    </ul>
  {/if}
  {#if others.length > 0}
    <p>
      {count(others.length, 'file')} not fully checked. They can be fine, so they are never moved
      from here. If there is no Play button, open the folder and try your own player.
    </p>
    <ul class="list">
      {#each others as problem}
        {@render row(problem)}
      {/each}
    </ul>
  {/if}
</div>

<style>
  li {
    content-visibility: auto;
    contain-intrinsic-height: auto 56px;
  }
</style>
