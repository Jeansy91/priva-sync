import { useState, useEffect, useCallback, useMemo } from 'react'
import {
  Loader2, AlertCircle, Eye, EyeOff, Copy, Check, Clock, X, Link2, Lock, Globe, User as UserIcon,
} from 'lucide-react'
import {
  Button, Input, Select, Switch, DateTimePicker,
  Dialog, DialogContent, DialogHeader, DialogTitle, DialogDescription, DialogFooter,
} from '@privasync/ui'
import { ApiRequestError, type PathShareInfo, type UserSummary } from '@privasync/api-client'
import { useTranslation, translateApiError } from '@privasync/i18n'
import { apiClient, useAuthStore } from '../../store/auth'
import { useSSE } from '../../hooks/useSSE'
import { UserPickerField } from '../UserPickerField'
import {
  baseName, displayPath, generatePassword, isoToLocalInput, linkOf, linkURL,
} from './shareUtils'

export interface ShareDialogProps {
  rootID:   string
  rootName: string
  path:     string
  isDir:    boolean
  open:     boolean
  onClose:  () => void
  // Called after any successful change so the caller can refresh badges.
  onChanged?: () => void
}

type Role = 'read' | 'write'
type ExpiryMode = 'never' | '1' | '7' | '30' | 'custom'

const MIN_PASSWORD = 6

const inDays = (n: number) => new Date(Date.now() + n * 86_400_000).toISOString()

// One share dialog per path: people with access, plus the single public link
// (role, password, expiry). Replaces the former split Shares-page editor.
export function ShareDialog(props: ShareDialogProps) {
  if (!props.open) return null
  return <ShareDialogBody {...props} />
}

