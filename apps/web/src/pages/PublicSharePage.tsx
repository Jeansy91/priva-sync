import { useEffect, useState } from 'react'
import { useParams } from 'react-router-dom'
import { AlertCircle, Loader2 } from 'lucide-react'
import { useTranslation } from '@privasync/i18n'
import { apiClient } from '../store/auth'
import { ApiRequestError, type PublicShareView } from '@privasync/api-client'
import PublicShareLayout from './public-share/PublicShareLayout'
import PublicSharePasswordForm from './public-share/PublicSharePasswordForm'
import PublicShareInvalid from './public-share/PublicShareInvalid'
import PublicShareContent from './public-share/PublicShareContent'

function ErrorAlert({ message }: { message: string }) {
  return (
    <div className="flex items-center gap-2 rounded-md border border-destructive/50 bg-destructive/10 px-3 py-2 text-sm text-destructive">
      <AlertCircle className="h-4 w-4 shrink-0" />
      {message}
    </div>
  )
}

export default function PublicSharePage() {
  const { t } = useTranslation()
  const { token } = useParams<{ token: string }>()
  // Path relative to the share root; the owner's internal path is never shown.
  const [sub, setSub]     = useState('')
  const [view, setView]   = useState<PublicShareView | null>(null)
  const [loading, setLoading] = useState(true)
  const [error, setError] = useState<string | null>(null)
  // Link expired / revoked / unknown (404 or 410).
  const [invalid, setInvalid] = useState(false)
  // Password-protected share: show the unlock form until the cookie is set.
  const [locked, setLocked] = useState(false)
  const [reloadKey, setReloadKey] = useState(0)
  const [password, setPassword] = useState('')
  const [unlocking, setUnlocking] = useState(false)
  const [unlockError, setUnlockError] = useState<string | null>(null)

  useEffect(() => {
    if (!token) return
    setLoading(true)
    setError(null)
    setInvalid(false)
    apiClient.shares.publicEntries(token, sub || undefined)
      .then((v) => { setView(v); setLocked(false) })
      .catch((e) => {
        if (e instanceof ApiRequestError && e.status === 401 && e.body.code === 'SHARE_PASSWORD_REQUIRED') {
          setLocked(true)
        } else if (e instanceof ApiRequestError && (e.status === 404 || e.status === 410)) {
          setInvalid(true)
        } else {
          setError(t('shares.publicLoadFailed'))
        }
      })
      .finally(() => setLoading(false))
  }, [token, sub, t, reloadKey])

  const unlock = async (e: React.FormEvent) => {
    e.preventDefault()
    if (!token || !password) return
    setUnlocking(true)
    setUnlockError(null)
    try {
      await apiClient.shares.unlockPublic(token, password)
      setPassword('')
      setReloadKey((n) => n + 1)
    } catch (err) {
      if (err instanceof ApiRequestError && err.status === 429) setUnlockError(t('shares.publicPasswordRateLimited'))
      else if (err instanceof ApiRequestError && err.body.code === 'SHARE_PASSWORD_INVALID') setUnlockError(t('shares.publicPasswordInvalid'))
      else setUnlockError(t('shares.publicLoadFailed'))
    } finally {
      setUnlocking(false)
    }
  }

  if (!token) return null

  let body: React.ReactNode
  if (invalid) {
    body = <PublicShareInvalid />
  } else if (loading && !view) {
    body = (
      <div className="flex items-center justify-center py-24">
        <Loader2 className="h-8 w-8 animate-spin text-muted-foreground" />
      </div>
    )
  } else if (locked) {
    body = (
      <PublicSharePasswordForm
        password={password}
        onPasswordChange={setPassword}
        onSubmit={unlock}
        unlocking={unlocking}
        error={unlockError}
      />
    )
  } else if (view) {
    body = (
      <>
        {error && (
          <div className="max-w-4xl mx-auto px-4 sm:px-6 pt-6">
            <ErrorAlert message={error} />
          </div>
        )}
        <PublicShareContent token={token} view={view} sub={sub} onNavigate={setSub} />
      </>
    )
  } else {
    body = error && (
      <div className="max-w-4xl mx-auto px-4 sm:px-6 py-6 sm:py-8">
        <ErrorAlert message={error} />
      </div>
    )
  }

  return <PublicShareLayout>{body}</PublicShareLayout>
}
