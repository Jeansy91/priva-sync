import { Link2Off } from 'lucide-react'
import { useTranslation } from '@privasync/i18n'

/** Shown when the share link is expired, revoked or never existed (404/410). */
export default function PublicShareInvalid() {
  const { t } = useTranslation()
  return (
    <div className="flex justify-center px-4 py-16">
      <div className="w-full max-w-sm text-center space-y-3">
        <div className="mx-auto flex h-16 w-16 items-center justify-center rounded-full bg-muted">
          <Link2Off className="h-7 w-7 text-muted-foreground" />
        </div>
        <h1 className="text-2xl font-semibold tracking-tight">{t('shares.publicInvalidTitle')}</h1>
        <p className="text-sm text-muted-foreground">{t('shares.publicInvalidText')}</p>
      </div>
    </div>
  )
}
