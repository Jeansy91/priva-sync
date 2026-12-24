import type { FileEntry } from '@privasync/api-client'
import type { DetailSelection, DirEntry } from './types'

export function isSelectedEntry(sel: DetailSelection | null, entry: DirEntry): boolean {
  if (!sel) return false
  if (sel.kind === 'file') return entry.kind === 'file' && sel.file.id === entry.file.id
  return entry.kind === 'dir' && sel.path === entry.path
}

// Stub selection for a directory; aggregates (count, size, mtime) get filled in
// by the directories/stats fetch in FilesPage.
export function buildDirSelection(dirPath: string, name: string): DetailSelection {
  return { kind: 'dir', name, path: dirPath, itemCount: 0, totalSize: 0, latestMtime: null }
}

export function buildEntries(files: FileEntry[], currentPath: string): DirEntry[] {
  const prefix = currentPath.endsWith('/') ? currentPath : currentPath + '/'
  const seenDirs = new Set<string>()
  const entries: DirEntry[] = []

  for (const file of files) {
    if (!file.path.startsWith(prefix)) continue
    const relative = file.path.slice(prefix.length)
    if (!relative) continue
    const slashIdx = relative.indexOf('/')
    if (slashIdx === -1) {
      if (file.is_dir) {
        if (!seenDirs.has(relative)) {
          seenDirs.add(relative)
          entries.push({ kind: 'dir', name: relative, path: prefix + relative })
        }
      } else {
        entries.push({ kind: 'file', name: relative, file })
      }
    } else {
      const dirName = relative.slice(0, slashIdx)
      if (!seenDirs.has(dirName)) {
        seenDirs.add(dirName)
        entries.push({ kind: 'dir', name: dirName, path: prefix + dirName })
      }
    }
  }

  entries.sort((a, b) => {
    if (a.kind !== b.kind) return a.kind === 'dir' ? -1 : 1
    return a.name.localeCompare(b.name)
  })
  return entries
}
