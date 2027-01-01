import type { FileEntry, SharedMount } from '@privasync/api-client'

// ADR-0012: `mount?` is a Decoration, not a separate Kind. Either
// `dir`-Entry or `file`-Entry can carry a Shared-Mount marker that
// downstream code uses to dispatch between sync-root and mount
// endpoints and to render mount-specific detail rows (giver, access,
// expiry).
export type DirEntry =
  // device: the entry is the sync root of a mobile device (root list only).
  | { kind: 'dir';  name: string; path: string;       mount?: SharedMount; device?: boolean }
  | { kind: 'file'; name: string; file: FileEntry;    mount?: SharedMount }

// ADR-0012: Mount is a Decoration on either file- or dir-selection,
// not a separate kind. Layout follows the underlying kind; mount-
// specific rows (giver, access, expiry) are appended at the end when
// `mount` is set.
export type DetailSelection =
  | { kind: 'file'; file: FileEntry; mount?: SharedMount }
  | {
      kind:        'dir'
      name:        string
      path:        string
      itemCount:   number
      totalSize:   number
      latestMtime: string | null
      mount?:      SharedMount
    }
