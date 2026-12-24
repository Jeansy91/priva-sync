import { describe, it, expect } from 'vitest'
import type { FileEntry } from '@privasync/api-client'
import { buildDirSelection, buildEntries, isSelectedEntry } from './entries'
import type { DirEntry } from './types'

function file(over: Partial<FileEntry> = {}): FileEntry {
  return {
    id: 'f-1', path: '/Photos/cat.jpg', size: 10, mtime: '2026-01-01T00:00:00Z',
    content_hash: 'h', is_deleted: false, updated_at: '2026-01-01T00:00:00Z', ...over,
  }
}

describe('buildEntries', () => {
  it('lists direct children, derives folders from deeper paths, folders first', () => {
    const files = [
      file({ id: '1', path: '/Docs/z.txt' }),
      file({ id: '2', path: '/Docs/sub/deep.txt' }),
      file({ id: '3', path: '/Docs/a.txt' }),
      file({ id: '4', path: '/Docs/sub', is_dir: true }),
      file({ id: '5', path: '/Docs/empty', is_dir: true }),
      file({ id: '6', path: '/Other/x.txt' }),
      file({ id: '7', path: '/Docs/' }),
    ]
    const out = buildEntries(files, '/Docs')
    expect(out.map((e) => `${e.kind}:${e.name}`)).toEqual(['dir:empty', 'dir:sub', 'file:a.txt', 'file:z.txt'])
    expect(out[1]).toEqual({ kind: 'dir', name: 'sub', path: '/Docs/sub' })
  })
})

describe('selection', () => {
  it('builds an empty directory stub', () => {
    expect(buildDirSelection('/a/b', 'b')).toEqual({
      kind: 'dir', name: 'b', path: '/a/b', itemCount: 0, totalSize: 0, latestMtime: null,
    })
  })

  it('matches files by id and directories by path', () => {
    const f: DirEntry = { kind: 'file', name: 'cat.jpg', file: file() }
    const d: DirEntry = { kind: 'dir', name: 'b', path: '/a/b' }
    expect(isSelectedEntry(null, f)).toBe(false)
    expect(isSelectedEntry({ kind: 'file', file: file() }, f)).toBe(true)
    expect(isSelectedEntry({ kind: 'file', file: file({ id: 'other' }) }, f)).toBe(false)
    expect(isSelectedEntry(buildDirSelection('/a/b', 'b'), d)).toBe(true)
    expect(isSelectedEntry(buildDirSelection('/a', 'a'), d)).toBe(false)
    expect(isSelectedEntry(buildDirSelection('/a/b', 'b'), f)).toBe(false)
  })
})
