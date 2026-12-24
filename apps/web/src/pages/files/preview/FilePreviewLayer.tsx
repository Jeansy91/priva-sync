import { Fragment, lazy, Suspense } from 'react'
import { PreviewDialog } from './PreviewDialog'
import { ModelViewerDialog } from './ModelViewerDialog'
import { BlobViewerDialog } from './BlobViewerDialog'
import { FontViewerDialog } from './FontViewerDialog'
import { OfficeViewerDialog } from './OfficeViewerDialog'
import { ArchiveViewerDialog } from './ArchiveViewerDialog'
import { ImageGalleryDialog } from './ImageGalleryDialog'
import { EpubViewer } from './EpubViewer'
import { ComicViewer } from './ComicViewer'
import { type FilePreviewState, type FilePreviewActions } from './useFilePreviews'
import { type ViewerKind } from './previewKind'
import { type FileSource } from '../../../lib/fileSource'

// Monaco is a heavy bundle; keep it out of the initial chunk and load it only
// when a text file is actually opened for editing.
const TextEditorDialog = lazy(() =>
  import('./TextEditorDialog').then((m) => ({ default: m.TextEditorDialog })),
)

type ViewerProps = {
  source:  FileSource
  path:    string
  name:    string
  onClose: () => void
}

// One entry per viewer kind; the type check fails if a PreviewKind lacks one.
const VIEWERS: Record<ViewerKind, (props: ViewerProps) => React.ReactNode> = {
  pdf:     (p) => <PreviewDialog {...p} />,
  model3d: (p) => <ModelViewerDialog {...p} />,
  font:    (p) => <FontViewerDialog {...p} />,
  epub:    (p) => <BlobViewerDialog {...p} render={(b, n) => <EpubViewer blob={b} name={n} />} />,
  archive: (p) => <ArchiveViewerDialog {...p} />,
  comic:   (p) => <BlobViewerDialog {...p} render={(b, n) => <ComicViewer blob={b} name={n} />} />,
  office:  (p) => <OfficeViewerDialog {...p} />,
}

// Renders whatever useFilePreviews has open. The source (sync root or mount)
// comes from that state, so file mounts use the same viewers as files in a
// directory.
export function FilePreviewLayer({
  state, actions, onEditorShare,
}: {
  state:   FilePreviewState
  actions: FilePreviewActions
  // Share action for the open editor file. Omitted for mounts (recipients
  // cannot re-share, ADR-0012), which hides the editor's share button.
  onEditorShare?: () => void
}) {
  const { source } = state
  // Ohne Quelle ist nichts offen — alle Targets werden gemeinsam mit source gesetzt.
  if (!source) return null

  return (
    <>
      {state.viewer && (
        // Keyed by kind: EPUB and comic share a dialog component but must not
        // share its instance.
        <Fragment key={state.viewer.kind}>
          {VIEWERS[state.viewer.kind]({ source, ...state.viewer.target, onClose: actions.closeViewer })}
        </Fragment>
      )}

      {state.gallery && (
        <ImageGalleryDialog
          source={source}
          images={state.gallery.images}
          startIndex={state.gallery.index}
          onClose={actions.closeGallery}
        />
      )}

      {state.editor && (
        <Suspense fallback={null}>
          <TextEditorDialog
            source={source}
            path={state.editor.path}
            name={state.editor.name}
            canWrite={state.editor.canWrite}
            onShare={onEditorShare}
            onClose={actions.closeEditor}
          />
        </Suspense>
      )}
    </>
  )
}
