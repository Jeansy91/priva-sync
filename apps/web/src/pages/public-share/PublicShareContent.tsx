import { useMemo } from 'react'
import { Clock, Download } from 'lucide-react'
import { Button, FileIcon } from '@privasync/ui'
import { useTranslation } from '@privasync/i18n'
import type { PublicShareView } from '@privasync/api-client'
import { apiClient } from '../../store/auth'
import PublicShareBreadcrumb from './PublicShareBreadcrumb'
import PublicShareList from './PublicShareList'
import { formatDate, formatSize } from './format'

const BADGE = 'inline-flex items-center gap-1 rounded-full bg-muted text-muted-foreground text-xs font-medium px-2.5 py-0.5'

interface Props {
  token: string
  view: PublicShareView
  /** Path relative to the share root. */
  sub: string
  onNavigate: (sub: string) => void
}

export default function PublicShareContent({ token, view, sub, onNavigate }: Props) {
  const { t, i18n } = useTranslation()
  const url = (s?: string) => apiClient.shares.publicDownloadURL(token, s || undefined)

  // Directories first, each block sorted by name — same order as the
  // authenticated file browser.
  const sorted = useMemo(() => [...view.entries].sort((a, b) => {
    if (a.is_dir !== b.is_dir) return a.is_dir ? -1 : 1
    return a.name.localeCompare(b.name, undefined, { sensitivity: 'base', numeric: true })
  }), [view.entries])

  const lastSegment = sub.split('/').filter(Boolean).pop()
  const fileName = view.is_file ? (view.entries[0]?.name || view.name) : ''
  const title = view.is_file
    ? (fileName || t('shares.publicTitle'))
    : (lastSegment || view.name || t('shares.publicTitle'))
  const fileSize = view.entries[0]?.size ?? 0

  const expiry = view.expires_at && (
    <span className={BADGE}>
      <Clock className="h-3 w-3" />
      {t('shares.publicExpiresOn', { date: formatDate(view.expires_at, i18n.language) })}
    </span>
  )

  return (
    <div className="max-w-4xl mx-auto px-4 sm:px-6 py-6 sm:py-8 space-y-5">
      {!view.is_file && <PublicShareBreadcrumb sub={sub} onNavigate={onNavigate} />}

      <div className="flex flex-col gap-4 sm:flex-row sm:items-end sm:justify-between">
        <div className="min-w-0 space-y-2">
          <h1 className="text-2xl sm:text-3xl font-semibold tracking-tight truncate">{title}</h1>
          <div className="flex flex-wrap items-center gap-2">
            {view.is_file
              ? <span className={BADGE}>{formatSize(fileSize)}</span>
              : <span className={BADGE}>{t('shares.publicItemCount', { count: view.entries.length })}</span>}
            {expiry}
          </div>
        </div>
        {!view.is_file && (
          <Button asChild className="w-full sm:w-auto">
            <a href={url(sub)}>
              <Download className="h-4 w-4" />
              {t('shares.publicDownloadAll')}
            </a>
          </Button>
        )}
      </div>

      {view.is_file ? (
        <div className="rounded-lg border border-border bg-card p-6 flex flex-col sm:flex-row items-center gap-4">
          <FileIcon name={fileName} className="h-12 w-12" />
          <div className="flex-1 min-w-0 text-center sm:text-left">
            <p className="font-medium truncate">{fileName}</p>
            <p className="text-sm text-muted-foreground">{formatSize(fileSize)}</p>
          </div>
          <Button asChild className="w-full sm:w-auto">
            <a href={url()}>
              <Download className="h-4 w-4" />
              {t('shares.publicDownload')}
            </a>
          </Button>
        </div>
      ) : (
        <PublicShareList
          entries={sorted}
          viewPath={view.path}
          downloadURL={url}
          onOpenFolder={(name) => onNavigate(sub ? `${sub}/${name}` : name)}
        />
      )}
    </div>
  )
}
