<script lang="ts">
  import type { FileRow, GroupRow, Kind } from './api'
  import { count, levelName, size, time } from './format'
  import Preview from './Preview.svelte'

  type Props = {
    kind: Kind
    groups: GroupRow[]
    /** The scanned folders, to shorten paths. */
    roots: string[]
    ticked: ReadonlySet<number>
    playing: number | null
    disabled: boolean
    ontick: (changes: Map<number, boolean>) => void
    /** Plays a song, or shows the pictures of a group. */
    onopen: (file: FileRow, group: GroupRow) => void
    onshow: (file: FileRow) => void
    /** For Possible matches: keep both files, or take that back if `kept`. */
    ondecide: (group: GroupRow) => void
    /** Whether these are the pairs of which the user keeps both. They have no tick boxes. */
    kept: boolean
  }
  let { kind, groups, roots, ticked, playing, disabled, ontick, onopen, onshow, ondecide, kept }: Props = $props()

  // Only the visible rows are drawn. So every row needs a known height.
  const GROUP = 44
  let FILE = $derived(kind === 'pictures' ? 96 : 54)
  const EXTRA = 300

  type Row = { top: number; group: GroupRow; file: FileRow | null }
  let layout = $derived.by(() => {
    const rows: Row[] = []
    let top = 0
    for (const group of groups) {
      rows.push({ top, group, file: null })
      top += GROUP
      for (const file of group.files) {
        rows.push({ top, group, file })
        top += FILE
      }
    }
    return { rows, height: top }
  })

  let scroller: HTMLDivElement
  let scrollTop = $state(0)
  let viewHeight = $state(0)

  /** The first row that ends below the given position. */
  function firstAt(position: number): number {
    let [low, high] = [0, layout.rows.length]
    while (low < high) {
      const middle = (low + high) >> 1
      if ((layout.rows[middle]?.top ?? 0) + FILE <= position) low = middle + 1
      else high = middle
    }
    return low
  }
  let visible = $derived(
    layout.rows.slice(firstAt(scrollTop - EXTRA), firstAt(scrollTop + viewHeight + EXTRA) + 1),
  )

  export function scrollToTop() {
    scroller.scrollTop = 0
  }

  /** At least one copy must stay. The Rust side checks this again. */
  function canTick(group: GroupRow, file: FileRow): boolean {
    if (!file.removable) return false
    if (ticked.has(file.id)) return true
    return group.files.some((other) => other.id !== file.id && stays(other))
  }
  const stays = (file: FileRow) => file.available && !ticked.has(file.id)

  function tickHint(group: GroupRow, file: FileRow): string {
    if (file.note) return file.note
    if (file.protected) return 'This file is in a protected folder'
    if (canTick(group, file)) return 'Move this file to quarantine'
    return 'One file has to stay, and the others are ticked'
  }

  function keepOnly(group: GroupRow, keep: FileRow) {
    ontick(new Map(group.files.map((f) => [f.id, f.removable && f.id !== keep.id])))
  }

  /** Leaves out what comes before the scanned folder. The full path is in the tooltip. */
  function shortFolder(folder: string): string {
    const root = roots.find((root) => folder === root || folder.startsWith(`${root}\\`))
    if (!root) return folder
    return folder.slice(root.lastIndexOf('\\') + 1) || folder
  }

  /** "it has a higher bitrate" is about the other file, so say so. */
  const aboutOther = (reason: string) => reason.replace(/^its /, "other's ").replace(/^it /, 'other ')

  function describe(file: FileRow): string {
    const parts = [size(file.size)]
    if (file.bitrate > 0) parts.unshift(`${file.bitrate} kbps`)
    if (file.format) parts.unshift(file.format)
    if (file.seconds > 0) parts.unshift(time(file.seconds))
    if (file.width > 0) parts.unshift(`${file.width} × ${file.height}`)
    return parts.join('  ·  ')
  }
</script>

<div
  class="scroller"
  bind:this={scroller}
  bind:clientHeight={viewHeight}
  onscroll={() => (scrollTop = scroller.scrollTop)}
