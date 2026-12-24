import { useEffect } from 'react'
import { describe, it, expect, beforeEach, vi } from 'vitest'
import { act, fireEvent, render } from '@testing-library/react'
import type { FileEntry } from '@privasync/api-client'
import { FilePreviewLayer } from './FilePreviewLayer'
import { useFilePreviews } from './useFilePreviews'
import { useAudioPlayer } from '../../../store/audioPlayer'
import type { DirEntry } from '../types'
import type { FileSource } from '../../../lib/fileSource'

// The viewers themselves have their own tests; here only the routing from an
// opened entry to a dialog and its props matters.
const stubs = vi.hoisted(() => {
  const mounts: string[] = []
  return { mounts }
})

vi.mock('./PreviewDialog', () => ({ PreviewDialog: stub('pdf') }))
vi.mock('./ModelViewerDialog', () => ({ ModelViewerDialog: stub('model') }))
vi.mock('./FontViewerDialog', () => ({ FontViewerDialog: stub('font') }))
vi.mock('./ArchiveViewerDialog', () => ({ ArchiveViewerDialog: stub('archive') }))
vi.mock('./OfficeViewerDialog', () => ({ OfficeViewerDialog: stub('office') }))
vi.mock('./BlobViewerDialog', () => ({
  BlobViewerDialog: stub('blob', (p) => p.render(new Blob(['x']), p.name)),
}))
vi.mock('./EpubViewer', () => ({ EpubViewer: ({ name }: { name: string }) => <span>epub:{name}</span> }))
vi.mock('./ComicViewer', () => ({ ComicViewer: ({ name }: { name: string }) => <span>comic:{name}</span> }))
vi.mock('./ImageGalleryDialog', () => ({
  ImageGalleryDialog: stub('gallery', (p) => (
    <span>{p.startIndex}:{p.images.map((i: { path: string }) => i.path).join(',')}</span>
  )),
}))
vi.mock('./TextEditorDialog', () => ({
  TextEditorDialog: stub('editor', (p) => (
    <>
      <span>canWrite={String(p.canWrite)}</span>
      {p.onShare && <button onClick={p.onShare}>share</button>}
    </>
  )),
}))

function stub(id: string, body?: (props: any) => React.ReactNode) {
  return function Stub(props: any) {
    useEffect(() => { stubs.mounts.push(id) }, [])
    return (
      <div data-testid={id} data-source={JSON.stringify(props.source)} data-path={props.path} data-name={props.name}>
        <button onClick={props.onClose}>close {id}</button>
        {body?.(props)}
      </div>
    )
  }
}

const rootSrc: FileSource = { kind: 'root', rootID: 'r-1' }
const mountSrc: FileSource = { kind: 'mount', mountID: 'm-1' }

function file(name: string): DirEntry {
  const f: FileEntry = {
    id: name, path: '/' + name, size: 1, mtime: '', content_hash: '',
    is_deleted: false, updated_at: '',
  }
  return { kind: 'file', name, file: f }
}

const dir: DirEntry = { kind: 'dir', name: 'sub.pdf', path: '/sub.pdf' }

function setup(onEditorShare?: () => void) {
  const api = {} as { current: ReturnType<typeof useFilePreviews> }
  function Harness() {
    const previews = useFilePreviews()
    api.current = previews
    return <FilePreviewLayer state={previews} actions={previews} onEditorShare={onEditorShare} />
  }
  const view = render(<Harness />)
  const open = (entry: DirEntry, siblings: DirEntry[] = [entry], src = rootSrc, canWrite?: boolean) =>
    act(() => api.current.open(entry, siblings, src, canWrite))
  const shown = () => [...view.container.querySelectorAll('[data-testid]')].map((e) => e.getAttribute('data-testid'))
  return { ...view, api, open, shown }
}

beforeEach(() => {
  stubs.mounts.length = 0
  useAudioPlayer.getState().close()
})

