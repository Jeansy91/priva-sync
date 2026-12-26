// Formatters shared by several pages and components.

// Picks the largest binary unit where the value is still >= 1 and trims a
// trailing zero from the tenth.
export function formatBytes(bytes: number): string {
  if (bytes === 0) return '0 B'
  const k = 1024
  const sizes = ['B', 'KB', 'MB', 'GB', 'TB', 'PB']
  const i = Math.min(sizes.length - 1, Math.floor(Math.log(bytes) / Math.log(k)))
  return `${parseFloat((bytes / Math.pow(k, i)).toFixed(1))} ${sizes[i]}`
}

// Maps the UI language to the locale tag used for dates and numbers.
export function localeTag(language: string): string {
  return language === 'de' ? 'de-DE' : 'en-US'
}

// Playback position or duration as m:ss. Unknown durations (NaN, Infinity
// while the media is still loading) read as 0:00.
export function formatPlaybackTime(sec: number): string {
  if (!isFinite(sec) || sec <= 0) return '0:00'
  const m = Math.floor(sec / 60)
  const s = Math.floor(sec % 60)
  return `${m}:${s.toString().padStart(2, '0')}`
}
