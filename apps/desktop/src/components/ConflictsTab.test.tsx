import { describe, it, expect, vi, beforeEach } from 'vitest'
import { screen, fireEvent, waitFor } from '@testing-library/react'
import { renderWithI18n } from '../test/renderWithI18n'

const getConflicts = vi.fn()
const conflictVersions = vi.fn()
const conflictPreview = vi.fn()
const listSyncFailures = vi.fn()
const retrySyncFailure = vi.fn()
const resolveConflict = vi.fn()
const conflictDiff = vi.fn()
const getLongPathsStatus = vi.fn()
const enableLongPaths = vi.fn()

vi.mock('../tauri', () => ({
  cmd: {
    getConflicts: (...a: unknown[]) => getConflicts(...a),
    listSyncFailures: (...a: unknown[]) => listSyncFailures(...a),
    retrySyncFailure: (...a: unknown[]) => retrySyncFailure(...a),
    resolveConflict: (...a: unknown[]) => resolveConflict(...a),
    conflictDiff: (...a: unknown[]) => conflictDiff(...a),
    conflictVersions: (...a: unknown[]) => conflictVersions(...a),
    conflictPreview: (...a: unknown[]) => conflictPreview(...a),
    getLongPathsStatus: (...a: unknown[]) => getLongPathsStatus(...a),
    enableLongPaths: (...a: unknown[]) => enableLongPaths(...a),
  },
  onSyncConflict: () => Promise.resolve(() => {}),
  onSyncFailure: () => Promise.resolve(() => {}),
}))

import ConflictsTab from './ConflictsTab'
import { useAppStore } from '../store'

beforeEach(() => {
  getConflicts.mockReset().mockResolvedValue([])
  conflictVersions.mockReset().mockRejectedValue(new Error('no facts'))
  conflictPreview.mockReset().mockResolvedValue(null)
  listSyncFailures.mockReset().mockResolvedValue([])
  retrySyncFailure.mockReset()
  resolveConflict.mockReset()
  conflictDiff.mockReset()
  getLongPathsStatus.mockReset().mockResolvedValue({ supported: false, enabled: false })
  enableLongPaths.mockReset()
  useAppStore.setState({ syncRoots: [], pathWarnings: [] })
})

