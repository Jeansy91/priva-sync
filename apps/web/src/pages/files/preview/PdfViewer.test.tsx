import { describe, it, expect, vi, beforeEach } from 'vitest'
import { renderWithI18n } from '../../../test/renderWithI18n'
import { PdfViewer } from './PdfViewer'

const h = vi.hoisted(() => {
  class PasswordException extends Error {
    name = 'PasswordException'
  }
  const page = {
    getViewport: vi.fn(({ scale }: { scale: number }) => ({ width: 100 * scale, height: 150 * scale })),
    render:      vi.fn(() => ({ promise: Promise.resolve(), cancel: vi.fn() })),
    cleanup:     vi.fn(),
  }
  const doc = { numPages: 3, getPage: vi.fn(async () => page) }
  const task = { promise: Promise.resolve(doc) as Promise<any>, destroy: vi.fn() }
  return { PasswordException, page, doc, task, getDocument: vi.fn(() => task) }
})

vi.mock('pdfjs-dist', () => ({
  getDocument: h.getDocument,
  PasswordException: h.PasswordException,
  GlobalWorkerOptions: {},
}))
vi.mock('pdfjs-dist/build/pdf.worker.min.mjs?url', () => ({ default: '/worker.js' }))

const blob = () => new Blob(['%PDF'], { type: 'application/pdf' })

beforeEach(() => {
  vi.clearAllMocks()
  h.task.promise = Promise.resolve(h.doc)
  h.getDocument.mockImplementation(() => h.task)
})

describe('PdfViewer', () => {
  it('zeigt die Seitenzahl und deaktiviert wasm', async () => {
    const { findByText, getByLabelText } = renderWithI18n(<PdfViewer blob={blob()} name="a.pdf" />, { lang: 'de' })
    await findByText('Seite 1 von 3')
    expect(getByLabelText('Vergrößern')).toBeInTheDocument()
    expect(getByLabelText('Verkleinern')).toBeInTheDocument()
    const opts = (h.getDocument.mock.calls[0] as any)[0]
    expect(opts.useWasm).toBe(false)
    expect(opts.wasmUrl).toMatch(/^\/pdfjs\//)
  })

  it('zeigt eine Fehlermeldung bei defektem PDF', async () => {
    h.task.promise = Promise.reject(new Error('Invalid PDF structure'))
    const { findByText } = renderWithI18n(<PdfViewer blob={blob()} name="a.pdf" />, { lang: 'de' })
    await findByText(/PDF konnte nicht geöffnet werden/)
  })

  it('zeigt eine eigene Meldung bei Passwortschutz', async () => {
    h.task.promise = Promise.reject(new h.PasswordException('pw'))
    const { findByText } = renderWithI18n(<PdfViewer blob={blob()} name="a.pdf" />, { lang: 'de' })
    await findByText(/Passwortgeschützte PDFs/)
  })

  it('zerstört den Loading-Task beim Unmount', async () => {
    const { findByText, unmount } = renderWithI18n(<PdfViewer blob={blob()} name="a.pdf" />, { lang: 'de' })
    await findByText('Seite 1 von 3')
    unmount()
    expect(h.task.destroy).toHaveBeenCalled()
  })
})
