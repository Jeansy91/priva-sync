import { describe, it, expect, beforeEach, vi } from 'vitest'
import { act } from 'react'
import { fireEvent, waitFor } from '@testing-library/react'
import { Route, Routes } from 'react-router-dom'
import { ApiRequestError } from '@privasync/api-client'
import { renderWithI18n } from '../test/renderWithI18n'
import PublicSharePage from './PublicSharePage'
import { apiClient } from '../store/auth'

beforeEach(() => {
  vi.spyOn(console, 'error').mockImplementation(() => {})
})

function renderAt(path: string) {
  return renderWithI18n(
    <Routes>
      <Route path="/s/:token" element={<PublicSharePage />} />
    </Routes>,
    { lang: 'de', route: path },
  )
}

describe('PublicSharePage', () => {
  it('listet Verzeichnis-Eintraege fuer Public-Share', async () => {
    vi.spyOn(apiClient.shares, 'publicEntries').mockResolvedValue({
      share_type: 'public',
      path: '/folder',
      name: 'folder',
      is_file: false,
      can_write: false,
      entries: [
        { name: 'a.txt', path: '/folder/a.txt', is_dir: false, size: 5, mtime: new Date().toISOString() },
        { name: 'sub',   path: '/folder/sub',   is_dir: true,  size: 0, mtime: new Date().toISOString() },
      ],
    })

    const { findByText } = renderAt('/s/tok-1')
    expect(await findByText('a.txt')).toBeInTheDocument()
    expect(await findByText('sub')).toBeInTheDocument()
  })

  it('sortiert Ordner vor Dateien, jeweils alphabetisch', async () => {
    vi.spyOn(apiClient.shares, 'publicEntries').mockResolvedValue({
      share_type: 'public',
      path: '/folder',
      name: 'folder',
      is_file: false,
      can_write: false,
      entries: [
        { name: 'b.txt', path: '/folder/b.txt', is_dir: false, size: 1, mtime: new Date().toISOString() },
        { name: 'zeta',  path: '/folder/zeta',  is_dir: true,  size: 0, mtime: new Date().toISOString() },
        { name: 'a.txt', path: '/folder/a.txt', is_dir: false, size: 1, mtime: new Date().toISOString() },
        { name: 'Alpha', path: '/folder/Alpha', is_dir: true,  size: 0, mtime: new Date().toISOString() },
      ],
    })

    const { findAllByRole } = renderAt('/s/tok-sort')
    const rows = await findAllByRole('row')
    const names = rows.slice(1).map((r) => r.textContent ?? '') // skip header row
    expect(names[0]).toContain('Alpha')
    expect(names[1]).toContain('zeta')
    expect(names[2]).toContain('a.txt')
    expect(names[3]).toContain('b.txt')
  })

  it('zeigt Alles-Herunterladen und Ordner-Download fuer Dir-Share', async () => {
    vi.spyOn(apiClient.shares, 'publicEntries').mockResolvedValue({
      share_type: 'public',
      path: '/folder',
      name: 'folder',
      is_file: false,
      can_write: false,
      entries: [
        { name: 'sub', path: '/folder/sub', is_dir: true, size: 0, mtime: new Date().toISOString() },
      ],
    })

    const { findByRole, findAllByRole } = renderAt('/s/tok-3')

    const all = await findByRole('link', { name: /Alles herunterladen/i })
    expect(all.getAttribute('href')).toMatch(/\/api\/v1\/public\/shares\/tok-3\/download$/)

    const folderDl = (await findAllByRole('link', { name: /Ordner herunterladen/i }))[0]
    expect(folderDl.getAttribute('href')).toContain('sub=sub')
  })

  it('zeigt Download-Button fuer Datei-Share', async () => {
    vi.spyOn(apiClient.shares, 'publicEntries').mockResolvedValue({
      share_type: 'public',
      path: '/doc.txt',
      name: 'doc.txt',
      is_file: true,
      can_write: false,
      entries: [
        { name: 'doc.txt', path: '/doc.txt', is_dir: false, size: 12, mtime: new Date().toISOString() },
      ],
    })

    const { findByRole } = renderAt('/s/tok-2')
    const link = await findByRole('link', { name: /Herunterladen/i })
    expect(link).toBeInTheDocument()
    expect(link.getAttribute('href')).toContain('/api/v1/public/shares/tok-2/download')
  })

  it('nutzt den Namen als Titel und zeigt Anzahl und Ablauf-Badge', async () => {
    vi.spyOn(apiClient.shares, 'publicEntries').mockResolvedValue({
      share_type: 'public',
      path: '/home/owner/Urlaub',
      name: 'Urlaub',
      expires_at: '2030-03-15T12:00:00Z',
      is_file: false,
      can_write: false,
      entries: [
        { name: 'a.txt', path: '/home/owner/Urlaub/a.txt', is_dir: false, size: 5, mtime: new Date().toISOString() },
        { name: 'b.txt', path: '/home/owner/Urlaub/b.txt', is_dir: false, size: 5, mtime: new Date().toISOString() },
      ],
    })

    const { findByRole, findByText } = renderAt('/s/tok-title')
    expect(await findByRole('heading', { level: 1, name: 'Urlaub' })).toBeInTheDocument()
    expect(await findByText('2 Elemente')).toBeInTheDocument()
    expect(await findByText(/Läuft ab am .*2030/)).toBeInTheDocument()
  })

  it('zeigt den abgelaufen/ungültig-Zustand bei 404', async () => {
    vi.spyOn(apiClient.shares, 'publicEntries')
      .mockRejectedValue(new ApiRequestError(404, { error: 'not found' }))

    const { findByRole, queryByRole } = renderAt('/s/tok-gone')
    expect(await findByRole('heading', { level: 1, name: 'Link abgelaufen oder ungültig' })).toBeInTheDocument()
    expect(queryByRole('button', { name: /erneut/i })).toBeNull()
  })

  it('Breadcrumb nutzt den relativen Pfad und zeigt nie den internen Pfad', async () => {
    const mk = (path: string, entries: { name: string, is_dir: boolean }[]) => ({
      share_type: 'public' as const,
      path,
      name: 'Urlaub',
      is_file: false,
      can_write: false,
      entries: entries.map((e) => ({ ...e, path: `${path}/${e.name}`, size: 0, mtime: new Date().toISOString() })),
    })
    const spy = vi.spyOn(apiClient.shares, 'publicEntries').mockImplementation(async (_t, sub) => {
      if (sub === 'Fotos') return mk('/secret/owner/Urlaub/Fotos', [{ name: 'x.jpg', is_dir: false }])
      return mk('/secret/owner/Urlaub', [{ name: 'Fotos', is_dir: true }])
    })

    const { findByRole, container, getByRole } = renderAt('/s/tok-bc')
    fireEvent.click(await findByRole('button', { name: 'Fotos' }))
    await waitFor(() => expect(spy).toHaveBeenCalledWith('tok-bc', 'Fotos'))
    expect(await findByRole('heading', { level: 1, name: 'Fotos' })).toBeInTheDocument()
    const nav = getByRole('navigation', { name: 'Pfad' })
    expect(nav.textContent).toContain('Fotos')
    expect(container.textContent).not.toContain('secret')
    expect(container.textContent).not.toContain('owner')

    fireEvent.click(getByRole('button', { name: 'Freigabe-Stamm' }))
    await waitFor(() => expect(spy).toHaveBeenLastCalledWith('tok-bc', undefined))
  })

  describe('Passwortschutz', () => {
    const view = {
      share_type: 'public' as const, path: '/folder', name: 'folder', is_file: false, can_write: false,
      entries: [{ name: 'a.txt', path: '/folder/a.txt', is_dir: false, size: 5, mtime: new Date().toISOString() }],
    }

    it('zeigt das Passwortformular, entsperrt und lädt neu', async () => {
      vi.spyOn(apiClient.shares, 'publicEntries')
        .mockRejectedValueOnce(new ApiRequestError(401, { error: 'locked', code: 'SHARE_PASSWORD_REQUIRED' }))
        .mockResolvedValue(view)
      const unlock = vi.spyOn(apiClient.shares, 'unlockPublic').mockResolvedValue(undefined)

      const { findByText, findByRole, getByLabelText, getByRole } = renderAt('/s/tok-pw')
      expect(await findByRole('heading', { level: 1, name: 'Geschützte Freigabe' })).toBeInTheDocument()
      expect(await findByText('Gib das Passwort ein, um die Inhalte zu sehen.')).toBeInTheDocument()
      fireEvent.change(getByLabelText('Passwort'), { target: { value: 'geheim' } })
      await act(async () => { fireEvent.click(getByRole('button', { name: 'Öffnen' })) })
      await waitFor(() => expect(unlock).toHaveBeenCalledWith('tok-pw', 'geheim'))
      expect(await findByText('a.txt')).toBeInTheDocument()
    })

    it('zeigt "Falsches Passwort."', async () => {
      vi.spyOn(apiClient.shares, 'publicEntries')
        .mockRejectedValue(new ApiRequestError(401, { error: 'locked', code: 'SHARE_PASSWORD_REQUIRED' }))
      vi.spyOn(apiClient.shares, 'unlockPublic')
        .mockRejectedValue(new ApiRequestError(401, { error: 'bad', code: 'SHARE_PASSWORD_INVALID' }))

      const { findByLabelText, findByText, getByRole } = renderAt('/s/tok-pw')
      fireEvent.change(await findByLabelText('Passwort'), { target: { value: 'x' } })
      await act(async () => { fireEvent.click(getByRole('button', { name: 'Öffnen' })) })
      expect(await findByText('Falsches Passwort.')).toBeInTheDocument()
    })

    it('zeigt bei 429 eine Warte-Meldung', async () => {
      vi.spyOn(apiClient.shares, 'publicEntries')
        .mockRejectedValue(new ApiRequestError(401, { error: 'locked', code: 'SHARE_PASSWORD_REQUIRED' }))
      vi.spyOn(apiClient.shares, 'unlockPublic')
        .mockRejectedValue(new ApiRequestError(429, { error: 'slow down' }))

      const { findByLabelText, findByText, getByRole } = renderAt('/s/tok-pw')
      fireEvent.change(await findByLabelText('Passwort'), { target: { value: 'x' } })
      await act(async () => { fireEvent.click(getByRole('button', { name: 'Öffnen' })) })
      expect(await findByText(/Zu viele Versuche/)).toBeInTheDocument()
    })
  })
})
