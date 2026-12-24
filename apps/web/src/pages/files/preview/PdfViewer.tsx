import { useCallback, useEffect, useRef, useState } from 'react'
import { AlertCircle, Loader2, Maximize2, ZoomIn, ZoomOut } from 'lucide-react'
import { useTranslation } from '@privasync/i18n'
import * as pdfjs from 'pdfjs-dist'
import workerUrl from 'pdfjs-dist/build/pdf.worker.min.mjs?url'

// Worker, CMaps, fonts and decoder fallbacks all come from our own origin
// (see the pdfjsAssets plugin in vite.config.ts) — no CDN, CSP-safe.
pdfjs.GlobalWorkerOptions.workerSrc = workerUrl

const ASSET_BASE = '/pdfjs/'
const MIN_SCALE = 0.25
const MAX_SCALE = 5
const ZOOM_STEP = 1.25
// Hard cap on canvas pixels per page (mobile browsers limit canvas memory).
const MAX_CANVAS_PIXELS = 16_000_000
const PAGE_GAP = 12

type PageInfo = { w: number; h: number } // viewport size at scale 1

// PdfViewer renders a PDF with pdf.js onto canvases (one per page). Pages are
// rendered lazily when they come near the viewport. Used where the browser has
// no built-in PDF viewer.
export function PdfViewer({ blob }: { blob: Blob; name: string }) {
  const { t } = useTranslation()
  const [pdf, setPdf] = useState<any>(null)
  const [pages, setPages] = useState<PageInfo[]>([])
  const [error, setError] = useState<string | null>(null)
  const [width, setWidth] = useState(0)
  const [zoom, setZoom] = useState(1) // multiplier on top of fit-to-width
  const [current, setCurrent] = useState(1)
  const scrollRef = useRef<HTMLDivElement | null>(null)

  // Track container width for fit-to-width.
  useEffect(() => {
    const el = scrollRef.current
    if (!el) return
    const measure = () => setWidth(el.clientWidth)
    measure()
    if (typeof ResizeObserver === 'undefined') return
    const ro = new ResizeObserver(measure)
    ro.observe(el)
    return () => ro.disconnect()
  }, [pdf])

  // Load the document; destroy the loading task (and document) on cleanup.
  useEffect(() => {
    let cancelled = false
    let task: any = null
    setPdf(null); setPages([]); setError(null); setCurrent(1)

    ;(async () => {
      try {
        const data = new Uint8Array(await blob.arrayBuffer())
        if (cancelled) return
        task = pdfjs.getDocument({
          data,
          wasmUrl:             `${ASSET_BASE}wasm/`,
          cMapUrl:             `${ASSET_BASE}cmaps/`,
          cMapPacked:          true,
          standardFontDataUrl: `${ASSET_BASE}standard_fonts/`,
          // CSP has no 'wasm-unsafe-eval': use the JS decoder fallbacks.
          // (pdf.js 6 no longer evals; isEvalSupported no longer exists.)
          useWasm:             false,
        })
        const doc = await task.promise
        if (cancelled) return
        const infos: PageInfo[] = []
        for (let i = 1; i <= doc.numPages; i++) {
          const page = await doc.getPage(i)
          const vp = page.getViewport({ scale: 1 })
          infos.push({ w: vp.width, h: vp.height })
          page.cleanup?.()
          if (cancelled) return
        }
        setPages(infos)
        setPdf(doc)
      } catch (e: any) {
        if (cancelled) return
        setError(
          e?.name === 'PasswordException' || e instanceof (pdfjs as any).PasswordException
            ? t('files.pdfPasswordProtected')
            : t('files.pdfLoadFailed'),
        )
      }
    })()

    return () => {
      cancelled = true
      try { task?.destroy?.() } catch {}
    }
  }, [blob, t])

  // Fit-to-width scale for page i (CSS px per PDF unit).
  const scaleFor = useCallback((p: PageInfo) => {
    const avail = Math.max(width - 16, 100)
    return (avail / p.w) * zoom
  }, [width, zoom])

  const changeZoom = (f: number) => setZoom((z) => {
    const first = pages[0]
    const base = first ? Math.max(width - 16, 100) / first.w : 1
    return Math.min(MAX_SCALE / base, Math.max(MIN_SCALE / base, z * f))
  })

  // Page indicator: page whose box covers the viewport's upper third.
  const onScroll = () => {
    const el = scrollRef.current
    if (!el) return
    const probe = el.getBoundingClientRect().top + el.clientHeight / 3
    let cur = 1
    el.querySelectorAll<HTMLElement>('[data-page]').forEach((n) => {
      if (n.getBoundingClientRect().top <= probe) cur = Number(n.dataset.page)
    })
    setCurrent(cur)
  }

  if (error) {
    return (
      <div className="flex-1 min-h-0 flex items-center justify-center gap-2 px-4 py-12 text-sm text-destructive">
        <AlertCircle className="h-4 w-4" />
        <span>{error}</span>
      </div>
    )
  }

  return (
    <div className="flex-1 min-h-0 flex flex-col bg-muted/30">
      <div className="flex-1 min-h-0 relative">
        <div
          ref={scrollRef}
          onScroll={onScroll}
          className="absolute inset-0 overflow-auto"
        >
          {!pdf ? (
            <div className="h-full flex items-center justify-center gap-2 text-muted-foreground">
              <Loader2 className="h-6 w-6 animate-spin" />
              <span className="text-sm">{t('files.pdfLoading')}</span>
            </div>
          ) : (
            <div
              className="flex flex-col items-center p-2"
              style={{ gap: PAGE_GAP, width: 'max-content', minWidth: '100%' }}
            >
              {pages.map((p, i) => (
                <PdfPage
                  key={i}
                  pdf={pdf}
                  index={i + 1}
                  info={p}
                  scale={scaleFor(p)}
                  root={scrollRef}
                />
              ))}
            </div>
          )}
        </div>
      </div>
      <div className="flex items-center justify-center gap-2 border-t border-border bg-background px-4 py-2 shrink-0">
        <button
          type="button"
          aria-label={t('files.pdfZoomOut')}
          onClick={() => changeZoom(1 / ZOOM_STEP)}
          disabled={!pdf}
          className="rounded-md p-1.5 hover:bg-accent disabled:opacity-50"
        >
          <ZoomOut className="h-5 w-5" />
        </button>
        <button
          type="button"
          aria-label={t('files.pdfFitWidth')}
          onClick={() => setZoom(1)}
          disabled={!pdf}
          className="rounded-md p-1.5 hover:bg-accent disabled:opacity-50"
        >
          <Maximize2 className="h-5 w-5" />
        </button>
        <button
          type="button"
          aria-label={t('files.pdfZoomIn')}
          onClick={() => changeZoom(ZOOM_STEP)}
          disabled={!pdf}
          className="rounded-md p-1.5 hover:bg-accent disabled:opacity-50"
        >
          <ZoomIn className="h-5 w-5" />
        </button>
        {pdf && (
          <span className="ml-2 text-sm text-muted-foreground tabular-nums">
            {t('files.pdfPageOf', { page: current, total: pages.length })}
          </span>
        )}
      </div>
    </div>
  )
}

