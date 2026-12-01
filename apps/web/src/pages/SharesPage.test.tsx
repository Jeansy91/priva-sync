import { describe, it, expect, beforeEach, vi } from 'vitest'
import { act } from 'react'
import { fireEvent, waitFor } from '@testing-library/react'
import { renderWithI18n } from '../test/renderWithI18n'
import SharesPage from './SharesPage'
import { apiClient } from '../store/auth'
import type { PathShareInfo, SyncRoot } from '@privasync/api-client'

vi.mock('../hooks/useSSE', () => ({ useSSE: () => {} }))

const root: SyncRoot = { id: 'r-1', name: 'home', path: '/', created_at: '' } as unknown as SyncRoot

const userGrant = (over: Partial<PathShareInfo> = {}): PathShareInfo => ({
  id: 'grant-1', share_id: 'agg-1', share_type: 'user',
  target_user_id: 'u-2', target_username: 'bob', can_write: false, expires_at: null, ...over,
})

beforeEach(() => {
  vi.restoreAllMocks()
  vi.spyOn(apiClient.files, 'listSyncRoots').mockResolvedValue([])
  vi.spyOn(apiClient, 'sharesByRoot').mockResolvedValue({})
  vi.spyOn(apiClient.users, 'search').mockResolvedValue([])
  vi.spyOn(console, 'error').mockImplementation(() => {})
})

describe('SharesPage - header & empty state', () => {
  it('rendert Header und Empty-State (DE)', async () => {
    const { findByRole, findByText } = renderWithI18n(<SharesPage />, { lang: 'de' })
    expect(await findByRole('heading', { level: 1, name: 'Freigaben' })).toBeInTheDocument()
    expect(await findByText('Noch keine Freigaben')).toBeInTheDocument()
  })

  it('renders header and empty state (EN)', async () => {
    const { findByRole, findByText } = renderWithI18n(<SharesPage />, { lang: 'en' })
    expect(await findByRole('heading', { level: 1, name: 'Shares' })).toBeInTheDocument()
    expect(await findByText('No shares yet')).toBeInTheDocument()
  })
})

describe('SharesPage - overview', () => {
  const setup = () => {
    vi.spyOn(apiClient.files, 'listSyncRoots').mockResolvedValue([root])
    vi.spyOn(apiClient, 'sharesByRoot').mockResolvedValue({
      '/Docs': [
        userGrant({ can_write: true }),
        { id: 'pub-1', share_id: 'pub-1', share_type: 'public', can_write: false, expires_at: null,
          read_token: 'tokr', write_token: null, password_protected: true,
          read_expires_at: new Date('2026-12-31T12:00').toISOString() },
      ],
    })
  }

  it('zeigt Personen mit Rolle, Link und Metadaten', async () => {
    setup()
    const { findByText, getByText } = renderWithI18n(<SharesPage />, { lang: 'de' })
    expect(await findByText('home/Docs')).toBeInTheDocument()
    expect(getByText('bob')).toBeInTheDocument()
    expect(getByText('Lesen & Schreiben')).toBeInTheDocument()
    expect(getByText(/\/s\/tokr$/)).toBeInTheDocument()
    expect(getByText('Passwortgeschützt')).toBeInTheDocument()
    expect(getByText(/Läuft ab/)).toBeInTheDocument()
  })

  it('zeigt "Kein öffentlicher Link" ohne Link', async () => {
    vi.spyOn(apiClient.files, 'listSyncRoots').mockResolvedValue([root])
    vi.spyOn(apiClient, 'sharesByRoot').mockResolvedValue({ '/Docs': [userGrant()] })
    const { findByText } = renderWithI18n(<SharesPage />, { lang: 'de' })
    expect(await findByText('Kein öffentlicher Link')).toBeInTheDocument()
  })

  it('öffnet den ShareDialog über "Verwalten"', async () => {
    setup()
    const { findByRole, findByText } = renderWithI18n(<SharesPage />, { lang: 'de' })
    const btn = await findByRole('button', { name: 'Verwalten' })
    await act(async () => { fireEvent.click(btn) })
    expect(await findByText('„Docs“ teilen')).toBeInTheDocument()
  })

  it('löscht alle Freigaben eines Pfads', async () => {
    setup()
    const del = vi.spyOn(apiClient.shares, 'delete').mockResolvedValue(undefined)
    const { findByLabelText } = renderWithI18n(<SharesPage />, { lang: 'de' })
    const btn = await findByLabelText('Löschen')
    await act(async () => { fireEvent.click(btn) })
    await waitFor(() => expect(del).toHaveBeenCalledWith('agg-1'))
    expect(del).toHaveBeenCalledWith('pub-1')
  })

  it('filtert per Suche nach Pfad/Empfänger', async () => {
    vi.spyOn(apiClient.files, 'listSyncRoots').mockResolvedValue([root])
    vi.spyOn(apiClient, 'sharesByRoot').mockResolvedValue({
      '/Apfel': [userGrant({ id: 'g-a', share_id: 'agg-a', target_user_id: 'u-a', target_username: 'alice' })],
      '/Zebra': [userGrant({ id: 'g-b', share_id: 'agg-b', target_user_id: 'u-b', target_username: 'bob' })],
    })
    const { findByText, getByPlaceholderText, queryByText } = renderWithI18n(<SharesPage />, { lang: 'de' })
    await findByText('alice')
    await act(async () => { fireEvent.change(getByPlaceholderText('Freigaben durchsuchen…'), { target: { value: 'zebra' } }) })
    expect(queryByText('alice')).toBeNull()
    expect(await findByText('bob')).toBeInTheDocument()
  })
})

describe('SharesPage - navigated target path', () => {
  it('öffnet den Dialog automatisch, auch für Pfade ohne Freigabe', async () => {
    vi.spyOn(apiClient.files, 'listSyncRoots').mockResolvedValue([root])
    const { findByText } = renderWithI18n(<SharesPage />, {
      lang: 'de', route: '/shares?root=r-1&path=' + encodeURIComponent('/New') + '&dir=1',
    })
    expect(await findByText('„New“ teilen')).toBeInTheDocument()
  })
})
