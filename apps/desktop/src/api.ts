// The commands of the Rust side. See src-tauri/src/session.rs and results.rs.
import { Channel, invoke } from '@tauri-apps/api/core'

export type Kind = 'music' | 'pictures'
export type Level = 'identical' | 'same_audio' | 'likely' | 'possible'

export type FileRow = {
  id: number
  name: string
  folder: string
  size: number
  format: string | null
  bitrate: number
  seconds: number
  title: string | null
  artist: string | null
  width: number
  height: number
  taken: string | null
  protected: boolean
  available: boolean
  removable: boolean
  suggested: boolean
  note: string | null
  better: { id: number; name: string; level: Level; reason: string } | null
}
export type GroupRow = { level: Level; reason: string; files: FileRow[] }
/** What the player needs to know. `seconds` is 0 if unknown. */
export type Playable = Pick<FileRow, 'id' | 'name' | 'folder' | 'seconds'>
export type Problem = {
  /** `null` if the file is gone. */
  id: number | null
  path: string
  detail: string
  removable: boolean
  suggested: boolean
  playable: boolean
  seconds: number
}
/** `kept` holds the Possible matches of which the user wants both files. */
export type Results = { groups: GroupRow[]; kept: GroupRow[]; problems: Problem[]; files: number }
export type Skipped = { path: string; reason: string }
export type Start = {
  kind: Kind
  folders: string[]
  protected: string[]
  quarantined: number
  warnings: Skipped[]
}
export type Progress = { text: string; done: number; total: number }
export type Checked = { files: number; likely: number; possible: number; parts: number; bytes: number; skipped: Skipped[] }
export type Done = { files: number; skipped: Skipped[]; cancelled: boolean }
export type Quarantined = {
  id: number
  path: string
  kept: string | null
  damage: 'empty' | 'no_sound' | 'part_of_song' | null
  size: number
}

function withProgress<T>(command: string, show: (progress: Progress) => void): Promise<T> {
  const progress = new Channel<Progress>()
  progress.onmessage = show
  return invoke<T>(command, { progress })
}

export const api = {
  start: () => invoke<Start>('start'),
  cancel: () => invoke<void>('cancel'),
  setKind: (kind: Kind) => invoke<string[]>('set_kind', { kind }),
  addFolders: () => invoke<string[]>('add_folders'),
  removeFolder: (index: number) => invoke<string[]>('remove_folder', { index }),
  scan: (show: (progress: Progress) => void) => withProgress<Results | null>('scan', show),
  results: () => invoke<Results | null>('results'),
  keepBoth: (a: number, b: number) => invoke<void>('keep_both', { a, b }),
  compareAgain: (a: number, b: number) => invoke<void>('compare_again', { a, b }),
  check: (ids: number[]) => invoke<Checked>('check', { ids }),
  checkBroken: (ids: number[]) => invoke<Checked>('check_broken', { ids }),
  clean: (show: (progress: Progress) => void) => withProgress<Done>('clean', show),
  quarantine: () => invoke<Quarantined[]>('quarantine'),
  restore: (ids: number[]) => invoke<Done>('restore', { ids }),
  delete: (ids: number[], typed: string) => invoke<Done>('delete', { ids, typed }),
  protect: () => invoke<string[]>('protect'),
  unprotect: (index: number) => invoke<string[]>('unprotect', { index }),
  showInFolder: (id: number) => invoke<void>('show_in_folder', { id }),
}

/** Tauri serves the `music` protocol under this address on Windows. */
export const musicUrl = (id: number) => `http://music.localhost/${id}`
export const pictureUrl = (id: number) => `http://picture.localhost/${id}`
