import { useCallback } from 'react'
import type { NavigateFunction } from 'react-router-dom'
import { useTranslation } from '@privasync/i18n'
import type { SyncRoot, SharedMount } from '@privasync/api-client'
import { apiClient } from '../../../store/auth'
import { startBrowserDownload } from '../../../lib/browserDownload'
import type { DirEntry } from '../types'
import { toFilesUrl, toMountUrl } from '../paths'
import { revealLocally } from '../revealLocal'
import type { CtxMenuState } from '../hooks/useFilesPageDialogs'
import type { EntryMenuCallbacks } from '../list/entryMenuItems'
import type { OnTreeContextMenu } from './FileTree'

interface UseTreeContextMenuInput {
  go:           NavigateFunction
  syncRoots:    SyncRoot[]
  mounts:       SharedMount[]
  selectedRoot: SyncRoot | null
  mountMode:    boolean
  setCtxMenu:   (state: CtxMenuState | null) => void
  setError:     (msg: string | null) => void
  // Full row actions — only valid for entries of `selectedRoot` (the
  // rename/copy/move/delete hooks all act on the open root).
  entryCallbacks:     (root: SyncRoot) => EntryMenuCallbacks
  syncRootCallbacks:  (root: SyncRoot) => EntryMenuCallbacks
  // Callbacks of the root list's shared-mount rows (Open, Download, Reveal, Leave).
  mountCallbacks:     EntryMenuCallbacks
  openShare:          (rootID: string, path: string, isDir: boolean) => void
  triggerNewFolder:   (root: SyncRoot, path: string) => void
  triggerUpload:      (root: SyncRoot, path: string) => void
}

/**
 * Builds the right-click menu of a folder-tree node. The tree shows folders of
 * roots that are not open, so the action set depends on what the page can act
 * on: only the active own root supports the full row actions; other own roots
 * get the actions that need no `selectedRoot`; mount sub-folders are
 * read-only (Open + ZIP).
 */
export function useTreeContextMenu(input: UseTreeContextMenuInput): OnTreeContextMenu {
  const {
    go, syncRoots, mounts, selectedRoot, mountMode, setCtxMenu, setError,
    entryCallbacks, syncRootCallbacks, mountCallbacks,
    openShare, triggerNewFolder, triggerUpload,
  } = input
  const { t } = useTranslation()

  return useCallback((target, x, y) => {
    const { rootID, path, name } = target
    const anchor = { x, y }
    const entry: DirEntry = { kind: 'dir', name, path }
    const show = (e: DirEntry, callbacks: EntryMenuCallbacks) =>
      setCtxMenu({ entry: e, anchor, callbacks })
    const download = async (fetchUrl: () => Promise<string>) => {
      try { startBrowserDownload(await fetchUrl(), `${name}.zip`) }
      catch { setError(t('files.downloadFailed')) }
    }

    const root = syncRoots.find((r) => r.id === rootID)
    if (root) {
      const isTop = path === '/'
      const create = {
        onNewFolder: () => triggerNewFolder(root, path),
        onUpload:    () => triggerUpload(root, path),
      }
      // a) the sync-root itself
      if (isTop) { show(entry, { ...syncRootCallbacks(root), ...create }); return }
      // c) sub-folder of the open root: everything a listing row offers
      if (!mountMode && selectedRoot?.id === root.id) {
        show(entry, { ...entryCallbacks(selectedRoot), ...create })
        return
      }
      // d) sub-folder of a root that is not open: no rename/copy/move/delete,
      // those hooks would act on the wrong root.
      show(entry, {
        onPreview:     () => {},
        onOpen:        () => go(toFilesUrl(root.name, path)),
        onDownload:    () => { void download(() => apiClient.files.syncRootDownloadUrl(root.id, path)) },
        onShare:       () => openShare(root.id, path, true),
        onRevealLocal: () => revealLocally(root.id, path),
        ...create,
      })
      return
    }

    const mount = mounts.find((m) => m.id === rootID)
    if (!mount) return
    // b) the mount itself: same menu as its row in the root list
    if (path === '/') { show({ ...entry, mount }, mountCallbacks); return }
    // e) sub-folder of a mount: read-only
    show(entry, {
      onPreview:  () => {},
      onOpen:     () => go(toMountUrl(mount.id, path)),
      onDownload: () => { void download(() => apiClient.sharedMounts.downloadUrl(mount.id, path)) },
    })
  }, [
    go, syncRoots, mounts, selectedRoot, mountMode, setCtxMenu, setError, t,
    entryCallbacks, syncRootCallbacks, mountCallbacks, openShare, triggerNewFolder, triggerUpload,
  ])
}