const viewers = [
  ['a.pdf', 'pdf'],
  ['a.stl', 'model'],
  ['a.ttf', 'font'],
  ['a.zip', 'archive'],
  ['a.docx', 'office'],
  ['a.epub', 'blob'],
  ['a.cbz', 'blob'],
] as const

describe('FilePreviewLayer with useFilePreviews', () => {
  it('renders nothing before anything is opened', () => {
    const { container, api } = setup()
    expect(container).toBeEmptyDOMElement()
    expect(api.current.source).toBeNull()
  })

  it.each(viewers)('opens %s in the %s dialog and closes it again', (name, id) => {
    const t = setup()
    t.open(file(name), [file(name)], mountSrc)
    expect(t.shown()).toEqual([id])
    const el = t.getByTestId(id)
    expect(el.dataset.path).toBe('/' + name)
    expect(el.dataset.name).toBe(name)
    expect(el.dataset.source).toBe(JSON.stringify(mountSrc))
    expect(t.api.current.source).toEqual(mountSrc)
    fireEvent.click(t.getByText('close ' + id))
    expect(t.shown()).toEqual([])
  })

  it('hands the blob to the matching viewer for EPUB and comics', () => {
    const t = setup()
    t.open(file('a.epub'))
    expect(t.getByText('epub:a.epub')).toBeInTheDocument()
    fireEvent.click(t.getByText('close blob'))
    t.open(file('a.cbr'))
    expect(t.getByText('comic:a.cbr')).toBeInTheDocument()
  })

  it('keeps the dialog mounted when another file of the same kind replaces it', () => {
    const t = setup()
    t.open(file('a.pdf'))
    t.open(file('b.pdf'))
    expect(t.getByTestId('pdf').dataset.path).toBe('/b.pdf')
    expect(stubs.mounts).toEqual(['pdf'])
  })

  it('mounts a fresh dialog for a comic after an EPUB', () => {
    const t = setup()
    t.open(file('a.epub'))
    t.open(file('a.cbz'))
    expect(stubs.mounts).toEqual(['blob', 'blob'])
  })

  it('collects images and videos for the gallery and starts at the opened one', () => {
    const t = setup()
    const siblings = [file('a.jpg'), file('n.txt'), file('b.mp4'), dir, file('c.png')]
    t.open(file('b.mp4'), siblings)
    expect(t.shown()).toEqual(['gallery'])
    expect(t.getByText('1:/a.jpg,/b.mp4,/c.png')).toBeInTheDocument()
    fireEvent.click(t.getByText('close gallery'))
    expect(t.shown()).toEqual([])
  })

  it('plays audio through the global store without opening a dialog', () => {
    const t = setup()
    const siblings = [file('a.mp3'), file('x.pdf'), file('b.flac')]
    t.open(file('b.flac'), siblings, mountSrc)
    expect(t.shown()).toEqual([])
    expect(useAudioPlayer.getState()).toMatchObject({
      source: mountSrc,
      index: 1,
      tracks: [{ path: '/a.mp3', name: 'a.mp3' }, { path: '/b.flac', name: 'b.flac' }],
    })
    expect(t.api.current.source).toEqual(mountSrc)
  })

  it('opens editable text in the editor, writable unless told otherwise', async () => {
    const onShare = vi.fn()
    const t = setup(onShare)
    t.open(file('n.txt'))
    expect(await t.findByText('canWrite=true')).toBeInTheDocument()
    expect(t.getByTestId('editor').dataset.path).toBe('/n.txt')
    fireEvent.click(t.getByText('share'))
    expect(onShare).toHaveBeenCalledOnce()
    fireEvent.click(t.getByText('close editor'))
    expect(t.shown()).toEqual([])
    t.open(file('n.txt'), [], rootSrc, false)
    expect(await t.findByText('canWrite=false')).toBeInTheDocument()
  })

  it('ignores directories and files without viewer or editor', () => {
    const t = setup()
    t.open(dir)
    t.open(file('a.exe'))
    expect(t.shown()).toEqual([])
    expect(t.api.current.source).toBeNull()
  })
})
