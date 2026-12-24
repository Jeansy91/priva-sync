import { useCallback, useState } from 'react'
import { previewKindFor, type ViewerKind } from './previewKind'
import { isEditableText } from './editorMode'
import { useAudioPlayer, type AudioTrack } from '../../../store/audioPlayer'
import type { DirEntry } from '../types'
import { type GalleryImage } from './ImageGalleryDialog'
import { type FileSource } from '../../../lib/fileSource'

type Target = { path: string; name: string }

// The open single-file viewer; only one can be open at a time.
export type Viewer = { kind: ViewerKind; target: Target }

// The editor target also carries write permission — a read-only mount opens
// the editor in view-only mode rather than offering Save.
type EditorTarget = Target & { canWrite: boolean }

export type FilePreviewState = {
  // Quelle der aktuell offenen Vorschau (Sync-Root oder Mount). null = nichts offen.
  source:   FileSource | null
  viewer:   Viewer | null
  editor:   EditorTarget | null
  gallery:  { images: GalleryImage[]; index: number } | null
}

export type FilePreviewActions = {
  open:         (entry: DirEntry, fileEntries: DirEntry[], source: FileSource, canWrite?: boolean) => void
  closeViewer:  () => void
  closeEditor:  () => void
  closeGallery: () => void
}

// Holds what FilesPage currently previews. Audio goes to the global store
// instead (it survives route changes); everything else is local to the page.
export function useFilePreviews(): FilePreviewState & FilePreviewActions {
  const [viewer,  setViewer]  = useState<Viewer | null>(null)
  const [editor,  setEditor]  = useState<EditorTarget | null>(null)
  const [gallery, setGallery] = useState<FilePreviewState['gallery']>(null)
  const [source,  setSource]  = useState<FileSource | null>(null)
  const playAudio = useAudioPlayer((s) => s.play)

  const open = useCallback((entry: DirEntry, fileEntries: DirEntry[], src: FileSource, canWrite = true) => {
    if (entry.kind !== 'file') return
    const kind = previewKindFor(entry.name)
    if (kind === null) {
      // No dedicated viewer, but editable text → open the in-browser editor.
      if (isEditableText(entry.name)) {
        setSource(src)
        setEditor({ path: entry.file.path, name: entry.name, canWrite })
      }
      return
    }
    setSource(src)

    if (kind === 'image' || kind === 'video') {
      const media: GalleryImage[] = fileEntries
        .filter((e) => {
          const k = previewKindFor(e.name)
          return e.kind === 'file' && (k === 'image' || k === 'video')
        })
        .map((e) => ({ path: (e as DirEntry & { kind: 'file' }).file.path, name: e.name }))
      const idx = Math.max(0, media.findIndex((g) => g.path === entry.file.path))
      setGallery({ images: media, index: idx })
      return
    }

    if (kind === 'audio') {
      const tracks: AudioTrack[] = fileEntries
        .filter((e) => e.kind === 'file' && previewKindFor(e.name) === 'audio')
        .map((e) => ({ path: (e as DirEntry & { kind: 'file' }).file.path, name: e.name }))
      const idx = Math.max(0, tracks.findIndex((g) => g.path === entry.file.path))
      playAudio(src, tracks, idx)
      return
    }

    setViewer({ kind, target: { path: entry.file.path, name: entry.name } })
  }, [playAudio])

  return {
    source, viewer, editor, gallery,
    open,
    closeViewer:  () => setViewer(null),
    closeEditor:  () => setEditor(null),
    closeGallery: () => setGallery(null),
  }
}
