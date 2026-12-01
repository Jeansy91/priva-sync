import { describe, it, expect, beforeEach, vi } from 'vitest'
import { act } from 'react'
import { fireEvent, waitFor, within } from '@testing-library/react'
import { renderWithI18n } from '../../test/renderWithI18n'
import { ShareDialog } from './ShareDialog'
import { apiClient } from '../../store/auth'
import { ApiRequestError, type PathShareInfo, type Share } from '@privasync/api-client'

vi.mock('../../hooks/useSSE', () => ({ useSSE: () => {} }))

const grant = (over: Partial<PathShareInfo> = {}): PathShareInfo => ({
  id: 'grant-1', share_id: 'agg-1', share_type: 'user',
  target_user_id: 'u-2', target_username: 'bob', can_write: false, expires_at: null, ...over,
})
const pubEntry = (over: Partial<PathShareInfo> = {}): PathShareInfo => ({
  id: 'pub-1', share_id: 'pub-1', share_type: 'public', can_write: false,
  expires_at: null, read_token: 'tokr', write_token: null, ...over,
})
const share = {} as Share

function setup(entries: PathShareInfo[], opts: { isDir?: boolean } = {}) {
  vi.spyOn(apiClient, 'sharesByRoot').mockResolvedValue({ '/Docs': entries })
  vi.spyOn(apiClient.users, 'search').mockResolvedValue([])
  const onClose = vi.fn()
  const view = renderWithI18n(
    <ShareDialog rootID="r-1" rootName="home" path="/Docs" isDir={opts.isDir ?? true} open onClose={onClose} />,
    { lang: 'de' },
  )
  return { ...view, onClose }
}

// Open a Select by its current label and pick an option.
async function pick(scope: ReturnType<typeof within>, current: string, option: string) {
  await act(async () => { fireEvent.click(scope.getByRole('button', { name: current })) })
  await act(async () => { fireEvent.click(scope.getByRole('menuitem', { name: option })) })
}

beforeEach(() => {
  vi.restoreAllMocks()
  vi.spyOn(console, 'error').mockImplementation(() => {})
})