function PdfPage({ pdf, index, info, scale, root }: {
  pdf: any
  index: number
  info: PageInfo
  scale: number
  root: React.RefObject<HTMLDivElement | null>
}) {
  const boxRef = useRef<HTMLDivElement | null>(null)
  const canvasRef = useRef<HTMLCanvasElement | null>(null)
  const [visible, setVisible] = useState(false)
  const cssW = info.w * scale
  const cssH = info.h * scale

  // Render when within ~1 viewport of the scroll area; drop the bitmap again
  // when far away to bound memory on large documents.
  useEffect(() => {
    const el = boxRef.current
    if (!el || typeof IntersectionObserver === 'undefined') { setVisible(true); return }
    const io = new IntersectionObserver(
      (entries) => { for (const e of entries) setVisible(e.isIntersecting) },
      { root: root.current, rootMargin: '100% 0px' },
    )
    io.observe(el)
    return () => io.disconnect()
  }, [root])

  useEffect(() => {
    const canvas = canvasRef.current
    if (!canvas) return
    if (!visible) { canvas.width = 0; canvas.height = 0; return }
    let cancelled = false
    let renderTask: any = null
    ;(async () => {
      try {
        const page = await pdf.getPage(index)
        if (cancelled) return
        let dpr = window.devicePixelRatio || 1
        const px = cssW * cssH * dpr * dpr
        if (px > MAX_CANVAS_PIXELS) dpr *= Math.sqrt(MAX_CANVAS_PIXELS / px)
        const viewport = page.getViewport({ scale: scale * dpr })
        canvas.width = Math.floor(viewport.width)
        canvas.height = Math.floor(viewport.height)
        const ctx = canvas.getContext('2d')
        if (!ctx) return
        renderTask = page.render({ canvasContext: ctx, canvas, viewport })
        await renderTask.promise
      } catch {
        // RenderingCancelledException on re-render/unmount is expected.
      }
    })()
    return () => {
      cancelled = true
      try { renderTask?.cancel?.() } catch {}
    }
  }, [pdf, index, scale, visible, cssW, cssH])

  return (
    <div
      ref={boxRef}
      data-page={index}
      className="bg-white shadow shrink-0"
      style={{ width: cssW, height: cssH }}
    >
      <canvas ref={canvasRef} style={{ width: cssW, height: cssH, display: 'block' }} />
    </div>
  )
}
