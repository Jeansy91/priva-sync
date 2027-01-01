import { useCallback } from 'react'
import type { SyncRoot } from '@privasync/api-client'
import { apiClient } from '../../../store/auth'
import { startBrowserDownload } from '../../../lib/browserDownload'
import type { DirEntry } from '../types'
import { parentPath } from '../paths'

interface UseFilesEntryActionsInput {
  selectedRoot: SyncRoot | null
  currentPath:  string
  mountMode:    boolean
  t: (key: string) => string
  loadFiles:      (rootID: string, path: string) => void | Promise<void>
  bumpTreeReload: () => void
  setError:       (msg: string | null) => void

  deleteTarget:     DirEntry | null
  setDeleteTarget:  (e: DirEntry | null) => void
  setDeleteLoading: (loading: boolean) => void
  // Leaves a deleted directory (the tree menu can delete the open folder or
  // one of its ancestors).
  navigate:         (path: string) => void
}

/**
 * Per-entry actions triggered from row context menus / table buttons:
 * download (file or directory subtree) and the single-entry delete that
 * the delete-confirmation dialog flushes.
 */
export function useFilesEntryActions(input: UseFilesEntryActionsInput) {
  const {
    selectedRoot, currentPath, mountMode, t,
    loadFiles, bumpTreeReload, setError,
    deleteTarget, setDeleteTarget, setDeleteLoading, navigate,
  } = input

  const handleDownload = useCallback(async (entry: DirEntry) => {
    if (!selectedRoot) return
    try {
      // One-time token URL: the server answers a directory with a ZIP
      // stream and a file with the file itself.
      const path = entry.kind === 'dir' ? entry.path : entry.file.path
      const url = mountMode
        ? await apiClient.sharedMounts.downloadUrl(selectedRoot.id, path)
        : await apiClient.files.syncRootDownloadUrl(selectedRoot.id, path)
      startBrowserDownload(url, entry.kind === 'dir' ? `${entry.name}.zip` : entry.name)
    } catch {
      setError(t('files.downloadFailed'))
    }
  }, [selectedRoot, mountMode, t, setError])

  const handleDelete = useCallback(async () => {
    if (!selectedRoot || !deleteTarget) return
    setDeleteLoading(true)
    try {
      // Server cascades directory deletes via deleteDirectorySubtree.
      const targetPath = deleteTarget.kind === 'file'
        ? deleteTarget.file.path
        : deleteTarget.path
      if (mountMode) {
        await apiClient.sharedMounts.delete(selectedRoot.id, targetPath)
      } else {
        await apiClient.files.delete(selectedRoot.id, targetPath)
      }
      setDeleteTarget(null)
      if (currentPath === targetPath || currentPath.startsWith(targetPath + '/')) {
        // The open folder is gone — reloading it would only show an error.
        navigate(parentPath(targetPath))
      } else {
        await loadFiles(selectedRoot.id, currentPath)
      }
      bumpTreeReload()
    } catch {
      // The request may have failed half-way or after the server was done (a
      // proxy timeout): show what is really there now.
      setDeleteTarget(null)
      await loadFiles(selectedRoot.id, currentPath)
      bumpTreeReload()
      // After the reload, which clears the error.
      setError(t('files.deleteFailed'))
    } finally {
      setDeleteLoading(false)
    }
  }, [
    selectedRoot, deleteTarget, currentPath, mountMode,
    loadFiles, bumpTreeReload, setDeleteTarget, setDeleteLoading, navigate, setError, t,
  ])

  return { handleDownload, handleDelete }
}
