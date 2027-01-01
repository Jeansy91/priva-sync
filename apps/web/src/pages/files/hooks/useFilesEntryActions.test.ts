import { describe, it, expect, beforeEach, vi } from 'vitest'
import { renderHook, act } from '@testing-library/react'
import type { SyncRoot } from '@privasync/api-client'
import { apiClient } from '../../../store/auth'
import { useFilesEntryActions } from './useFilesEntryActions'

const ROOT: SyncRoot = {
  id: 'r-1', user_id: 'u-1', name: 'Photos', path: 'Photos',
  created_at: '2026-01-01T00:00:00Z',
}

beforeEach(() => { vi.restoreAllMocks() })

describe('useFilesEntryActions — handleDelete', () => {
  it('reloads the listing and then reports a failed delete', async () => {
    // A proxy timeout in front of the server, for instance.
    vi.spyOn(apiClient.files, 'delete').mockRejectedValue(new Error('504'))
    const calls: string[] = []
    const input = {
      selectedRoot: ROOT, currentPath: '/', mountMode: false,
      t: (k: string) => k,
      loadFiles:      vi.fn(async () => { calls.push('load') }),
      bumpTreeReload: vi.fn(),
      setError:       vi.fn((m: string | null) => { calls.push(`error:${m}`) }),
      deleteTarget:     { kind: 'dir' as const, name: 'big', path: '/big' },
      setDeleteTarget:  vi.fn(),
      setDeleteLoading: vi.fn(),
      navigate:         vi.fn(),
    }
    const { result } = renderHook(() => useFilesEntryActions(input))

    await act(() => result.current.handleDelete())

    // The error comes after the reload, which would clear it.
    expect(calls).toEqual(['load', 'error:files.deleteFailed'])
    expect(input.loadFiles).toHaveBeenCalledWith('r-1', '/')
    expect(input.bumpTreeReload).toHaveBeenCalled()
    expect(input.setDeleteTarget).toHaveBeenCalledWith(null)
    expect(input.navigate).not.toHaveBeenCalled()
  })
})
