import { AlertCircle, Loader2 } from 'lucide-react'
import { Button, Input } from '@privasync/ui'
import { useTranslation } from '@privasync/i18n'

interface Props {
  password: string
  onPasswordChange: (v: string) => void
  onSubmit: (e: React.FormEvent) => void
  unlocking: boolean
  error: string | null
}

export default function PublicSharePasswordForm({ password, onPasswordChange, onSubmit, unlocking, error }: Props) {
  const { t } = useTranslation()
  return (
    <div className="flex justify-center px-4 py-10 sm:py-16">
      <div className="w-full max-w-sm space-y-6">
        <div className="text-center space-y-2">
          <img src="/logo.png" alt="" className="mx-auto h-16 w-16" />
          <h1 className="text-2xl font-semibold tracking-tight">{t('shares.publicPasswordTitle')}</h1>
          <p className="text-sm text-muted-foreground">{t('shares.publicPasswordHint')}</p>
        </div>
        <form onSubmit={onSubmit} className="rounded-lg border border-border bg-card p-6 space-y-4">
          <div className="space-y-1.5">
            <label htmlFor="public-share-password" className="text-sm font-medium">
              {t('shares.publicPasswordField')}
            </label>
            <Input
              id="public-share-password"
              type="password"
              autoFocus
              autoComplete="off"
              value={password}
              onChange={(e) => onPasswordChange(e.target.value)}
            />
          </div>
          {error && (
            <p role="alert" className="flex items-center gap-2 text-sm text-destructive">
              <AlertCircle className="h-4 w-4 shrink-0" />
              {error}
            </p>
          )}
          <Button type="submit" className="w-full" disabled={unlocking || !password}>
            {unlocking && <Loader2 className="h-4 w-4 animate-spin" />}
            {t('shares.publicPasswordOpen')}
          </Button>
        </form>
      </div>
    </div>
  )
}