describe('ShareDialog', () => {
  it('zeigt Titel und Pfad', async () => {
    const { findByText } = setup([])
    expect(await findByText('„Docs“ teilen')).toBeInTheDocument()
    expect(await findByText('home/Docs')).toBeInTheDocument()
  })

  it('aktiviert den Link per PUT (Lesen, ohne Ablauf)', async () => {
    const upsert = vi.spyOn(apiClient.shares, 'upsertPublicLink').mockResolvedValue(share)
    const view = setup([])
    await view.findByText('Nur eingeladene Personen')
    await pick(within(view.baseElement), 'Nur eingeladene Personen', 'Jeder mit dem Link')
    await waitFor(() => expect(upsert).toHaveBeenCalledWith('r-1', {
      path: '/Docs', canWrite: false, expiresAt: null,
    }))
  })

  it('setzt ein Passwort per PUT', async () => {
    const upsert = vi.spyOn(apiClient.shares, 'upsertPublicLink').mockResolvedValue(share)
    const view = setup([pubEntry()])
    await view.findByDisplayValue(/\/s\/tokr$/)
    await act(async () => { fireEvent.click(view.getByRole('checkbox')) })
    fireEvent.change(view.getByLabelText('Passwort'), { target: { value: 'geheim-123' } })
    await act(async () => { fireEvent.click(view.getByRole('button', { name: 'Speichern' })) })
    await waitFor(() => expect(upsert).toHaveBeenCalledWith('r-1', {
      path: '/Docs', canWrite: false, expiresAt: null, password: 'geheim-123',
    }))
  })

  it('erzeugt ein Passwort mit 12 Zeichen', async () => {
    const view = setup([pubEntry()])
    await view.findByDisplayValue(/\/s\/tokr$/)
    await act(async () => { fireEvent.click(view.getByRole('checkbox')) })
    await act(async () => { fireEvent.click(view.getByRole('button', { name: 'Erzeugen' })) })
    expect((view.getByLabelText('Passwort') as HTMLInputElement).value).toHaveLength(12)
  })

  it('entfernt das Passwort beim Ausschalten', async () => {
    const upsert = vi.spyOn(apiClient.shares, 'upsertPublicLink').mockResolvedValue(share)
    const view = setup([pubEntry({ password_protected: true })])
    await view.findByText('Passwort gesetzt')
    await act(async () => { fireEvent.click(view.getByRole('checkbox')) })
    await waitFor(() => expect(upsert).toHaveBeenCalledWith('r-1', {
      path: '/Docs', canWrite: false, expiresAt: null, password: null,
    }))
  })

  it('wechselt die Rolle des Links (Verzeichnis)', async () => {
    const upsert = vi.spyOn(apiClient.shares, 'upsertPublicLink').mockResolvedValue(share)
    const view = setup([pubEntry()])
    await view.findByDisplayValue(/\/s\/tokr$/)
    await pick(within(view.baseElement), 'Rolle des Links: Kann ansehen', 'Kann bearbeiten')
    await waitFor(() => expect(upsert).toHaveBeenCalledWith('r-1', {
      path: '/Docs', canWrite: true, expiresAt: null,
    }))
  })

  it('zeigt bei Alt-Daten mit beiden Tokens den Schreib-Link', async () => {
    const view = setup([pubEntry({ write_token: 'tokw' })])
    expect(await view.findByDisplayValue(/\/s\/tokw$/)).toBeInTheDocument()
  })

  it('bietet für Dateien keine Bearbeiten-Rolle an', async () => {
    const view = setup([pubEntry()], { isDir: false })
    await view.findByDisplayValue(/\/s\/tokr$/)
    // File shares: no role dropdown for the link and no edit role for new people.
    expect(view.queryByRole('button', { name: /Rolle des Links/ })).toBeNull()
    await act(async () => { fireEvent.click(view.getByRole('button', { name: 'Rolle für neue Personen: Kann ansehen' })) })
    expect(view.queryByRole('menuitem', { name: 'Kann bearbeiten' })).toBeNull()
  })

  it('deaktiviert den Link erst nach Bestätigung (DELETE)', async () => {
    const remove = vi.spyOn(apiClient.shares, 'removePublicLink').mockResolvedValue(undefined)
    const view = setup([pubEntry()])
    await view.findByDisplayValue(/\/s\/tokr$/)
    await pick(within(view.baseElement), 'Jeder mit dem Link', 'Nur eingeladene Personen')
    expect(remove).not.toHaveBeenCalled()
    expect(view.getByText('Link deaktivieren?')).toBeInTheDocument()
    await act(async () => { fireEvent.click(view.getByRole('button', { name: 'Link deaktivieren' })) })
    await waitFor(() => expect(remove).toHaveBeenCalledWith('r-1', '/Docs'))
  })

  it('ändert die Rolle einer Person sofort (updateGrant)', async () => {
    const update = vi.spyOn(apiClient.shares, 'updateGrant').mockResolvedValue(share)
    const view = setup([grant()])
    await view.findByText('bob')
    await pick(within(view.baseElement), 'bob: Kann ansehen', 'Kann bearbeiten')
    await waitFor(() => expect(update).toHaveBeenCalledWith('agg-1', 'u-2', { can_write: true, expires_at: null }))
  })

  it('entfernt eine Person', async () => {
    const remove = vi.spyOn(apiClient.shares, 'removeGrant').mockResolvedValue(undefined)
    const view = setup([grant()])
    await view.findByText('bob')
    await pick(within(view.baseElement), 'bob: Kann ansehen', 'Zugriff entfernen')
    await waitFor(() => expect(remove).toHaveBeenCalledWith('agg-1', 'u-2'))
  })

  it('fügt eine Person direkt beim Auswählen im Suchfeld hinzu', async () => {
    const create = vi.spyOn(apiClient.shares, 'create').mockResolvedValue(share)
    const view = setup([])
    vi.spyOn(apiClient.users, 'search').mockResolvedValue([{ id: 'u-9', username: 'carla' }])
    await view.findByText('Nur eingeladene Personen')
    await act(async () => { fireEvent.focus(view.getByPlaceholderText(/Name oder Benutzername/)) })
    const item = await view.findByText('carla')
    await act(async () => { fireEvent.click(item) })
    await waitFor(() => expect(create).toHaveBeenCalledWith('r-1', {
      path: '/Docs', share_type: 'user', target_user_id: 'u-9', can_write: false,
    }))
  })

  it('setzt ein Ablaufdatum des Links über das Dropdown', async () => {
    const upsert = vi.spyOn(apiClient.shares, 'upsertPublicLink').mockResolvedValue(share)
    const view = setup([pubEntry()])
    await view.findByDisplayValue(/\/s\/tokr$/)
    await pick(within(view.baseElement), 'Läuft ab: Nie', 'in 7 Tagen')
    await waitFor(() => expect(upsert).toHaveBeenCalledWith('r-1', expect.objectContaining({
      path: '/Docs', canWrite: false, expiresAt: expect.any(String),
    })))
  })

  it('zeigt Serverfehler übersetzt inline', async () => {
    vi.spyOn(apiClient.shares, 'upsertPublicLink').mockRejectedValue(
      new ApiRequestError(400, { error: 'x', code: 'SHARE_PASSWORD_INVALID' }),
    )
    const view = setup([])
    await view.findByText('Nur eingeladene Personen')
    await pick(within(view.baseElement), 'Nur eingeladene Personen', 'Jeder mit dem Link')
    expect(await view.findByRole('alert')).toHaveTextContent('Falsches Passwort.')
  })
})
