export function pathSegments(path: string): { label: string; path: string }[] {
  if (path === '/') return []
  const parts = path.split('/').filter(Boolean)
  return parts.map((part, i) => ({
    label: part,
    path: '/' + parts.slice(0, i + 1).join('/'),
  }))
}

// isAncestorOrEqual reports whether `ancestor` equals or is a parent of
// `descendant` in slash-separated path notation.
export function isAncestorOrEqual(ancestor: string, descendant: string): boolean {
  if (ancestor === descendant) return true
  const a = ancestor.endsWith('/') ? ancestor : ancestor + '/'
  return descendant.startsWith(a)
}

export function parentPath(path: string): string {
  const idx = path.lastIndexOf('/')
  if (idx <= 0) return '/'
  return path.slice(0, idx)
}

// Re-bases `path` after `from` was renamed/moved to `to`: paths at or below
// `from` follow it, everything else is returned unchanged (same reference
// semantics as a plain string, so callers can compare against the input).
export function rebasePath(path: string, from: string, to: string): string {
  if (path === from) return to
  if (path.startsWith(from + '/')) return to + path.slice(from.length)
  return path
}

// Build a /files/... URL from sync-root name + internal path.
export function toFilesUrl(rootName: string, path = '/'): string {
  const parts = [encodeURIComponent(rootName)]
  if (path !== '/') {
    parts.push(...path.split('/').filter(Boolean).map(encodeURIComponent))
  }
  return '/files/' + parts.join('/')
}

// Build a /files/_m/{shareID}/... URL for browsing inside a Shared Mount.
// The `_m` prefix is reserved so it cannot collide with a user-chosen
// sync-root name. See ADR-0010.
export function toMountUrl(shareID: string, path = '/'): string {
  const parts = path.split('/').filter(Boolean).map(encodeURIComponent)
  return '/files/_m/' + shareID + (parts.length ? '/' + parts.join('/') : '')
}
