<script lang="ts">
  import { api, type Done, type Quarantined } from './api'
  import Dialog from './Dialog.svelte'
  import { count, size } from './format'

  type Props = {
    /** Runs a command, and shows its error if it fails. */
    run: <T>(text: string, action: () => Promise<T>) => Promise<T | undefined>
    busy: boolean
    onchange: (left: number) => void
    onresult: (title: string, done: Done) => void
  }
  let { run, busy, onchange, onresult }: Props = $props()

  const SHOWN = 500
  let files = $state.raw<Quarantined[]>([])
  let chosen = $state.raw<ReadonlySet<number>>(new Set())
  let emptying = $state(false)
  let typed = $state('')
  let bytes = $derived(files.reduce((sum, file) => sum + file.size, 0))

  const DAMAGE = {
    empty: 'Empty file',
    no_sound: 'No sound in it',
    part_of_song: 'Only part of a song',
  }
  function about({ kept, damage }: Quarantined) {
    if (kept !== null) return `Kept: ${kept}`
    return damage ? DAMAGE[damage] : 'No copy was kept'
  }

  async function load() {
    const loaded = await run('Loading', api.quarantine)
    if (!loaded) return
    files = loaded
    chosen = new Set()
    onchange(loaded.length)
  }
  load()

  function choose(id: number, on: boolean) {
    const next = new Set(chosen)
    if (on) next.add(id)
    else next.delete(id)
    chosen = next
  }

  async function restore(ids: number[]) {
    const done = await run('Restoring files', () => api.restore(ids))
    await load()
    if (done) onresult(`${count(done.files, 'file')} restored`, done)
  }

  async function empty() {
    // Exactly the files listed here, even if there are more by now.
    const ids = files.map((file) => file.id)
    const word = typed
    emptying = false
    const done = await run('Deleting files', () => api.delete(ids, word))
    await load()
    if (done) onresult(`${count(done.files, 'file')} deleted`, done)
  }
</script>

<div class="page">
  <div class="row">
    <div class="grow">
      <h2>Quarantine</h2>
      <p class="muted">
        {files.length === 0
          ? 'Files you clean up are kept here until you delete them.'
          : `${count(files.length, 'file')}, ${size(bytes)}. They still use disk space.`}
      </p>
    </div>
    <button disabled={busy || chosen.size === 0} onclick={() => restore([...chosen])}>
      Restore selected
    </button>
    <button
      disabled={busy || files.length === 0}
      onclick={() => restore(files.map((file) => file.id))}>Restore all</button
    >
    <button
      disabled={busy || files.length === 0}
      onclick={() => {
        typed = ''
        emptying = true
      }}>Delete all…</button
    >
  </div>
  {#if files.length > 0}
    <ul class="list">
      {#each files.slice(0, SHOWN) as file (file.id)}
        <li>
          <input
            type="checkbox"
            aria-label="Select {file.path}"
            disabled={busy}
            checked={chosen.has(file.id)}
            onchange={(e) => choose(file.id, e.currentTarget.checked)}
          />
          <div class="grow">
            <div class="path">{file.path}</div>
            <div class="path muted">{about(file)}</div>
          </div>
          <span>{size(file.size)}</span>
        </li>
      {/each}
      {#if files.length > SHOWN}
        <li class="muted">
          and {count(files.length - SHOWN, 'more file')}, included in “Restore all” and “Delete all”
        </li>
      {/if}
    </ul>
  {/if}
</div>

{#if emptying}
  <Dialog title="Delete {count(files.length, 'file')} for good?" onclose={() => (emptying = false)}>
    <p>
      This frees {size(bytes)} and cannot be undone. The files do not go to the Recycle Bin. A file is
      left alone if the copy you kept is gone.
    </p>
    <form
      onsubmit={(e) => {
        e.preventDefault()
        if (typed.trim() === 'delete') empty()
      }}
    >
      <label for="typed">Type <b>delete</b> to continue</label>
      <input id="typed" type="text" autocomplete="off" bind:value={typed} />
      <div class="row">
        <span class="grow"></span>
        <button type="button" onclick={() => (emptying = false)}>Cancel</button>
        <button class="danger" disabled={typed.trim() !== 'delete'}>Delete files</button>
      </div>
    </form>
  </Dialog>
{/if}

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
</style>
