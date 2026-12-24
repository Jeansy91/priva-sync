import { useState, useEffect, useCallback, useMemo } from 'react'
import {
  Loader2, AlertCircle, Eye, EyeOff, Copy, Check, Link2, Lock, Globe, Calendar, Dices,
} from 'lucide-react'
import {
  Button, Input, Switch, DateTimePicker, cn,
  Dialog, DialogContent, DialogHeader, DialogTitle, DialogDescription, DialogFooter,
} from '@privasync/ui'
import { ApiRequestError, type PathShareInfo, type UserSummary } from '@privasync/api-client'
import { useTranslation, translateApiError } from '@privasync/i18n'
import { apiClient, useAuthStore } from '../../store/auth'
import { useSSE } from '../../hooks/useSSE'
import { UserPickerField } from '../UserPickerField'
import { UserAvatar } from '../layout/AppShell'
import { InlineSelect, type InlineOption } from './InlineSelect'
import {
  baseName, displayPath, generatePassword, isoToLocalInput, linkOf, linkURL,
} from './shareUtils'
import { localeTag as toLocaleTag } from '../../lib/format'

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
  const localeTag = toLocaleTag(i18n.language)
  const me = useAuthStore((s) => s.user)

  const [entries, setEntries] = useState<PathShareInfo[]>([])
  const [loaded, setLoaded]   = useState(false)
  const [busy, setBusy]       = useState(false)
  const [error, setError]     = useState<string | null>(null)

  // add-person form
  const [addRole, setAddRole] = useState<Role>('read')
  // grant whose expiry picker is expanded
  const [expiryFor, setExpiryFor] = useState<string | null>(null)

  // link UI state
  const [confirmOff, setConfirmOff]   = useState(false)
  const [showPicker, setShowPicker]   = useState(false)
  // Shown right after the link role was switched (the URL changed).
  const [roleHint, setRoleHint]       = useState(false)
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

  // Adding happens as soon as a user is picked from the search results.
  const addPerson = (u: UserSummary) =>
    run(() => apiClient.shares.create(rootID, {
      path, share_type: 'user', target_user_id: u.id, can_write: isDir && addRole === 'write',
    }))

  const setGrant = (u: PathShareInfo, over: { canWrite?: boolean; expiresAt?: string | null }) =>
    run(() => apiClient.shares.updateGrant(u.share_id, u.target_user_id!, {
      can_write: isDir && (over.canWrite ?? u.can_write),
      expires_at: over.expiresAt !== undefined ? over.expiresAt : u.expires_at,
    }))

  const removePerson = (u: PathShareInfo) =>
    run(() => apiClient.shares.removeGrant(u.share_id, u.target_user_id!))

  // ── public link ───────────────────────────────────────────────────────────
  const putLink = (over: { canWrite?: boolean; expiresAt?: string | null; password?: string | null }) => {
    setRoleHint(over.canWrite !== undefined)
    return run(() => apiClient.shares.upsertPublicLink(rootID, {
      path,
      canWrite: isDir && (over.canWrite ?? link?.canWrite ?? false),
      expiresAt: over.expiresAt !== undefined ? over.expiresAt : (link?.expiresAt ?? null),
      ...(over.password !== undefined ? { password: over.password } : {}),
    }))
  }

  const onAccessChange = async (v: string) => {
    if (v === 'link' && !link) {
      setConfirmOff(false)
      await putLink({ canWrite: false, expiresAt: null })
    } else if (v === 'invited' && link) {
      setConfirmOff(true)
    }
  }

  const disableLink = async () => {
    const ok = await run(() => apiClient.shares.removePublicLink(rootID, path))
    if (ok) {
      setConfirmOff(false)
      setShowPicker(false)
      setPwEditing(false); setPwValue(''); setPwVisible(false)
    }
  }

  const onExpiryChange = async (v: string) => {
    if (v === 'custom') { setShowPicker(true); return }
    setShowPicker(false)
    await putLink({ expiresAt: v === 'never' ? null : inDays(Number(v)) })
  }

  const onCustomExpiry = async (value: string) => {
    await putLink({ expiresAt: value ? new Date(value).toISOString() : null })
    if (value) setShowPicker(false)
  }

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

  const roleOptions: InlineOption[] = [
    { value: 'read', label: t('shareDialog.roleView') },
    ...(isDir ? [{ value: 'write', label: t('shareDialog.roleEdit') }] : []),
  ]
  const grantOptions: InlineOption[] = [
    ...roleOptions,
    { value: 'expiry', label: t('shareDialog.setExpiryItem'), action: true, separatorBefore: true },
    { value: 'remove', label: t('shareDialog.removeAccess'), action: true, destructive: true },
  ]
  const fmtDate = (iso: string) =>
    new Date(iso).toLocaleDateString(localeTag, { day: 'numeric', month: 'short', year: 'numeric' })

  const passwordOn = pwEditing || !!link?.passwordProtected

  const circle = 'grid h-8 w-8 shrink-0 place-items-center rounded-full'
  const label = 'text-[11px] font-semibold uppercase tracking-wide text-muted-foreground'

  return (
    <Dialog open onOpenChange={(o) => { if (!o) onClose() }}>
      <DialogContent className="w-[calc(100vw-2rem)] max-w-md text-sm">
        <DialogHeader className="mb-3">
          <DialogTitle className="truncate text-base">{t('shareDialog.title', { name: baseName(rootName, path) })}</DialogTitle>
          <DialogDescription className="truncate font-mono text-[13px]">{displayPath(rootName, path)}</DialogDescription>
        </DialogHeader>

        <div className="space-y-4">
          {error && (
            <div role="alert" className="flex items-center gap-2 rounded-md border border-destructive/50 bg-destructive/10 px-3 py-2 text-[13px] text-destructive">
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
              {/* Add person: search field with the role dropdown inside it */}
              <UserPickerField
                selected={null}
                onSelect={addPerson}
                onClear={() => {}}
                exclude={excludeIds}
                placeholder={t('shareDialog.addPlaceholder')}
                trailing={isDir ? (
                  <InlineSelect
                    value={addRole}
                    options={roleOptions}
                    onChange={(v) => setAddRole(v as Role)}
                    disabled={busy}
                    ariaLabel={t('shareDialog.addRole')}
                    className="text-muted-foreground hover:text-foreground"
                  />
                ) : undefined}
              />

              {/* People with access */}
              <section className="space-y-2.5">
                <p className={label}>{t('files.sharePeopleTitle')}</p>
                <div className="flex items-center gap-2.5">
                  <UserAvatar
                    user={me ? { id: me.id, username: me.username, avatar_url: me.avatar_url ?? null } : null}
                    size={30}
                  />
                  <div className="min-w-0 flex-1">
                    <p className="truncate font-medium">{t('shareDialog.you', { name: me?.username ?? '' })}</p>
                    <p className="text-xs text-muted-foreground">{t('shareDialog.owner')}</p>
                  </div>
                </div>
                {users.map((u) => (
                  <div key={u.id} className="space-y-1.5">
                    <div className="flex items-center gap-2.5">
                      <UserAvatar user={{ id: u.target_user_id ?? u.id, username: u.target_username ?? '?', avatar_url: null }} size={30} />
                      <div className="min-w-0 flex-1">
                        <p className="truncate font-medium">{u.target_username}</p>
                        {u.expires_at && (
                          <p className="text-xs text-muted-foreground">{t('shareDialog.until', { date: fmtDate(u.expires_at) })}</p>
                        )}
                      </div>
                      <InlineSelect
                        value={u.can_write ? 'write' : 'read'}
                        options={grantOptions}
                        disabled={busy}
                        ariaLabel={u.target_username ?? ''}
                        onChange={(v) => {
                          if (v === 'remove') removePerson(u)
                          else if (v === 'expiry') setExpiryFor(u.id)
                          else setGrant(u, { canWrite: v === 'write' })
                        }}
                      />
                    </div>
                    {expiryFor === u.id && (
                      <div className="pl-[42px]">
                        <DateTimePicker
                          value={u.expires_at ? isoToLocalInput(u.expires_at) : ''}
                          onChange={(v) => { setGrant(u, { expiresAt: v ? new Date(v).toISOString() : null }); if (v) setExpiryFor(null) }}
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
              <section className="space-y-2.5">
                <p className={label}>{t('shareDialog.generalAccess')}</p>

                <div className={cn(
                  'space-y-3 rounded-lg',
                  link && 'border border-primary/30 bg-primary/5 p-3',
                )}>
                  <div className="flex items-center gap-2.5">
                    <span className={cn(circle, link ? 'bg-primary/15 text-primary' : 'bg-muted text-muted-foreground')}>
                      {link ? <Globe className="h-4 w-4" /> : <Lock className="h-4 w-4" />}
                    </span>
                    <div className="min-w-0 flex-1">
                      <InlineSelect
                        align="start"
                        value={link ? 'link' : 'invited'}
                        onChange={onAccessChange}
                        disabled={busy}
                        className="-ml-1.5 text-sm"
                        options={[
                          { value: 'invited', label: t('shareDialog.accessInvited') },
                          { value: 'link',    label: t('shareDialog.accessLink') },
                        ]}
                      />
                      <p className="text-xs text-muted-foreground">
                        {link ? t('shareDialog.linkHint') : t('shareDialog.invitedHint')}
                      </p>
                    </div>
                    {link && isDir && (
                      <InlineSelect
                        value={link.canWrite ? 'write' : 'read'}
                        options={roleOptions}
                        onChange={(v) => putLink({ canWrite: v === 'write' })}
                        disabled={busy}
                        ariaLabel={t('shareDialog.linkRole')}
                      />
                    )}
                  </div>

                  {roleHint && link && isDir && (
                    <p className="text-xs text-muted-foreground">{t('shareDialog.roleChangesLink')}</p>
                  )}

                  {confirmOff && link && (
                    <div role="alertdialog" className="flex items-center gap-2 rounded-md border border-destructive/50 bg-destructive/10 px-3 py-2">
                      <div className="min-w-0 flex-1">
                        <p className="text-[13px] font-medium">{t('shareDialog.disableTitle')}</p>
                        <p className="text-xs text-muted-foreground">{t('shareDialog.disableHint')}</p>
                      </div>
                      <Button size="sm" variant="outline" onClick={() => setConfirmOff(false)} disabled={busy}>
                        {t('common.cancel')}
                      </Button>
                      <Button size="sm" variant="destructive" onClick={disableLink} disabled={busy}>
                        {t('shareDialog.disableConfirm')}
                      </Button>
                    </div>
                  )}

                  {link && (
                    <>
                      <div className="flex h-9 items-center gap-2 rounded-md border border-input bg-background px-3">
                        <input
                          readOnly
                          value={linkURL(link.token)}
                          aria-label={t('shareDialog.linkField')}
                          onFocus={(e) => e.currentTarget.select()}
                          className="min-w-0 flex-1 truncate bg-transparent font-mono text-xs outline-none"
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
                          className="w-full flex-row-reverse justify-between"
                          label={
                            <span className="inline-flex items-center gap-2 text-[13px]">
                              <Lock className="h-4 w-4 text-muted-foreground" />
                              {t('shareDialog.requirePassword')}
                            </span>
                          }
                        />
                        {pwEditing ? (
                          <div className="flex items-center gap-2 pl-6">
                            <div className="relative min-w-0 flex-1">
                              <Input
                                type={pwVisible ? 'text' : 'password'}
                                value={pwValue}
                                onChange={(e) => setPwValue(e.target.value)}
                                autoComplete="new-password"
                                aria-label={t('shareDialog.passwordField')}
                                placeholder={t('shareDialog.passwordField')}
                                className="h-8 pr-8 text-[13px]"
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
                              size="sm" variant="outline" disabled={busy}
                              onClick={() => { setPwValue(generatePassword()); setPwVisible(true) }}
                            >
                              <Dices className="h-3.5 w-3.5" />
                              {t('shares.generate')}
                            </Button>
                            <Button size="sm" onClick={savePassword} disabled={busy || !pwValue}>{t('common.save')}</Button>
                          </div>
                        ) : link.passwordProtected && (
                          <div className="flex items-center gap-2 pl-6 text-[13px]">
                            <span className="text-muted-foreground">{t('shareDialog.passwordSet')}</span>
                            <Button size="sm" variant="link" className="h-auto p-0 text-[13px]" disabled={busy} onClick={() => setPwEditing(true)}>
                              {t('shareDialog.passwordChange')}
                            </Button>
                          </div>
                        )}
                      </div>

                      {/* Expiry */}
                      <div className="space-y-2">
                        <div className="flex items-center gap-2 text-[13px]">
                          <Calendar className="h-4 w-4 text-muted-foreground" />
                          <span className="flex-1">{t('shareDialog.expiresLabel')}</span>
                          <InlineSelect
                            value={link.expiresAt ? '' : 'never'}
                            label={link.expiresAt ? fmtDate(link.expiresAt) : undefined}
                            onChange={onExpiryChange}
                            disabled={busy}
                            ariaLabel={t('shareDialog.expiresLabel')}
                            options={[
                              { value: 'never',  label: t('shareDialog.expiryNever') },
                              { value: '1',      label: t('shareDialog.expiry1') },
                              { value: '7',      label: t('shareDialog.expiry7') },
                              { value: '30',     label: t('shareDialog.expiry30') },
                              { value: 'custom', label: t('shareDialog.expiryCustom'), action: true, separatorBefore: true },
                            ]}
                          />
                        </div>
                        {showPicker && (
                          <div className="pl-6">
                            <DateTimePicker
                              value={link.expiresAt ? isoToLocalInput(link.expiresAt) : ''}
                              onChange={onCustomExpiry}
                              locale={localeTag}
                              placeholder={t('files.shareExpiresLabel')}
                              disabled={busy}
                              className="max-w-xs"
                            />
                          </div>
                        )}
                      </div>
                    </>
                  )}
                </div>
                {pwEditing && link && (
                  <p className="text-xs text-muted-foreground">{t('shareDialog.passwordHint')}</p>
                )}
              </section>
            </>
          )}
        </div>

        <DialogFooter className="justify-between">
          <div>
            {link && (
              <Button variant="outline" onClick={copyLink} disabled={busy}>
                <Link2 className="h-4 w-4" />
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
