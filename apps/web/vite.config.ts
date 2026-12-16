import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'
import path from 'path'
import { readFileSync, readdirSync } from 'fs'
import { createRequire } from 'module'
import type { Plugin } from 'vite'

// Serves the pdf.js runtime data (CMaps, standard fonts, JS fallbacks for the
// wasm decoders) from our own origin under /pdfjs/, so pdf.js never has to
// reach for a CDN. Dev: middleware; build: emitted as assets.
function pdfjsAssets(): Plugin {
  const require = createRequire(import.meta.url)
  const root = path.dirname(require.resolve('pdfjs-dist/package.json'))
  const FALLBACKS = ['jbig2_nowasm_fallback.js', 'openjpeg_nowasm_fallback.js']
  const dirs: Array<[string, (f: string) => boolean]> = [
    ['cmaps',          () => true],
    ['standard_fonts', () => true],
    ['wasm',           (f) => FALLBACKS.includes(f)],
  ]
  const mime = (f: string) =>
    f.endsWith('.js') ? 'text/javascript' : 'application/octet-stream'
  return {
    name: 'privasync-pdfjs-assets',
    configureServer(server) {
      server.middlewares.use('/pdfjs/', (req, res, next) => {
        const rel = decodeURIComponent((req.url ?? '').split('?')[0]).replace(/^\/+/, '')
        const [dir, file, ...rest] = rel.split('/')
        const entry = dirs.find(([d]) => d === dir)
        if (!entry || !file || rest.length || file.includes('..') || !entry[1](file)) return next()
        try {
          res.setHeader('Content-Type', mime(file))
          res.end(readFileSync(path.join(root, dir, file)))
        } catch { next() }
      })
    },
    generateBundle() {
      for (const [dir, keep] of dirs) {
        for (const f of readdirSync(path.join(root, dir))) {
          if (!keep(f) || f.startsWith('LICENSE')) continue
          this.emitFile({
            type: 'asset',
            fileName: `pdfjs/${dir}/${f}`,
            source: readFileSync(path.join(root, dir, f)),
          })
        }
      }
    },
  }
}

const { version } = JSON.parse(readFileSync(path.resolve(__dirname, 'package.json'), 'utf-8'))

export default defineConfig({
  plugins: [react(), tailwindcss(), pdfjsAssets()],
  define: {
    __APP_VERSION__: JSON.stringify(version),
  },
  resolve: {
    alias: {
      '@privasync/ui':         path.resolve(__dirname, '../../packages/ui/src/index.ts'),
      '@privasync/api-client': path.resolve(__dirname, '../../packages/api-client/src/index.ts'),
    },
  },
  server: {
    port: 3000,
    proxy: {
      '/api':      { target: 'http://localhost:8080', changeOrigin: true },
      '/download': { target: 'http://localhost:8080', changeOrigin: true },
      '/updates':  { target: 'http://localhost:8080', changeOrigin: true },
    },
  },
  build: {
    outDir: 'dist',
    sourcemap: false,
  },
})