describe('ConflictsTab', () => {
  it('shows the all-clear state when there is nothing to resolve', async () => {
    renderWithI18n(<ConflictsTab />)
    await waitFor(() => expect(screen.getByText('Keine Konflikte')).toBeInTheDocument())
  })

  it('lists a conflict and lets the user open the resolve dialog', async () => {
    getConflicts.mockResolvedValue([
      { sync_root_id: 'root-1', path: '/docs/report.txt' },
    ])
    useAppStore.setState({ syncRoots: [{ id: 'root-1', name: 'Dokumente' } as any], pathWarnings: [] })

    renderWithI18n(<ConflictsTab />)

    await waitFor(() => expect(screen.getByText('/docs/report.txt')).toBeInTheDocument())
    expect(screen.getByText('Dokumente')).toBeInTheDocument()

    fireEvent.click(screen.getByTitle('Lösen…'))
    expect(await screen.findByText('Konflikt lösen')).toBeInTheDocument()
  })

  it('lists a sync failure and retries it', async () => {
    listSyncFailures.mockResolvedValue([
      {
        kind: 'upload', root_id: 'root-1', path: '/a.bin',
        attempt_count: 2, next_retry_at: null, last_error: 'boom',
      },
    ])
    retrySyncFailure.mockResolvedValue(undefined)

    renderWithI18n(<ConflictsTab />)

    await waitFor(() => expect(screen.getByText('/a.bin')).toBeInTheDocument())
    expect(screen.getByText('boom')).toBeInTheDocument()

    fireEvent.click(screen.getByTitle('Sofort erneut versuchen'))
    await waitFor(() =>
      expect(retrySyncFailure).toHaveBeenCalledWith('upload', 'root-1', '/a.bin'),
    )
  })

  it('lists a path warning and dismisses it', async () => {
    useAppStore.setState({
      syncRoots: [],
      pathWarnings: [{ path: '/weird name', code: 'invalid_chars', blocking: true } as any],
    })

    renderWithI18n(<ConflictsTab />)

    await waitFor(() => expect(screen.getByText('/weird name')).toBeInTheDocument())

    fireEvent.click(screen.getByTitle('Schließen'))
    await waitFor(() => expect(useAppStore.getState().pathWarnings).toHaveLength(0))
  })

  describe('path warning groups', () => {
    const longWarnings = (n: number) =>
      Array.from({ length: n }, (_, i) => ({
        root_id: 'r1', path: `/long/file-${i}.txt`, code: 'path_too_long',
        params: { len: 300, limit: 260 }, blocking: false,
      }))

    it('groups warnings of one code into a single collapsed card', async () => {
      useAppStore.setState({ syncRoots: [], pathWarnings: longWarnings(5) as any })
      renderWithI18n(<ConflictsTab />)

      expect(await screen.findByText('5 Dateien mit zu langem Pfad')).toBeInTheDocument()
      expect(screen.queryByText('/long/file-0.txt')).not.toBeInTheDocument()

      fireEvent.click(screen.getByText('Dateien anzeigen'))
      expect(screen.getByText('/long/file-0.txt')).toBeInTheDocument()
      expect(screen.getByText('/long/file-4.txt')).toBeInTheDocument()
    })

    it('expands small groups and uses the singular headline', async () => {
      useAppStore.setState({ syncRoots: [], pathWarnings: longWarnings(1) as any })
      renderWithI18n(<ConflictsTab />)
      expect(await screen.findByText('1 Datei mit zu langem Pfad')).toBeInTheDocument()
      expect(screen.getByText('/long/file-0.txt')).toBeInTheDocument()
    })

    it('caps the rendered rows at 100', async () => {
      useAppStore.setState({ syncRoots: [], pathWarnings: longWarnings(130) as any })
      renderWithI18n(<ConflictsTab />)
      fireEvent.click(await screen.findByText('Dateien anzeigen'))
      expect(screen.getByText('… und 30 weitere')).toBeInTheDocument()
      expect(screen.queryByText('/long/file-100.txt')).not.toBeInTheDocument()
    })

    it('"Alle ausblenden" dismisses the whole group', async () => {
      useAppStore.setState({
        syncRoots: [],
        pathWarnings: [
          ...longWarnings(5),
          { root_id: 'r1', path: '/bad?', code: 'invalid_chars', params: {}, blocking: true },
        ] as any,
      })
      renderWithI18n(<ConflictsTab />)
      const buttons = await screen.findAllByText('Alle ausblenden')
      fireEvent.click(buttons[0])
      await waitFor(() =>
        expect(useAppStore.getState().pathWarnings.map((w) => w.code)).toEqual(['invalid_chars']),
      )
    })

    it('counts each group once in the title badge', async () => {
      useAppStore.setState({ syncRoots: [], pathWarnings: longWarnings(5) as any })
      getConflicts.mockResolvedValue([{ sync_root_id: 'r1', path: '/c.txt' }])
      renderWithI18n(<ConflictsTab />)
      await screen.findByText('5 Dateien mit zu langem Pfad')
      expect(screen.getByText('2')).toBeInTheDocument()
    })

    it('enables long paths and removes the group', async () => {
      getLongPathsStatus.mockResolvedValue({ supported: true, enabled: false })
      enableLongPaths.mockResolvedValue({ cancelled: false, status: { supported: true, enabled: true } })
      useAppStore.setState({ syncRoots: [], pathWarnings: longWarnings(5) as any })
      renderWithI18n(<ConflictsTab />)

      fireEvent.click(await screen.findByText('Lange Pfade aktivieren'))
      expect(await screen.findByText(/Lange Pfade sind jetzt aktiviert/)).toBeInTheDocument()
      expect(useAppStore.getState().pathWarnings).toHaveLength(0)
      expect(screen.queryByText('5 Dateien mit zu langem Pfad')).not.toBeInTheDocument()
    })

    it('shows a neutral note when the UAC prompt is cancelled', async () => {
      getLongPathsStatus.mockResolvedValue({ supported: true, enabled: false })
      enableLongPaths.mockResolvedValue({ cancelled: true, status: { supported: true, enabled: false } })
      useAppStore.setState({ syncRoots: [], pathWarnings: longWarnings(5) as any })
      renderWithI18n(<ConflictsTab />)

      fireEvent.click(await screen.findByText('Lange Pfade aktivieren'))
      expect(await screen.findByText('Aktivierung abgebrochen.')).toBeInTheDocument()
      expect(useAppStore.getState().pathWarnings).toHaveLength(5)
    })

    it('shows an error when enabling fails', async () => {
      getLongPathsStatus.mockResolvedValue({ supported: true, enabled: false })
      enableLongPaths.mockRejectedValue('registry write failed')
      useAppStore.setState({ syncRoots: [], pathWarnings: longWarnings(5) as any })
      renderWithI18n(<ConflictsTab />)

      fireEvent.click(await screen.findByText('Lange Pfade aktivieren'))
      expect(await screen.findByText(/registry write failed/)).toBeInTheDocument()
    })

    it('hides the enable button when long paths are already enabled and drops stale warnings', async () => {
      getLongPathsStatus.mockResolvedValue({ supported: true, enabled: true })
      useAppStore.setState({ syncRoots: [], pathWarnings: longWarnings(5) as any })
      renderWithI18n(<ConflictsTab />)

      await waitFor(() => expect(useAppStore.getState().pathWarnings).toHaveLength(0))
      expect(screen.queryByText('Lange Pfade aktivieren')).not.toBeInTheDocument()
    })

    it('hides the enable button when unsupported', async () => {
      getLongPathsStatus.mockResolvedValue({ supported: false, enabled: false })
      useAppStore.setState({ syncRoots: [], pathWarnings: longWarnings(5) as any })
      renderWithI18n(<ConflictsTab />)

      await screen.findByText('5 Dateien mit zu langem Pfad')
      await waitFor(() => expect(getLongPathsStatus).toHaveBeenCalled())
      expect(screen.queryByText('Lange Pfade aktivieren')).not.toBeInTheDocument()
    })
  })

  it('shows an error banner when loading fails', async () => {
    getConflicts.mockRejectedValue(new Error('offline'))

    renderWithI18n(<ConflictsTab />)

    await waitFor(() => expect(screen.getByText(/offline/)).toBeInTheDocument())
  })
})
