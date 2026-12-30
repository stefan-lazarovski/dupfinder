<script lang="ts">
  import { api, type Checked, type Done } from './api'
  import type { GroupRow, Kind, Level, Progress, Results, Skipped } from './api'
  import Dialog from './Dialog.svelte'
  import { count, levelName, size } from './format'
  import GroupList from './GroupList.svelte'
  import Preview from './Preview.svelte'
  import Player from './Player.svelte'
  import ProblemList from './ProblemList.svelte'
  import Quarantine from './Quarantine.svelte'
  import SkippedList from './SkippedList.svelte'

  type Tab = 'duplicates' | 'quarantine' | 'protected'

  let tab = $state<Tab>('duplicates')
  let startError = $state('')
  let ready = $state(false)
  let kind = $state<Kind>('music')
  /** The pictures shown next to each other. */
  let comparing = $state.raw<GroupRow | null>(null)
  let folders = $state.raw<string[]>([])
  let protectedFolders = $state.raw<string[]>([])
  let quarantined = $state(0)
  let results = $state.raw<Results | null>(null)
  let ticked = $state.raw<ReadonlySet<number>>(new Set())
  /** Set while a command runs. */
  let progress = $state.raw<Progress | null>(null)
  let canCancel = $state(false)
  let busy = $derived(progress !== null)
  let confirming = $state.raw<Checked | null>(null)
  let tickedBroken = $state.raw<ReadonlySet<number>>(new Set())
  /** Whether the user confirms moving broken files, not duplicates. */
  let confirmingBroken = $state(false)
  let message = $state.raw<{ title: string; text: string; skipped: Skipped[] } | null>(null)
  let filter = $state<Level | 'all' | 'kept' | 'problems'>('all')
  let search = $state('')
  let player = $state<Player>()
  let list = $state<GroupList>()

  async function run<T>(text: string, action: () => Promise<T>): Promise<T | undefined> {
    if (busy) return
    progress = { text, done: 0, total: 0 }
    try {
      return await action()
    } catch (e) {
      message = { title: 'That did not work', text: String(e), skipped: [] }
    } finally {
      progress = null
      canCancel = false
    }
  }

  async function start() {
    try {
      const state = await api.start()
      kind = state.kind
      folders = state.folders
      protectedFolders = state.protected
      quarantined = state.quarantined
      ready = true
      if (state.warnings.length > 0) {
        const title = 'An earlier move was interrupted'
        const text = 'Connect the drive with these files and start Dupfinder again.'
        message = { title, text, skipped: state.warnings }
      }
    } catch (e) {
      startError = String(e)
    }
  }
  start()

  async function choose(next: Kind) {
    if (next === kind) return
    player?.stop()
    const found = await run('Updating folders', () => api.setKind(next))
    if (!found) return
    kind = next
    folders = found
    results = null
    ticked = new Set()
    tickedBroken = new Set()
  }

  async function scan() {
    player?.stop()
    const found = await run('Looking for files', () => {
      canCancel = true
      return api.scan((next) => {
        if (busy) progress = next
      })
    })
    if (!found) return
    results = found
    ticked = new Set(allFiles(found).flatMap((file) => (file.suggested ? [file.id] : [])))
    tickedBroken = new Set(found.problems.flatMap(({ id, suggested }) => (suggested && id !== null ? [id] : [])))
    filter = 'all'
    search = ''
    list?.scrollToTop()
  }

  const allFiles = (from: Results) => from.groups.flatMap((group) => group.files)

  /** Shows what is left after files moved. Ticks stay if they are still possible. */
  async function refresh() {
    const found = await run('Updating the results', api.results)
    if (!found) return
    const left = new Set(allFiles(found).flatMap((file) => (file.removable ? [file.id] : [])))
    results = found
    if (filter === 'problems' && found.problems.length === 0) filter = 'all'
    if (filter === 'kept' && found.kept.length === 0) filter = 'possible'
    ticked = new Set([...ticked].filter((id) => left.has(id)))
    const broken = new Set(found.problems.flatMap(({ id, removable }) => (removable ? [id] : [])))
    tickedBroken = new Set([...tickedBroken].filter((id) => broken.has(id)))
  }

  async function confirm(action: () => Promise<Checked>, broken: boolean) {
    const checked = await run('Checking files', action)
    if (!checked) return
    confirmingBroken = broken
    confirming = checked
  }

  function tick(changes: Map<number, boolean>) {
    const next = new Set(ticked)
    for (const [id, on] of changes) {
      if (on) next.add(id)
      else next.delete(id)
    }
    ticked = next
  }

  /** Takes a Possible match off the list, or puts it back. */
  async function decide(group: GroupRow) {
    const [a, b] = group.files
    if (!results || busy || !a || !b) return
    if (filter === 'kept') {
      const done = await run('Updating the results', async () => {
        await api.compareAgain(a.id, b.id)
        return true
      })
      if (done) await refresh()
      return
    }
    try {
      await api.keepBoth(a.id, b.id)
    } catch (e) {
      message = { title: 'This pair stays in the list', text: String(e), skipped: [] }
      return
    }
    const groups = results.groups.filter((other) => other !== group)
    results = { ...results, groups, kept: [...results.kept, group] }
    // Nothing hidden may move. A file with a better exact copy is ticked because of that copy.
    tick(new Map([a, b].flatMap((file) => (file.better ? [] : [[file.id, false] as const]))))
  }

  async function clean() {
    confirming = null
    player?.stop()
    const done = await run('Moving files', () => {
      canCancel = true
      return api.clean((next) => {
        if (busy) progress = next
      })
    })
    if (!done) return
    quarantined += done.files
    await refresh()
    showResult(`${count(done.files, 'file')} moved to quarantine`, done)
  }

  function showResult(title: string, done: Done) {
    const text = done.cancelled ? 'You stopped it. The other files were not touched.' : ''
    message = { title, text, skipped: done.skipped }
  }

  async function protect(action: () => Promise<string[]>) {
    const changed = await run('Updating protected folders', action)
    if (!changed) return
    protectedFolders = changed
    await refresh()
  }

  async function show(file: { id: number }) {
    try {
      await api.showInFolder(file.id)
    } catch (e) {
      message = { title: 'The folder cannot be opened', text: String(e), skipped: [] }
    }
  }

  let searchable = $derived(
    ((filter === 'kept' ? results?.kept : results?.groups) ?? []).map((group) => ({
      group,
      text: group.files
        .map((f) => [f.folder, f.name, f.artist, f.title, f.taken].join('\n'))
        .join('\n')
        .toLowerCase(),
    })),
  )
  let shown = $derived.by(() => {
    const wanted = search.trim().toLowerCase()
    return searchable
      .filter(({ group }) => filter === 'all' || filter === 'kept' || group.level === filter)
      .filter(({ text }) => text.includes(wanted))
      .map(({ group }) => group)
  })
  let counts = $derived.by(() => {
    const counts = { identical: 0, same_audio: 0, likely: 0, possible: 0 }
    for (const group of results?.groups ?? []) counts[group.level] += 1
    return counts
  })
  let tickedBytes = $derived.by(() => {
    const sizes = new Map(results ? allFiles(results).map((file) => [file.id, file.size]) : [])
    return [...ticked].reduce((sum, id) => sum + (sizes.get(id) ?? 0), 0)
  })
  const levels: Level[] = ['identical', 'same_audio', 'likely', 'possible']