function ShareDialogBody({ rootID, rootName, path, isDir, onClose, onChanged }: ShareDialogProps) {
  const { t, i18n } = useTranslation()
  const localeTag = i18n.language === 'de' ? 'de-DE' : 'en-US'
  const me = useAuthStore((s) => s.user)

  const [entries, setEntries] = useState<PathShareInfo[]>([])
  const [loaded, setLoaded]   = useState(false)
  const [busy, setBusy]       = useState(false)
  const [error, setError]     = useState<string | null>(null)

  // add-person form
  const [picked, setPicked]   = useState<UserSummary | null>(null)
  const [addRole, setAddRole] = useState<Role>('read')
  // grant whose expiry picker is expanded
  const [expiryFor, setExpiryFor] = useState<string | null>(null)

  // link UI state
  const [confirmOff, setConfirmOff]   = useState(false)
  const [expiryMode, setExpiryMode]   = useState<ExpiryMode>('never')
  const [pwEditing, setPwEditing]     = useState(false)
  const [pwValue, setPwValue]         = useState('')
  const [pwVisible, setPwVisible]     = useState(false)
  const [copied, setCopied]           = useState(false)

  const users = useMemo(() => entries.filter((e) => e.share_type === 'user'), [entries])
  const pub   = useMemo(() => entries.find((e) => e.share_type === 'public') ?? null, [entries])
  const link  = useMemo(() => linkOf(pub), [pub])

  const fail = useCallback((e: unknown) => {
    setError(e instanceof ApiRequestError ? translateApiError(e.body) || t('shareDialog.failed') : t('shareDialog.failed'))
  }, [t])

  const load = useCallback(async () => {
    try {
      const map = await apiClient.sharesByRoot(rootID)
      setEntries(map?.[path] ?? [])
    } catch (e) {
      fail(e)
    } finally {
      setLoaded(true)
    }
  }, [rootID, path, fail])

  useEffect(() => { load() }, [load])

  useSSE({
    share_added:   () => { load() },
    share_revoked: () => { load() },
    share_updated: () => { load() },
  }, load)

  // Initialise the expiry selector from the stored link once it is known.
  const linkExpiry = link?.expiresAt ?? null
  const hasLink = !!link
  useEffect(() => {
    setExpiryMode((m) => (linkExpiry ? (m === 'never' ? 'custom' : m) : (m === 'custom' ? m : 'never')))
  }, [linkExpiry, hasLink])

  const run = async (fn: () => Promise<unknown>): Promise<boolean> => {
    setBusy(true)
    setError(null)
    try {
      await fn()
      await load()
      onChanged?.()
      return true
    } catch (e) {
      fail(e)
      return false
    } finally {
      setBusy(false)
    }
  }

  // ── people ────────────────────────────────────────────────────────────────
  const excludeIds = [
    ...users.map((u) => u.target_user_id).filter((id): id is string => !!id),
    ...(me?.id ? [me.id] : []),
  ]

  const addPerson = async () => {
    if (!picked) return
    const ok = await run(() => apiClient.shares.create(rootID, {
      path, share_type: 'user', target_user_id: picked.id, can_write: isDir && addRole === 'write',
    }))
    if (ok) { setPicked(null); setAddRole('read') }
  }

  const setGrant = (u: PathShareInfo, over: { canWrite?: boolean; expiresAt?: string | null }) =>
    run(() => apiClient.shares.updateGrant(u.share_id, u.target_user_id!, {
      can_write: isDir && (over.canWrite ?? u.can_write),
      expires_at: over.expiresAt !== undefined ? over.expiresAt : u.expires_at,
    }))

  const removePerson = (u: PathShareInfo) =>
    run(() => apiClient.shares.removeGrant(u.share_id, u.target_user_id!))

  // ── public link ───────────────────────────────────────────────────────────
  const putLink = (over: { canWrite?: boolean; expiresAt?: string | null; password?: string | null }) =>
    run(() => apiClient.shares.upsertPublicLink(rootID, {
      path,
      canWrite: isDir && (over.canWrite ?? link?.canWrite ?? false),
      expiresAt: over.expiresAt !== undefined ? over.expiresAt : (link?.expiresAt ?? null),
      ...(over.password !== undefined ? { password: over.password } : {}),
    }))

  const onAccessChange = async (v: string) => {
    if (v === 'link' && !link) {
      setConfirmOff(false)
      setExpiryMode('never')
      await putLink({ canWrite: false, expiresAt: null })
    } else if (v === 'invited' && link) {
      setConfirmOff(true)
    }
  }

  const disableLink = async () => {
    const ok = await run(() => apiClient.shares.removePublicLink(rootID, path))
    if (ok) {
      setConfirmOff(false)
      setPwEditing(false); setPwValue(''); setPwVisible(false)
    }
  }

  const onExpiryChange = async (v: string) => {
    const mode = v as ExpiryMode
    setExpiryMode(mode)
    if (mode === 'never') await putLink({ expiresAt: null })
    else if (mode !== 'custom') await putLink({ expiresAt: inDays(Number(mode)) })
  }

  const onCustomExpiry = (value: string) =>
    putLink({ expiresAt: value ? new Date(value).toISOString() : null })

  const savePassword = async () => {
    if (pwValue.length < MIN_PASSWORD) {
      setError(t('shareDialog.passwordTooShort', { min: MIN_PASSWORD }))
      return
    }
    const ok = await putLink({ password: pwValue })
    if (ok) { setPwEditing(false); setPwValue(''); setPwVisible(false) }
  }

  const onPasswordSwitch = async (on: boolean) => {
    if (on) { setPwEditing(true); return }
    setPwEditing(false); setPwValue(''); setPwVisible(false)
    if (link?.passwordProtected) await putLink({ password: null })
  }

  const copyLink = async () => {
    if (!link) return
    try {
      await navigator.clipboard.writeText(linkURL(link.token))
      setCopied(true)
      setTimeout(() => setCopied(false), 2000)
    } catch { /* clipboard unavailable */ }
  }

  const roleOptions = [
    { value: 'read',  label: t('shareDialog.roleView') },
    ...(isDir ? [{ value: 'write', label: t('shareDialog.roleEdit') }] : []),
  ]

  const passwordOn = pwEditing || !!link?.passwordProtected

  return (
    <Dialog open onOpenChange={(o) => { if (!o) onClose() }}>
      <DialogContent className="max-w-xl">
        <DialogHeader>
          <DialogTitle className="truncate">{t('shareDialog.title', { name: baseName(rootName, path) })}</DialogTitle>
          <DialogDescription className="truncate">{displayPath(rootName, path)}</DialogDescription>
        </DialogHeader>

        <div className="space-y-5">
          {error && (
            <div role="alert" className="flex items-center gap-2 rounded-md border border-destructive/50 bg-destructive/10 px-3 py-2 text-sm text-destructive">
              <AlertCircle className="h-4 w-4 shrink-0" />
              {error}
            </div>
          )}

          {!loaded ? (
            <div className="flex items-center justify-center py-10 gap-2 text-muted-foreground">
              <Loader2 className="h-5 w-5 animate-spin" />
              <span className="text-sm">{t('shares.loading')}</span>
            </div>
          ) : (
            <>
              {/* Add person */}
              <div className="flex items-start gap-2">
                <div className="flex-1 min-w-0">
                  <UserPickerField
                    selected={picked}
                    onSelect={setPicked}
                    onClear={() => setPicked(null)}
                    exclude={excludeIds}
                  />
                </div>
                <Select
                  className="w-40 shrink-0"
                  value={isDir ? addRole : 'read'}
                  onChange={(v) => setAddRole(v as Role)}
                  options={roleOptions}
                  disabled={busy}
                />
                <Button onClick={addPerson} disabled={busy || !picked}>{t('files.shareAddUser')}</Button>
              </div>

              {/* People with access */}
              <section className="space-y-2">
                <p className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                  {t('files.sharePeopleTitle')}
                </p>
                <div className="flex items-center gap-2 text-sm">
                  <UserIcon className="h-4 w-4 text-muted-foreground shrink-0" />
                  <span className="flex-1 truncate">{t('shareDialog.you', { name: me?.username ?? '' })}</span>
                  <span className="text-xs text-muted-foreground">{t('shareDialog.owner')}</span>
                </div>
                {users.map((u) => (
                  <div key={u.id} className="space-y-1.5">
                    <div className="flex items-center gap-2 text-sm">
                      <UserIcon className="h-4 w-4 text-muted-foreground shrink-0" />
                      <span className="flex-1 truncate">{u.target_username}</span>
                      {u.expires_at && (
                        <span className="text-xs text-muted-foreground">
                          {t('shares.expires')} {new Date(u.expires_at).toLocaleDateString(localeTag)}
                        </span>
                      )}
                      <Select
                        className="w-40 shrink-0"
                        value={u.can_write ? 'write' : 'read'}
                        onChange={(v) => setGrant(u, { canWrite: v === 'write' })}
                        options={roleOptions}
                        disabled={busy}
                      />
                      <button
                        type="button" disabled={busy}
                        onClick={() => setExpiryFor((cur) => (cur === u.id ? null : u.id))}
                        className="text-muted-foreground hover:text-foreground"
                        aria-label={t('shareDialog.setExpiry', { name: u.target_username ?? '' })}
                        title={t('shareDialog.setExpiry', { name: u.target_username ?? '' })}
                      >
                        <Clock className="h-4 w-4" />
                      </button>
                      <button
                        type="button" disabled={busy}
                        onClick={() => removePerson(u)}
                        className="text-muted-foreground hover:text-destructive"
                        aria-label={t('files.shareRemoveUser')}
                        title={t('files.shareRemoveUser')}
                      >
                        <X className="h-4 w-4" />
                      </button>
                    </div>
                    {expiryFor === u.id && (
                      <div className="pl-6">
                        <DateTimePicker
                          value={u.expires_at ? isoToLocalInput(u.expires_at) : ''}
                          onChange={(v) => setGrant(u, { expiresAt: v ? new Date(v).toISOString() : null })}
                          locale={localeTag}
                          placeholder={t('files.shareExpiresLabel')}
                          disabled={busy}
                          className="max-w-xs"
                        />
                      </div>
                    )}
                  </div>
                ))}
              </section>

              <hr className="border-border" />

              {/* General access */}
              <section className="space-y-3">
                <p className="inline-flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wide text-muted-foreground">
                  <Globe className="h-3.5 w-3.5" />{t('shareDialog.generalAccess')}
                </p>
                <Select
                  value={link ? 'link' : 'invited'}
                  onChange={onAccessChange}
                  options={[
                    { value: 'invited', label: t('shareDialog.accessInvited') },
                    { value: 'link',    label: t('shareDialog.accessLink') },
                  ]}
                  disabled={busy}
                />

                {confirmOff && link && (
                  <div role="alertdialog" className="rounded-md border border-destructive/50 bg-destructive/10 p-3 space-y-2">
                    <p className="text-sm font-medium">{t('shareDialog.disableTitle')}</p>
                    <p className="text-xs text-muted-foreground">{t('shareDialog.disableHint')}</p>
                    <div className="flex justify-end gap-2">
                      <Button size="sm" variant="outline" onClick={() => setConfirmOff(false)} disabled={busy}>
                        {t('common.cancel')}
                      </Button>
                      <Button size="sm" variant="destructive" onClick={disableLink} disabled={busy}>
                        {t('shareDialog.disableConfirm')}
                      </Button>
                    </div>
                  </div>
                )}

                {link && (
                  <div className="rounded-lg border border-border bg-muted/30 p-3 space-y-3">
                    {isDir && (
                      <div className="space-y-1">
                        <Select
                          value={link.canWrite ? 'write' : 'read'}
                          onChange={(v) => putLink({ canWrite: v === 'write' })}
                          options={roleOptions}
                          disabled={busy}
                        />
                        <p className="text-xs text-muted-foreground">{t('shareDialog.roleChangesLink')}</p>
                      </div>
                    )}

                    <div className="flex h-9 items-center gap-2 rounded-md border border-input bg-muted px-3">
                      <Link2 className="h-4 w-4 text-muted-foreground shrink-0" />
                      <input
                        readOnly
                        value={linkURL(link.token)}
                        aria-label={t('shareDialog.linkField')}
                        onFocus={(e) => e.currentTarget.select()}
                        className="text-xs flex-1 min-w-0 bg-transparent outline-none truncate"
                      />
                      <button
                        type="button" onClick={copyLink}
                        className="shrink-0 text-muted-foreground hover:text-foreground"
                        aria-label={t('shareDialog.copyIcon')}
                        title={t('shareDialog.copyIcon')}
                      >
                        {copied ? <Check className="h-4 w-4 text-green-500" /> : <Copy className="h-4 w-4" />}
                      </button>
                    </div>

                    {/* Password */}
                    <div className="space-y-2">
                      <Switch
                        checked={passwordOn}
                        onChange={onPasswordSwitch}
                        disabled={busy}
                        label={t('shareDialog.requirePassword')}
                      />
                      {pwEditing ? (
                        <div className="space-y-1.5">
                          <div className="flex items-center gap-2">
                            <div className="relative flex-1">
                              <Input
                                type={pwVisible ? 'text' : 'password'}
                                value={pwValue}
                                onChange={(e) => setPwValue(e.target.value)}
                                autoComplete="new-password"
                                aria-label={t('shareDialog.passwordField')}
                                placeholder={t('shareDialog.passwordField')}
                                className="pr-9"
                              />
                              <button
                                type="button"
                                onClick={() => setPwVisible((v) => !v)}
                                className="absolute right-2 top-1/2 -translate-y-1/2 text-muted-foreground hover:text-foreground"
                                aria-label={pwVisible ? t('shareDialog.hidePassword') : t('shareDialog.showPassword')}
                                title={pwVisible ? t('shareDialog.hidePassword') : t('shareDialog.showPassword')}
                              >
                                {pwVisible ? <EyeOff className="h-4 w-4" /> : <Eye className="h-4 w-4" />}
                              </button>
                            </div>
                            <Button
                              variant="outline" disabled={busy}
                              onClick={() => { setPwValue(generatePassword()); setPwVisible(true) }}
                            >
                              {t('shares.generate')}
                            </Button>
                            <Button onClick={savePassword} disabled={busy || !pwValue}>{t('common.save')}</Button>
                          </div>
                          <p className="text-xs text-muted-foreground">{t('shareDialog.passwordHint')}</p>
                        </div>
                      ) : link.passwordProtected && (
                        <div className="flex items-center gap-2 text-sm">
                          <Lock className="h-4 w-4 text-muted-foreground" />
                          <span className="flex-1">{t('shareDialog.passwordProtected')}</span>
                          <Button size="sm" variant="outline" disabled={busy} onClick={() => setPwEditing(true)}>
                            {t('shareDialog.passwordChange')}
                          </Button>
                        </div>
                      )}
                    </div>

                    {/* Expiry */}
                    <div className="space-y-1.5">
                      <label className="block text-xs font-medium text-muted-foreground">{t('shareDialog.expiresLabel')}</label>
                      <Select
                        value={expiryMode}
                        onChange={onExpiryChange}
                        options={[
                          { value: 'never',  label: t('shareDialog.expiryNever') },
                          { value: '1',      label: t('shareDialog.expiry1') },
                          { value: '7',      label: t('shareDialog.expiry7') },
                          { value: '30',     label: t('shareDialog.expiry30') },
                          { value: 'custom', label: t('shareDialog.expiryCustom') },
                        ]}
                        disabled={busy}
                      />
                      {expiryMode === 'custom' && (
                        <DateTimePicker
                          value={link.expiresAt ? isoToLocalInput(link.expiresAt) : ''}
                          onChange={onCustomExpiry}
                          locale={localeTag}
                          placeholder={t('files.shareExpiresLabel')}
                          disabled={busy}
                          className="max-w-xs"
                        />
                      )}
                      {link.expiresAt && expiryMode !== 'custom' && (
                        <p className="text-xs text-muted-foreground">
                          {t('shares.expires')} {new Date(link.expiresAt).toLocaleString(localeTag, { dateStyle: 'medium', timeStyle: 'short' })}
                        </p>
                      )}
                    </div>
                  </div>
                )}
              </section>
            </>
          )}
        </div>

        <DialogFooter className="justify-between">
          <div>
            {link && (
              <Button variant="outline" onClick={copyLink} disabled={busy}>
                <Copy className="h-4 w-4" />
                {t('shares.copyLink')}
              </Button>
            )}
          </div>
          <Button onClick={onClose}>{t('shareDialog.done')}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
