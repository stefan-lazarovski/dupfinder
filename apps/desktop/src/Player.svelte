<script lang="ts">
  import { musicUrl, type Playable } from './api'
  import { time } from './format'

  let { onerror }: { onerror: (message: string) => void } = $props()

  let audio: HTMLAudioElement
  let file = $state.raw<Playable | null>(null)
  let group: unknown = null
  let position = $state(0)
  let paused = $state(true)
  /** As the player reports it. */
  let duration = $state(0)
  let length = $derived(file?.seconds || duration)
  /** Where to continue after switching to another copy. */
  let resumeAt = 0

  export const playing = () => (paused ? null : (file?.id ?? null))

  /** Plays or pauses. Another copy from the same group continues at the same position. */
  export function toggle(next: Playable, nextGroup: unknown) {
    if (file?.id === next.id) {
      if (audio.paused) start()
      else audio.pause()
      group = nextGroup
      return
    }
    resumeAt = file && group === nextGroup ? audio.currentTime : 0
    file = next
    group = nextGroup
    position = 0
    duration = 0
    audio.src = musicUrl(next.id)
    start()
  }

  export function stop() {
    file = null
    audio.pause()
    audio.removeAttribute('src')
    audio.load()
  }

  function start() {
    audio.play().catch((e: unknown) => {
      // Switching to another file also ends up here, and is fine.
      if (e instanceof DOMException && e.name === 'AbortError') return
      onerror(`${file?.name ?? 'This file'} cannot be played.`)
      stop()
    })
  }

  function loaded() {
    if (resumeAt > 0) audio.currentTime = Math.min(resumeAt, Math.max(0, audio.duration - 1))
    resumeAt = 0
  }
</script>

<audio
  bind:this={audio}
  onloadedmetadata={loaded}
  ondurationchange={() => (duration = Number.isFinite(audio.duration) ? audio.duration : 0)}
  ontimeupdate={() => (position = audio.currentTime)}
  onplay={() => (paused = false)}
  onpause={() => (paused = true)}
></audio>

{#if file}
  <div class="player row">
    <button onclick={() => file && toggle(file, group)}>{paused ? 'Play' : 'Pause'}</button>
    <span class="name cut" title="{file.folder}\{file.name}">{file.name}</span>
    <span class="time">{time(position)}</span>
    <input
      class="grow"
      type="range"
      aria-label="Position"
      min="0"
      max={Math.max(length, 1)}
      step="0.1"
      value={position}
      oninput={(e) => (audio.currentTime = Number(e.currentTarget.value))}
    />
    <span class="time">{time(length)}</span>
    <button class="plain" onclick={stop}>Close</button>
  </div>
{/if}

<style>
  .player {
    padding: 8px 16px;
    border-top: 1px solid var(--line);
    background: var(--panel);
  }
  .name {
    width: 28%;
  }
  .time {
    font-variant-numeric: tabular-nums;
  }
  input {
    accent-color: var(--accent);
  }
</style>
