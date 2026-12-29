import type { Kind, Level } from './api'

export function levelName(level: Level, kind: Kind): string {
  if (level === 'same_audio') return kind === 'pictures' ? 'Same picture' : 'Same audio'
  return { identical: 'Identical', likely: 'Likely', possible: 'Possible' }[level]
}

export function size(bytes: number): string {
  if (bytes > 0 && bytes < 1e5) return `${Math.ceil(bytes / 1e3)} KB`
  return bytes >= 1e9 ? `${(bytes / 1e9).toFixed(2)} GB` : `${(bytes / 1e6).toFixed(1)} MB`
}

export function time(seconds: number): string {
  const whole = Math.max(0, Math.floor(seconds))
  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, '0')}`
}

export function count(n: number, noun: string): string {
  return `${n.toLocaleString('en')} ${noun}${n === 1 ? '' : 's'}`
}
