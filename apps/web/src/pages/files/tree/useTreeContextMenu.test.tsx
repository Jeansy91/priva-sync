import { describe, it, expect, beforeEach, vi } from 'vitest'
import { act } from 'react'
import { Routes, Route } from 'react-router-dom'
import { fireEvent, within } from '@testing-library/react'
import { renderWithI18n } from '../../../test/renderWithI18n'
import FilesPage from '../../FilesPage'
import { apiClient, useAuthStore } from '../../../store/auth'
import type { Me, SyncRoot, FileEntry, SharedMount } from '@privasync/api-client'

vi.mock('../../../hooks/useSSE', () => ({ useSSE: () => {} }))

const photos: SyncRoot = {
  id: 'root-1', user_id: 'u', name: 'Photos', path: '/Photos', created_at: '',
}
const docs: SyncRoot = {
  id: 'root-2', user_id: 'u', name: 'Docs', path: '/Docs', created_at: '',
}
const team: SharedMount = {
  id: 'm1', name: 'Team', path: '/Team', is_file: false, can_write: false, expires_at: null,
  owner: { id: 'o', username: 'alice', avatar_url: null },
}

function dir(id: string, path: string): FileEntry {
  return { id, path, size: 0, mtime: '', content_hash: '', is_deleted: false, updated_at: '', is_dir: true }
}

beforeEach(() => {
  vi.restoreAllMocks()
  vi.spyOn(console, 'error').mockImplementation(() => {})
  window.localStorage.clear()
  useAuthStore.setState({
    user: { id: 'u', username: 'a', email: 'a@b', role: 'user', show_file_tree: true } as unknown as Me,
    accessToken: 't', isAuthenticated: true,
  })
  vi.spyOn(apiClient.files, 'listSyncRoots').mockResolvedValue([photos, docs])
  vi.spyOn(apiClient.sharedMounts, 'list').mockResolvedValue([team])
  vi.spyOn(apiClient, 'sharesByRoot').mockResolvedValue({})
  vi.spyOn(apiClient.files, 'list').mockImplementation(async (_id, path) => ({
    files: path === '/' ? [dir('d1', '/sub')] : [],
    next_cursor: '',
  }))
  vi.spyOn(apiClient.sharedMounts, 'files').mockResolvedValue({ entries: [] })
})

function render(route: string) {
  return renderWithI18n(
    <Routes><Route path="/files/*" element={<FilesPage />} /></Routes>,
    { lang: 'de', route },
  )
}

async function treeNode(r: ReturnType<typeof render>, name: string) {
  const tree = await r.findByRole('tree')
  return within(tree).findByText(name)
}

function openMenuOn(node: HTMLElement) {
  const evt = new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 5, clientY: 6 })
  act(() => { node.dispatchEvent(evt) })
  return evt
}

function labels(r: ReturnType<typeof render>) {
  return r.getAllByRole('menuitem').map((m) => m.textContent ?? '')
}

describe('FilesPage — Tree-Kontextmenue', () => {
  it('a) Sync-Root-Knoten: Root-Aktionen plus Neuer Ordner/Hochladen', async () => {
    const r = render('/files/Photos')
    const evt = openMenuOn(await treeNode(r, 'Docs'))
    expect(evt.defaultPrevented).toBe(true)
    expect(r.getByRole('menu')).toBeInTheDocument()
    const l = labels(r)
    for (const want of ['Öffnen', 'Als ZIP herunterladen', 'Neuer Ordner', 'Hochladen', 'Teilen', 'Umbenennen', 'Löschen']) {
      expect(l.some((x) => x.includes(want)), want).toBe(true)
    }
    // Delete of a sync-root goes through the root dialog.
    act(() => { r.getAllByRole('menuitem').find((m) => m.textContent?.includes('Löschen'))!.click() })
    expect(await r.findByRole('dialog')).toHaveTextContent(/Sync-Ordner löschen/i)
  })

  it('c) Unterordner des aktiven Roots: volle Zeilenaktionen', async () => {
    const r = render('/files/Photos/sub')
    openMenuOn(await treeNode(r, 'sub'))
    const l = labels(r)
    for (const want of ['Öffnen', 'Als ZIP herunterladen', 'Neuer Ordner', 'Hochladen', 'Teilen', 'Verschieben', 'Kopieren', 'Umbenennen', 'Löschen']) {
      expect(l.some((x) => x.includes(want)), want).toBe(true)
    }
  })

  it('d) Unterordner eines nicht geoeffneten Roots: reduzierter Satz', async () => {
    const r = render('/files/Photos')
    // Expand Docs in the tree so its sub-folder is rendered.
    const tree = await r.findByRole('tree')
    fireEvent.click(await within(tree).findByLabelText('Docs erweitern'))
    // Photos is open and shows a 'sub' too — scope to the Docs subtree.
    const docsItem = within(tree).getByText('Docs').closest('[role="treeitem"]') as HTMLElement
    openMenuOn(await within(docsItem).findByText('sub'))
    const l = labels(r)
    for (const want of ['Öffnen', 'Als ZIP herunterladen', 'Teilen', 'Neuer Ordner', 'Hochladen']) {
      expect(l.some((x) => x.includes(want)), want).toBe(true)
    }
    for (const nope of ['Verschieben', 'Kopieren', 'Umbenennen', 'Löschen']) {
      expect(l.some((x) => x.includes(nope)), nope).toBe(false)
    }
  })

  it('b) Mount-Knoten: Oeffnen, Download, Verlassen; kein Teilen/Loeschen', async () => {
    const r = render('/files/Photos')
    openMenuOn(await treeNode(r, 'Team'))
    const l = labels(r)
    expect(l.some((x) => x.includes('Öffnen'))).toBe(true)
    expect(l.some((x) => x.includes('Als ZIP herunterladen'))).toBe(true)
    expect(l.some((x) => x.includes('Verlassen'))).toBe(true)
    expect(l.some((x) => x.includes('Teilen'))).toBe(false)
    expect(l.some((x) => x.includes('Löschen'))).toBe(false)
  })

  it('Rechtsklick auf einen Knoten loest nicht zusaetzlich das Freiflaechen-Menue aus', async () => {
    const r = render('/files/Photos')
    openMenuOn(await treeNode(r, 'Docs'))
    expect(r.getAllByRole('menu')).toHaveLength(1)
  })

  it('Loeschen des geoeffneten Ordners per Tree-Menue springt in den Elternordner', async () => {
    const del = vi.spyOn(apiClient.files, 'delete').mockResolvedValue(undefined as never)
    const r = render('/files/Photos/sub')
    openMenuOn(await treeNode(r, 'sub'))
    act(() => { r.getAllByRole('menuitem').find((m) => m.textContent?.includes('Löschen'))!.click() })
    const dialog = await r.findByRole('dialog')
    vi.mocked(apiClient.files.list).mockClear()
    await act(async () => {
      // Footer order: Cancel, then the confirm button.
      const buttons = within(dialog).getAllByRole('button'); buttons[buttons.length - 1].click()
    })
    expect(del).toHaveBeenCalledWith('root-1', '/sub')
    await vi.waitFor(() => expect(apiClient.files.list).toHaveBeenCalledWith('root-1', '/'))
    // The vanished folder is never reloaded.
    expect(apiClient.files.list).not.toHaveBeenCalledWith('root-1', '/sub')
  })
})
