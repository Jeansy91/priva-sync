import { useEffect, useState } from 'react'
import { Link } from 'react-router-dom'
import { ArrowLeft, Download, ExternalLink, Info, Loader2, ShieldCheck } from 'lucide-react'
import { Button } from '@privasync/ui'
import { useTranslation } from '@privasync/i18n'
import { useAuthStore } from '../store/auth'
import PublicShareLayout from './public-share/PublicShareLayout'
import { AppleLogo, LinuxLogo, WindowsLogo } from '../components/OsLogos'

type Target = 'windows-x86_64' | 'darwin-x86_64' | 'darwin-aarch64' | 'linux-x86_64'

const TARGETS: Target[] = ['windows-x86_64', 'darwin-aarch64', 'darwin-x86_64', 'linux-x86_64']

interface DownloadEntry {
  target: string
  file:   string
  url:    string
}

// Response of GET /api/v1/client/downloads (public).
interface DownloadsResponse {
  version:     string
  release_url: string
  downloads:   DownloadEntry[]
}

function detectTarget(): Target {
  const ua   = navigator.userAgent
  const plat = navigator.platform || ''

  if (/Win/i.test(plat) || /Windows/i.test(ua)) return 'windows-x86_64'
  if (/Mac/i.test(plat)) {
    // The user agent does not reveal Apple Silicon reliably; default to it
    // unless the UA names Intel explicitly, since current Macs are arm64.
    if (/Intel/i.test(ua) && !/ARM|Apple Silicon/i.test(ua)) return 'darwin-x86_64'
    return 'darwin-aarch64'
  }
  return 'linux-x86_64'
}

const TARGET_LABEL_KEYS: Record<Target, string> = {
  'windows-x86_64': 'downloadPage.platform.windows',
  'darwin-aarch64': 'downloadPage.platform.macosArm',
  'darwin-x86_64':  'downloadPage.platform.macosIntel',
  'linux-x86_64':   'downloadPage.platform.linux',
}

const TARGET_HINT_KEYS: Record<Target, string> = {
  'windows-x86_64': 'downloadPage.hint.windows',
  'darwin-aarch64': 'downloadPage.hint.macos',
  'darwin-x86_64':  'downloadPage.hint.macos',
  'linux-x86_64':   'downloadPage.hint.linux',
}

function TargetIcon({ target, className = 'h-4 w-4' }: { target: Target; className?: string }) {
  if (target.startsWith('windows')) return <WindowsLogo className={`${className} text-[#0078D4]`} />
  if (target.startsWith('darwin'))  return <AppleLogo   className={`${className} text-foreground`} />
  return <LinuxLogo className={`${className} text-foreground`} />
}

function isTarget(t: string): t is Target {
  return (TARGETS as string[]).includes(t)
}

