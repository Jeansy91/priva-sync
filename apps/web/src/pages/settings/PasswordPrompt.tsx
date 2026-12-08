import { useCallback, useRef, useState, type ReactNode } from 'react'
import {
  Button, Input,
  Dialog, DialogContent, DialogHeader, DialogTitle,
  DialogDescription, DialogFooter,
} from '@privasync/ui'
import { useTranslation } from '@privasync/i18n'

/**
 * Re-authentication prompt for sensitive account actions. `ask()` resolves
 * with the entered password, or null when the user cancels; render `dialog`
 * once in the calling component.
 */
export function usePasswordPrompt(): { ask: () => Promise<string | null>; dialog: ReactNode } {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const [password, setPassword] = useState('')
  const resolver = useRef<((pw: string | null) => void) | null>(null)

  const ask = useCallback(() => new Promise<string | null>((resolve) => {
    resolver.current = resolve
    setPassword('')
    setOpen(true)
  }), [])

  const finish = (value: string | null) => {
    setOpen(false)
    setPassword('')
    resolver.current?.(value)
    resolver.current = null
  }

  const dialog = (
    <Dialog open={open} onOpenChange={(o) => { if (!o) finish(null) }}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t('settings.reauth.title')}</DialogTitle>
          <DialogDescription>{t('settings.reauth.description')}</DialogDescription>
        </DialogHeader>
        <Input
          type="password"
          aria-label={t('settings.reauth.label')}
          placeholder={t('settings.reauth.label')}
          autoComplete="current-password"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          onKeyDown={(e) => { if (e.key === 'Enter' && password) finish(password) }}
          autoFocus
        />
        <DialogFooter>
          <Button variant="outline" onClick={() => finish(null)}>
            {t('common.cancel')}
          </Button>
          <Button onClick={() => finish(password)} disabled={!password}>
            {t('settings.reauth.confirm')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )

  return { ask, dialog }
}

/** Maps a failed API call to a user-facing message, localizing the re-auth failure. */
export function reauthErrorMessage(err: unknown, t: (k: string) => string, fallback: string): string {
  const body = (err as { body?: { code?: string; error?: string } } | null)?.body
  if (body?.code === 'CURRENT_PASSWORD_WRONG') return t('settings.reauth.wrong')
  return body?.error ?? fallback
}
