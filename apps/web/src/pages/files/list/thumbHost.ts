import type { DirEntry } from '../types'

// Thumbnail source for a file row: where RowThumb fetches the preview from.
// `rootID` also scopes the in-memory thumb cache key. For Shared-Mount files
// `mountID` routes the fetch through the mount endpoint. See ADR-0010.
export type ThumbHost = { rootID: string; path: string; mountID?: string }

// thumbHostFor resolves the thumbnail source for an entry, or null when no
// thumbnail applies (directories, or own files without an open sync root).
//
// A file entry carrying a `mount` is always a file-mount (only
// buildRootSections decorates entries with mount; buildEntries does not), so
// the mount-relative sub-path is "/" — the mount root *is* the file. Passing
// the giver-absolute file.path would double the prefix server-side.
//
// `mountMode` covers the other mount case: a plain file browsed INSIDE a
// dir-mount. Then selectedRoot is the share facade (id = share id) and the
// fetch must route through the mount endpoint with the file's mount-relative
// path — otherwise the share id is treated as a sync-root id and no thumbnail
// loads. See ADR-0010 / ADR-0012.
export function thumbHostFor(
  entry: DirEntry,
  selectedRoot: { id: string } | null | undefined,
  mountMode = false,
): ThumbHost | null {
  if (entry.kind !== 'file') return null
  if (entry.mount) {
    return { rootID: 'mount:' + entry.mount.id, path: '/', mountID: entry.mount.id }
  }
  if (selectedRoot) {
    return mountMode
      ? { rootID: 'mount:' + selectedRoot.id, path: entry.file.path, mountID: selectedRoot.id }
      : { rootID: selectedRoot.id, path: entry.file.path }
  }
  return null
}