</script>

{#snippet tabButton(name: Tab, label: string)}
  <button class="tab" aria-current={tab === name ? 'page' : undefined} onclick={() => (tab = name)}>
    {label}
  </button>
{/snippet}

{#snippet filterButton(name: Level | 'all' | 'kept' | 'problems', label: string, n: number)}
  <button
    class="plain filter"
    aria-pressed={filter === name}
    onclick={() => {
      filter = name
      list?.scrollToTop()
    }}
  >
    {label} <span class="muted">{n.toLocaleString('en')}</span>
  </button>
{/snippet}

<div class="app">
  {#if startError}
    <div class="center">
      <h2>Dupfinder cannot start</h2>
      <p class="path">{startError}</p>
      <button
        class="primary"
        onclick={() => {
          startError = ''
          start()
        }}>Try again</button
      >
    </div>
  {:else if ready}
    <nav class="row">
      {@render tabButton('duplicates', 'Duplicates')}
      {@render tabButton('quarantine', quarantined ? `Quarantine (${quarantined})` : 'Quarantine')}
      {@render tabButton('protected', 'Protected folders')}
    </nav>

    <div class={['view', { hidden: tab !== 'duplicates' }]}>
      <div class="folders row">
        <div class="kinds" role="group" aria-label="What to look for">
          {#each [['music', 'Music'], ['pictures', 'Pictures']] as const as [name, label]}
            <button
              class="plain filter"
              aria-pressed={kind === name}
              disabled={busy}
              onclick={() => choose(name)}>{label}</button
            >
          {/each}
        </div>
        <div class="grow chips">
          {#each folders as folder, index (folder)}
            <span class="chip">
              <span class="cut" title={folder}>{folder}</span>
              <button
                class="plain"
                disabled={busy}
                aria-label="Do not scan {folder}"
                onclick={async () => {
                  folders = (await run('Updating folders', () => api.removeFolder(index))) ?? folders
                }}>Remove</button
              >
            </span>
          {:else}
            <span class="muted">No folders yet</span>
          {/each}
        </div>
        <button
          disabled={busy}
          onclick={async () => {
            folders = (await run('Choosing folders', api.addFolders)) ?? folders
          }}>Add folder…</button
        >
        <button class="primary" disabled={busy || folders.length === 0} onclick={scan}>
          Scan
        </button>
      </div>

      {#if results}
        <div class="filters row">
          {@render filterButton('all', 'All', results.groups.length)}
          {#each levels as level}
            {@render filterButton(level, levelName(level, kind), counts[level])}
          {/each}
          {#if results.kept.length > 0 || filter === 'kept'}
            {@render filterButton('kept', 'Kept both', results.kept.length)}
          {/if}
          {#if results.problems.length > 0}
            {@render filterButton('problems', 'Problems', results.problems.length)}
          {/if}
          <span class="grow"></span>
          <input
            type="search"
            placeholder={kind === 'pictures' ? 'Search names, folders, dates' : 'Search names, folders and tags'}
            aria-label="Search"
            bind:value={search}
            oninput={() => list?.scrollToTop()}
          />
        </div>
        {#if filter === 'problems'}
          <ProblemList
            problems={results.problems}
            ticked={tickedBroken}
            playing={player?.playing() ?? null}
            disabled={busy}
            onplay={(file) => player?.toggle(file, file.id)}
            onshow={show}
            ontick={(id, on) => {
              const next = new Set(tickedBroken)
              if (on) next.add(id)
              else next.delete(id)
              tickedBroken = next
            }}
            onmove={() => confirm(() => api.checkBroken([...tickedBroken]), true)}
          />
        {:else if shown.length === 0}
          <div class="center">
            <h2>{results.groups.length + results.kept.length === 0 ? 'No duplicates found' : 'Nothing matches'}</h2>
            <p class="muted">
              {results.groups.length + results.kept.length === 0
                ? `Dupfinder checked ${count(results.files, 'file')}.`
                : 'Try another search or filter.'}
            </p>
          </div>
        {:else}
          {#if filter === 'possible'}
            <p class="hint">
              {kind === 'pictures'
                ? 'These may be different pictures. Click one to compare them, then tick the ones to remove.'
                : 'These may be different versions of a song. Listen first, then tick the ones to remove.'}
              The most similar pairs come first. “Keep both” takes a pair off the list.
            </p>
          {:else if filter === 'kept'}
            <p class="hint">You chose to keep both files of these pairs. “Compare again” puts a pair back in the list.</p>
          {/if}
          <GroupList
            bind:this={list}
            {kind}
            groups={shown}
            roots={folders}
            {ticked}
            playing={player?.playing() ?? null}
            disabled={busy}
            ontick={tick}
            onopen={(file, group) => {
              if (kind === 'pictures') comparing = group
              else player?.toggle(file, group)
            }}
            onshow={show}
            ondecide={decide}
            kept={filter === 'kept'}
          />
        {/if}
        {#if filter !== 'problems' && filter !== 'kept'}
          <footer class="row">
            <span class="grow">
              {count(ticked.size, 'file')} ticked, {size(tickedBytes)}
            </span>
            <button
              class="primary"
              disabled={busy || ticked.size === 0}
              onclick={() => confirm(() => api.check([...ticked]), false)}>Move to quarantine…</button
            >
          </footer>
        {/if}
      {:else}
        <div class="center">
          <h2>Find duplicate {kind === 'pictures' ? 'pictures' : 'songs'}</h2>
          <p class="muted">
            Add your {kind === 'pictures' ? 'picture' : 'music'} folders and scan. Scanning never changes your files. The first scan of a
            large collection takes a while, later ones are quick.
          </p>
        </div>
      {/if}
    </div>

    {#if tab === 'quarantine'}
      <Quarantine
        {run}
        {busy}
        onchange={(left) => {
          const changed = left !== quarantined
          quarantined = left
          if (changed) refresh()
        }}
        onresult={showResult}
      />
    {:else if tab === 'protected'}
      <div class="page">
        <div class="row">
          <div class="grow">
            <h2>Protected folders</h2>
            <p class="muted">Files in these folders are never moved, and are kept over other copies.</p>
          </div>
          <button disabled={busy} onclick={() => protect(api.protect)}>Add folder…</button>
        </div>
        {#if protectedFolders.length > 0}
          <ul class="list">
            {#each protectedFolders as folder, index (folder)}
              <li>
                <span class="grow path">{folder}</span>
                <button disabled={busy} onclick={() => protect(() => api.unprotect(index))}>
                  Stop protecting
                </button>
              </li>
            {/each}
          </ul>
        {/if}
      </div>
    {/if}
  {/if}

  <Player
    bind:this={player}
    onerror={(text) => (message = { title: 'Playback failed', text, skipped: [] })}
  />

  {#if progress}
    <div class="progress row" role="status">
      <span class="grow">{progress.text}</span>
      {#if progress.total > 0}
        <progress value={progress.done} max={progress.total}></progress>
      {:else}
        <progress></progress>
      {/if}
      {#if canCancel}
        <button onclick={() => api.cancel()}>Cancel</button>
      {/if}
    </div>
  {/if}
</div>

{#if comparing}
  <Dialog
    title={`${levelName(comparing.level, kind)}: ${count(comparing.files.length, 'picture')}`}
    wide
    onclose={() => (comparing = null)}
  >
    <div class="compare">
      {#each comparing.files as file (file.id)}
        <figure>
          <div class="large"><Preview {file} /></div>
          <figcaption>
            <div class="cut" title={file.name}>{file.name}</div>
            <div class="cut muted" title={file.folder}>{file.folder}</div>
          </figcaption>
        </figure>
      {/each}
    </div>
    <div class="row">
      <span class="grow muted">{comparing.reason}</span>
      <button class="primary" onclick={() => (comparing = null)}>Close</button>
    </div>
  </Dialog>
{:else if confirming}
  {const { files, likely, possible, parts, bytes, skipped } = $derived(confirming)}
  <Dialog
    title={files === 0 ? 'Nothing to move' : `Move ${count(files, confirmingBroken ? 'broken file' : 'file')} to quarantine?`}
    onclose={() => (confirming = null)}
  >
    {#if files > 0}
      <p>
        {size(bytes)} in total. You can restore them from the Quarantine tab until you delete them.
      </p>
    {/if}
    {#if likely > 0}
      <p>
        <b>{count(likely, 'file')}</b>
        {kind === 'pictures'
          ? 'only looked the same as the copy you keep. Compare them first if you have not.'
          : 'only sounded the same as the copy you keep. Listen first if you have not.'}
      </p>
    {/if}
    {#if possible > 0}
      <p>
        <b>{count(possible, 'file')}</b>
        {kind === 'pictures'
          ? 'only looked similar to the one you keep, and can be a different picture. Compare them first if you have not.'
          : 'only partly sounded like the one you keep, and can be a different version. Listen first if you have not.'}
      </p>
    {/if}
    {#if parts > 0}
      <p>
        <b>{count(parts, 'file')}</b> still {parts === 1 ? 'has' : 'have'} part of a song. Listen first if you have not.
      </p>
    {/if}
    <SkippedList {skipped} />
    <div class="row">
      <span class="grow"></span>
      <button onclick={() => (confirming = null)}>Cancel</button>
      {#if files > 0}
        <button class="primary" onclick={clean}>Move files</button>
      {/if}
    </div>
  </Dialog>
{:else if message}
  <Dialog title={message.title} onclose={() => (message = null)}>
    {#if message.text}<p class="path">{message.text}</p>{/if}
    <SkippedList skipped={message.skipped} />
    <div class="row">
      <span class="grow"></span>
      <button class="primary" onclick={() => (message = null)}>OK</button>
    </div>
  </Dialog>
{/if}

<style>
  .app,
  .view {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .view {
    flex: 1;
  }
  .view.hidden {
    display: none;
  }
  nav {
    gap: 4px;
    padding: 8px 12px 0;
    border-bottom: 1px solid var(--line);
    background: var(--panel);
  }
  .tab {
    border: none;
    border-bottom: 2px solid transparent;
    border-radius: 6px 6px 0 0;
    background: none;
    padding: 8px 12px;
  }
  .tab[aria-current] {
    border-bottom-color: var(--accent);
    font-weight: 600;
  }
  .folders,
  .filters,
  footer {
    padding: 10px 16px;
  }
  .filters {
    padding-top: 0;
    gap: 4px;
    border-bottom: 1px solid var(--line);
  }
  .filter[aria-pressed='true'] {
    background: var(--tint);
    font-weight: 600;
  }
  .filters input {
    width: 250px;
  }
  .kinds {
    display: flex;
    gap: 4px;
  }
  .compare {
    display: flex;
    gap: 14px;
    overflow-x: auto;
  }
  figure {
    flex: 1 0 300px;
    min-width: 0;
    margin: 0;
  }
  .large {
    height: 60vh;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    max-height: 110px;
    overflow: auto;
  }
  .chip {
    display: flex;
    align-items: center;
    max-width: 100%;
    padding-left: 10px;
    border: 1px solid var(--line);
    border-radius: 6px;
    background: var(--panel);
  }
  .hint {
    padding: 10px 16px 0;
  }
  footer {
    border-top: 1px solid var(--line);
    background: var(--panel);
  }
  .center {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 10px;
    padding: 20px;
    text-align: center;
  }
  .center p {
    max-width: 460px;
  }
  .progress {
    padding: 8px 16px;
    border-top: 1px solid var(--line);
    background: var(--tint);
  }
  progress {
    width: 220px;
    accent-color: var(--accent);
  }
</style>
