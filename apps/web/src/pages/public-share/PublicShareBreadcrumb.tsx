import { ChevronRight, Home } from 'lucide-react'
import { cn } from '@privasync/ui'
import { useTranslation } from '@privasync/i18n'

interface Props {
  /** Path relative to the share root (never the owner's internal path). */
  sub: string
  onNavigate: (sub: string) => void
}

export default function PublicShareBreadcrumb({ sub, onNavigate }: Props) {
  const { t } = useTranslation()
  const segments = sub.split('/').filter(Boolean)
  return (
    <nav aria-label={t('shares.publicBreadcrumb')} className="flex items-center gap-1 text-sm text-muted-foreground min-w-0">
      <button
        type="button"
        onClick={() => onNavigate('')}
        aria-label={t('shares.publicRoot')}
        className={cn('shrink-0 hover:text-foreground', segments.length === 0 && 'text-foreground')}
      >
        <Home className="h-4 w-4" />
      </button>
      {segments.map((seg, i) => {
        const last = i === segments.length - 1
        return (
          <span key={i} className="flex items-center gap-1 min-w-0">
            <ChevronRight className="h-3.5 w-3.5 shrink-0" />
            <button
              type="button"
              onClick={() => onNavigate(segments.slice(0, i + 1).join('/'))}
              aria-current={last ? 'page' : undefined}
              className={cn('truncate hover:text-foreground', last && 'text-foreground')}
            >
              {seg}
            </button>
          </span>
        )
      })}
    </nav>
  )
}
