import { Download, Folder } from 'lucide-react'
import { Button, FileIcon } from '@privasync/ui'
import { useTranslation } from '@privasync/i18n'
import type { PublicShareView } from '@privasync/api-client'
import { formatSize } from './format'

type Entry = PublicShareView['entries'][number]

interface Props {
  entries: Entry[]
  /** Owner-side path of the currently shown directory (used only to derive relative paths). */
  viewPath: string
  downloadURL: (sub: string) => string
  onOpenFolder: (name: string) => void
}

const GRID = 'grid grid-cols-[1fr_40px] sm:grid-cols-[1fr_110px_44px] items-center gap-2 px-3 sm:px-4'

export default function PublicShareList({ entries, viewPath, downloadURL, onOpenFolder }: Props) {
  const { t } = useTranslation()
  return (
    <div role="table" aria-label={t('shares.publicLabel')} className="rounded-lg border border-border overflow-hidden">
      <div role="row" className={`${GRID} h-10 border-b border-border text-sm font-medium text-muted-foreground`}>
        <div role="columnheader">{t('shares.publicColName')}</div>
        <div role="columnheader" className="hidden sm:block text-right">{t('shares.publicColSize')}</div>
        <div role="columnheader" className="w-0 overflow-hidden" aria-hidden="true" />
      </div>
      {entries.length === 0 && (
        <p className="py-10 text-center text-sm text-muted-foreground">{t('shares.publicEmpty')}</p>
      )}
      {entries.map((e) => {
        const rel = e.path.startsWith(viewPath)
          ? e.path.slice(viewPath.length).replace(/^\//, '')
          : e.name
        return (
          <div
            key={e.path}
            role="row"
            className={`${GRID} min-h-[52px] border-b border-border last:border-b-0 hover:bg-muted/50`}
          >
            <div role="cell" className="flex items-center gap-3 min-w-0">
              <span className="flex w-7 shrink-0 items-center justify-center">
                {e.is_dir
                  ? <Folder className="h-5 w-5 text-blue-500" />
                  : <FileIcon name={e.name} className="h-5 w-5" />}
              </span>
              <div className="min-w-0 py-1.5">
                {e.is_dir ? (
                  <button
                    type="button"
                    className="block max-w-full truncate text-left text-sm hover:underline"
                    onClick={() => onOpenFolder(e.name)}
                  >
                    {e.name}
                  </button>
                ) : (
                  <p className="truncate text-sm">{e.name}</p>
                )}
                {!e.is_dir && (
                  <p className="sm:hidden text-xs text-muted-foreground">{formatSize(e.size)}</p>
                )}
              </div>
            </div>
            <div role="cell" className="hidden sm:block text-right tabular-nums text-muted-foreground text-sm">
              {e.is_dir ? '—' : formatSize(e.size)}
            </div>
            <div role="cell" className="flex justify-end">
              <Button asChild variant="ghost" size="icon" className="h-8 w-8">
                <a
                  href={downloadURL(rel)}
                  aria-label={e.is_dir ? t('shares.publicDownloadFolder') : t('shares.publicDownload')}
                >
                  <Download className="h-4 w-4" />
                </a>
              </Button>
            </div>
          </div>
        )
      })}
    </div>
  )
}
