import { describe, it, expect, vi } from 'vitest'
import { renderHook } from '@testing-library/react'
import type { FileEntry, SharedMount } from '@privasync/api-client'
import {
  buildDirSelection, buildEntries, formatDate, isAncestorOrEqual, isSelectedEntry, parentPath,
  pathSegments, rebasePath, thumbHostFor, toFilesUrl, toMountUrl, useClickOutside, type DirEntry,
} from './helpers'

function file(over: Partial<FileEntry> = {}): FileEntry {
  return {
    id: 'f-1', path: '/Photos/cat.jpg', size: 10, mtime: '2026-01-01T00:00:00Z',
    content_hash: 'h', is_deleted: false, updated_at: '2026-01-01T00:00:00Z', ...over,
  }
}

function fileMount(over: Partial<SharedMount> = {}): SharedMount {
  return {
    id: 'm-1', name: 'cat.jpg', path: '/Photos/cat.jpg', is_file: true,
    can_write: false, expires_at: null,
    owner: { id: 'u-a', username: 'alice', avatar_url: null }, ...over,
  }
}

describe('formatDate', () => {
  it('rendert ein gültiges ISO-Datum lokalisiert', () => {
    const out = formatDate('2026-04-01T10:30:00Z', 'de')
    expect(out).toMatch(/2026/)
    expect(out).not.toMatch(/Invalid/i)
  })

  it('gibt em-dash statt "Invalid Date" bei leerem String', () => {
    expect(formatDate('', 'de')).toBe('—')
  })

  it('gibt em-dash bei unparsbarem Datum', () => {
    expect(formatDate('not-a-date', 'de')).toBe('—')
  })
})

describe('thumbHostFor', () => {
  it('Datei-Mount: Sub-Pfad ist "/" (Mount-Wurzel ist die Datei)', () => {
    const m = fileMount()
    const entry: DirEntry = { kind: 'file', name: m.name, file: file({ path: m.path }), mount: m }
    expect(thumbHostFor(entry, null)).toEqual({
      rootID: 'mount:m-1', path: '/', mountID: 'm-1',
    })
  })

  it('eigene Datei: Sync-Root-Host mit echtem Pfad', () => {
    const entry: DirEntry = { kind: 'file', name: 'cat.jpg', file: file() }
    expect(thumbHostFor(entry, { id: 'r-1' })).toEqual({
      rootID: 'r-1', path: '/Photos/cat.jpg',
    })
  })

  it('Datei im Mount-Verzeichnis: Mount-Host mit mount-relativem Pfad', () => {
    // Inside a mount the selectedRoot is the share facade (id = share id) and
    // the entry is a plain file (no .mount decoration). The thumb must route
    // through the mount endpoint, not the sync-root one.
    const entry: DirEntry = { kind: 'file', name: 'cat.jpg', file: file({ path: '/Reports/cat.jpg' }) }
    expect(thumbHostFor(entry, { id: 's-1' }, true)).toEqual({
      rootID: 'mount:s-1', path: '/Reports/cat.jpg', mountID: 's-1',
    })
  })

  it('eigene Datei ohne Sync-Root: kein Host', () => {
    const entry: DirEntry = { kind: 'file', name: 'cat.jpg', file: file() }
    expect(thumbHostFor(entry, null)).toBeNull()
  })

  it('Verzeichnis: kein Host', () => {
    const entry: DirEntry = { kind: 'dir', name: 'Photos', path: '/Photos' }
    expect(thumbHostFor(entry, { id: 'r-1' })).toBeNull()
  })
})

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

describe('path helpers', () => {
  it('splits, compares and rebases paths', () => {
    expect(pathSegments('/')).toEqual([])
    expect(pathSegments('/a/b')).toEqual([{ label: 'a', path: '/a' }, { label: 'b', path: '/a/b' }])
    expect(isAncestorOrEqual('/a', '/a')).toBe(true)
    expect(isAncestorOrEqual('/a', '/a/b')).toBe(true)
    expect(isAncestorOrEqual('/', '/a')).toBe(true)
    expect(isAncestorOrEqual('/a', '/ab')).toBe(false)
    expect(parentPath('/a/b')).toBe('/a')
    expect(parentPath('/a')).toBe('/')
    expect(rebasePath('/a', '/a', '/z')).toBe('/z')
    expect(rebasePath('/a/b', '/a', '/z')).toBe('/z/b')
    expect(rebasePath('/ab', '/a', '/z')).toBe('/ab')
  })

  it('builds encoded files and mount URLs', () => {
    expect(toFilesUrl('My Root')).toBe('/files/My%20Root')
    expect(toFilesUrl('r', '/a b/#c')).toBe('/files/r/a%20b/%23c')
    expect(toMountUrl('s-1')).toBe('/files/_m/s-1')
    expect(toMountUrl('s-1', '/a b/c')).toBe('/files/_m/s-1/a%20b/c')
  })
})

describe('useClickOutside', () => {
  it('closes on a mousedown outside only while open', () => {
    const inside = document.createElement('div')
    document.body.appendChild(inside)
    const onClose = vi.fn()
    const ref = { current: inside }
    const press = (target: Node) => target.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))
    const { rerender, unmount } = renderHook(({ open }) => useClickOutside(ref, open, onClose), {
      initialProps: { open: false },
    })
    press(document.body)
    expect(onClose).not.toHaveBeenCalled()
    rerender({ open: true })
    press(inside)
    expect(onClose).not.toHaveBeenCalled()
    press(document.body)
    expect(onClose).toHaveBeenCalledOnce()
    unmount()
    press(document.body)
    expect(onClose).toHaveBeenCalledOnce()
    inside.remove()
  })
})