export default function DownloadPage() {
  const { t }               = useTranslation()
  const isAuthenticated     = useAuthStore((s) => s.isAuthenticated)
  const detected            = detectTarget()
  const [data, setData]     = useState<DownloadsResponse | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError]   = useState(false)

  useEffect(() => {
    const ctrl = new AbortController()
    ;(async () => {
      try {
        const res = await fetch('/api/v1/client/downloads', { signal: ctrl.signal })
        if (!res.ok) throw new Error(`HTTP ${res.status}`)
        setData(await res.json() as DownloadsResponse)
      } catch (err) {
        if ((err as Error).name === 'AbortError') return
        setError(true)
      } finally {
        if (!ctrl.signal.aborted) setLoading(false)
      }
    })()
    return () => ctrl.abort()
  }, [])

  const entries = (data?.downloads ?? []).filter((d) => isTarget(d.target))
  const primary = entries.find((d) => d.target === detected)
  const others  = entries.filter((d) => d !== primary)

  return (
    <PublicShareLayout label={t('downloadPage.label')} wide>
      <div className="relative flex flex-1 flex-col overflow-hidden">
        <div
          aria-hidden
          className="pointer-events-none absolute inset-x-0 top-0 h-96 bg-[radial-gradient(ellipse_at_top,hsl(var(--primary)/0.14),transparent_70%)]"
        />
        <div className="relative mx-auto flex w-full max-w-7xl flex-1 flex-col px-4 pb-12 pt-6 sm:px-6 lg:px-8 2xl:max-w-[110rem] 2xl:px-12">
          <Link
            to={isAuthenticated ? '/files' : '/login'}
            className="inline-flex items-center gap-1.5 self-start text-sm text-muted-foreground hover:text-foreground"
          >
            <ArrowLeft className="h-3.5 w-3.5" />
            {isAuthenticated ? t('downloadPage.back') : t('downloadPage.backToLogin')}
          </Link>

          <div className="my-auto flex flex-col gap-10 py-8 lg:gap-14 2xl:gap-20">
            <div className="grid gap-8 lg:grid-cols-2 lg:items-center lg:gap-16 2xl:gap-28">
              <section className="flex flex-col items-center text-center lg:items-start lg:text-left">
                <img src="/logo.png" alt="" className="h-16 w-16 lg:h-20 lg:w-20 2xl:h-28 2xl:w-28" />
                <h1 className="mt-5 text-3xl font-bold tracking-tight sm:text-4xl lg:text-5xl 2xl:text-7xl">{t('downloadPage.title')}</h1>
                <p className="mt-3 max-w-xl text-sm text-muted-foreground sm:text-base lg:mt-4 lg:text-lg 2xl:max-w-2xl 2xl:text-2xl">{t('downloadPage.subtitle')}</p>
                {data?.version && (
                  <span className="mt-4 inline-flex items-center rounded-full bg-muted px-3 py-1 text-xs font-medium text-muted-foreground">
                    {t('downloadPage.versionChip', { version: data.version })}
                  </span>
                )}
              </section>

              <div className="space-y-4">
                {loading && (
                  <div className="flex items-center justify-center gap-2 rounded-xl border border-border bg-card px-4 py-10 text-sm text-muted-foreground">
                    <Loader2 className="h-4 w-4 animate-spin" />
                    {t('downloadPage.loading')}
                  </div>
                )}

                {error && (
                  <div className="rounded-xl border border-destructive/50 bg-destructive/10 px-4 py-8 text-center text-sm text-destructive">
                    {t('downloadPage.loadError')}
                  </div>
                )}

                {!loading && !error && entries.length === 0 && (
                  <div className="rounded-xl border border-border bg-muted/30 px-4 py-10 text-center text-sm text-muted-foreground">
                    {t('downloadPage.empty')}
                  </div>
                )}

                {data && primary && (
                  <div className="rounded-2xl border border-primary/30 bg-gradient-to-br from-primary/10 via-card to-card p-5 shadow-sm ring-1 ring-primary/10 sm:p-6 lg:p-8 2xl:p-12">
                    <div className="flex min-w-0 items-center gap-4">
                      <div className="flex h-12 w-12 shrink-0 items-center justify-center rounded-xl bg-muted lg:h-14 lg:w-14 2xl:h-20 2xl:w-20">
                        <TargetIcon target={detected} className="h-6 w-6 lg:h-7 lg:w-7 2xl:h-10 2xl:w-10" />
                      </div>
                      <div className="min-w-0">
                        <p className="text-xs font-medium uppercase tracking-wide text-primary">
                          {t('downloadPage.recommended')}
                        </p>
                        <p className="mt-0.5 text-lg font-semibold leading-snug lg:text-xl 2xl:text-3xl">{t(TARGET_LABEL_KEYS[detected])}</p>
                        <p className="truncate font-mono text-xs text-muted-foreground">{primary.file}</p>
                      </div>
                    </div>
                    <Button asChild size="lg" className="mt-5 w-full 2xl:mt-8 2xl:h-14 2xl:text-lg">
                      <a href={primary.url} download>
                        <Download className="h-4 w-4" />
                        {t('downloadPage.downloadVersion', { version: data.version })}
                      </a>
                    </Button>
                    <div className="mt-5 flex items-start gap-2.5 rounded-lg bg-muted/50 px-3 py-2.5 text-sm text-muted-foreground">
                      <Info className="mt-0.5 h-4 w-4 shrink-0" />
                      <p>{t(TARGET_HINT_KEYS[detected])}</p>
                    </div>
                  </div>
                )}
              </div>
            </div>

            {data && entries.length > 0 && (
              <>
                {others.length > 0 && (
                  <section className="space-y-3">
                    <h2 className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
                      {primary ? t('downloadPage.otherPlatforms') : t('downloadPage.allPlatforms')}
                    </h2>
                    <div className="grid gap-3 sm:grid-cols-2 md:grid-cols-3 lg:gap-4 2xl:gap-6">
                      {others.map((d) => {
                        const target = d.target as Target
                        const label = t(TARGET_LABEL_KEYS[target])
                        return (
                          <a
                            key={d.target}
                            href={d.url}
                            download
                            aria-label={label}
                            className="group flex flex-col gap-3 rounded-xl border border-border bg-card p-4 transition-all hover:-translate-y-0.5 hover:border-primary/40 hover:shadow-md focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring lg:p-5 2xl:p-8"
                          >
                            <div className="flex items-center gap-3">
                              <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg bg-muted">
                                <TargetIcon target={target} className="h-5 w-5" />
                              </div>
                              <p className="min-w-0 flex-1 text-sm font-semibold">{label}</p>
                              <Download className="h-4 w-4 shrink-0 text-muted-foreground transition-colors group-hover:text-primary" />
                            </div>
                            <p className="text-xs leading-relaxed text-muted-foreground">{t(TARGET_HINT_KEYS[target])}</p>
                          </a>
                        )
                      })}
                    </div>
                  </section>
                )}

                <div className="flex flex-col gap-3 border-t border-border pt-5 text-xs text-muted-foreground sm:flex-row sm:items-center sm:justify-between sm:gap-6">
                  <p className="flex items-start gap-2">
                    <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0" />
                    {t('downloadPage.updateNote')}
                  </p>
                  {data.release_url && (
                    <a
                      href={data.release_url}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="inline-flex shrink-0 items-center gap-1.5 hover:text-foreground"
                    >
                      <ExternalLink className="h-3.5 w-3.5" />
                      {t('downloadPage.releaseNotes')}
                    </a>
                  )}
                </div>
              </>
            )}
          </div>
        </div>
      </div>
    </PublicShareLayout>
  )
}