>
  <div style:height="{layout.height}px">
    {#each visible as { top, group, file } (top)}
      {#if file}
        {const isTicked = $derived(ticked.has(file.id))}
        <div class={['file', { ticked: isTicked }]} style:top="{top}px" style:height="{FILE}px">
          {#if !kept}
          <label class="tick" title={tickHint(group, file)}>
            <input
              type="checkbox"
              aria-label="Remove {file.name}"
              checked={isTicked}
              disabled={disabled || !canTick(group, file)}
              onchange={(e) => ontick(new Map([[file.id, e.currentTarget.checked]]))}
            />
          </label>
          {/if}
          {#if kind === 'pictures'}
            <button
              class="plain preview"
              title="Compare the pictures"
              aria-label="Compare {file.name}"
              onclick={() => onopen(file, group)}
            >
              <Preview {file} />
            </button>
          {:else}
            <button onclick={() => onopen(file, group)} aria-label="Play {file.name}">
              {playing === file.id ? 'Pause' : 'Play'}
            </button>
          {/if}
          <div class="grow">
            <div class="cut" title={file.name}>
              <span class="name">{file.name}</span>
              {#if file.artist || file.title}
                <span class="muted">
                  {[file.artist, file.title].filter(Boolean).join(' – ')}
                </span>
              {/if}
            </div>
            <div class="cut muted" title={file.folder}>{shortFolder(file.folder)}</div>
            {#if file.taken}<div class="muted">Taken {file.taken}</div>{/if}
          </div>
          <div class="facts">
            <div>{describe(file)}</div>
            {#if file.note}
              <div class="cut warn" title={file.note}>{file.note}</div>
            {:else if file.better}
              {const { level, name, reason } = $derived(file.better)}
              <div class="cut muted" title="{levelName(level, kind)} match with {name}. Suggested to keep that one, because {reason}.">
                {levelName(level, kind)}: {aboutOther(reason)}
              </div>
            {:else if group.level !== 'possible'}
              <div class="best">Suggested to keep</div>
            {/if}
          </div>
          {#if !kept}
          <button
            class="plain"
            {disabled}
            title={group.level === 'possible' ? 'Tick the other file' : 'Tick all other copies'}
            onclick={() => keepOnly(group, file)}>Keep only this</button
          >
          {/if}
          <button class="plain" onclick={() => onshow(file)}>Show in folder</button>
        </div>
      {:else}
        <div class="group" style:top="{top}px" style:height="{GROUP}px">
          <span class="level {group.level}">{levelName(group.level, kind)}</span>
          <span class="cut">{count(group.files.length, 'file')}: {group.reason}</span>
          {#if group.level === 'possible'}
            <!-- The next pair moves up, so the second half of a double click must not count. -->
            <button
              class="decide"
              {disabled}
              title={kept ? 'Put this pair back in the list' : 'Do not show this pair again. No file is changed'}
              onclick={(e) => e.detail < 2 && ondecide(group)}
              >{kept ? 'Compare again' : 'Keep both'}</button
            >
          {/if}
        </div>
      {/if}
    {/each}
  </div>
</div>

<style>
  .scroller {
    flex: 1;
    min-height: 0;
    overflow-y: scroll;
    contain: strict;
  }
  .scroller > div {
    position: relative;
  }
  .group,
  .file {
    position: absolute;
    left: 0;
    right: 0;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 0 16px;
  }
  .group {
    padding-top: 12px;
    color: var(--muted);
  }
  .file {
    background: var(--panel);
    border-top: 1px solid var(--line);
  }
  .file.ticked .name {
    color: var(--danger);
    text-decoration: line-through;
  }
  .file button {
    padding: 4px 8px;
  }
  .file button:not(.plain) {
    width: 58px;
  }
  .file .preview {
    flex: none;
    width: 112px;
    height: 84px;
    padding: 0;
  }
  .decide {
    flex: none;
    margin-left: auto;
    color: var(--text);
    padding: 4px 10px;
  }
  .tick {
    display: grid;
    place-items: center;
    width: 28px;
    height: 40px;
  }
  .name {
    font-weight: 600;
    margin-right: 8px;
  }
  .facts {
    width: 280px;
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .best {
    color: var(--accent);
  }
  .warn {
    color: var(--warn);
  }
  .level {
    padding: 1px 8px;
    border-radius: 4px;
    font-weight: 600;
    background: var(--tint);
    color: var(--accent);
  }
  .level.likely,
  .level.possible {
    background: none;
    border: 1px solid currentColor;
    color: var(--warn);
  }
  @media (max-width: 960px) {
    .facts {
      width: 170px;
    }
  }
</style>
