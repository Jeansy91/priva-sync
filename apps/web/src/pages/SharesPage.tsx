import { useState, useEffect, useCallback, useMemo } from 'react'
import { useSearchParams } from 'react-router-dom'
import {
  Share2, Loader2, AlertCircle, X, Eye, FilePen, Trash2, Globe, Lock, Clock, Search,
} from 'lucide-react'
import { Button, Input } from '@privasync/ui'
import { apiClient } from '../store/auth'
import type { PathShareInfo, SyncRoot } from '@privasync/api-client'
import { useTranslation } from '@privasync/i18n'
import { useScrolled } from '../hooks/useScrolled'
import { useSSE } from '../hooks/useSSE'
import { ShareDialog } from '../components/share/ShareDialog'
import { displayPath, linkOf } from '../components/share/shareUtils'
import { PageHeader } from '../components/PageHeader'

// Overview of all shared paths: the user-share aggregate (its recipient
// grants) plus the optional public link. Editing happens in ShareDialog.
type ShareGroup = {
  rootID:      string
  rootName:    string
  path:        string
  isDir:       boolean
  aggregateID: string | null
  users:       PathShareInfo[]
  pub:         PathShareInfo | null
}

const keyOf = (rootID: string, path: string) => `${rootID} ${path}`

export default function SharesPage() {
  const { t, i18n } = useTranslation()
  const localeTag = i18n.language === 'de' ? 'de-DE' : 'en-US'
  const { scrolled, onScroll } = useScrolled()
  const [roots, setRoots]     = useState<SyncRoot[]>([])
  const [groups, setGroups]   = useState<ShareGroup[]>([])
  const [loading, setLoading] = useState(true)
  const [error, setError]     = useState<string | null>(null)
  const [query, setQuery]     = useState('')
  // Path whose ShareDialog is open (from a card or from /shares?root&path&dir).
  const [target, setTarget] = useState<{ rootID: string; rootName: string; path: string; isDir: boolean } | null>(null)
  const [autoOpened, setAutoOpened] = useState(false)

  const [searchParams, setSearchParams] = useSearchParams()
  const qRoot = searchParams.get('root')
  const qPath = searchParams.get('path')
  const qDir  = searchParams.get('dir') === '1'

  const clearTarget = () => {
    const next = new URLSearchParams(searchParams)
    next.delete('root'); next.delete('path'); next.delete('dir')
    setSearchParams(next, { replace: true })
  }

  const load = useCallback(async () => {
    setError(null)
    try {
      const rs: SyncRoot[] = (await apiClient.files.listSyncRoots()) ?? []
      setRoots(rs)
      const maps = await Promise.all(
        rs.map(async (r) => ({ root: r, map: await apiClient.sharesByRoot(r.id) })),
      )
      const next: ShareGroup[] = []
      for (const { root, map } of maps) {
        for (const [path, entries] of Object.entries(map)) {
          const users = entries.filter((e) => e.share_type === 'user')
          const pub = entries.find((e) => e.share_type === 'public') ?? null
          if (users.length === 0 && !pub) continue
          next.push({
            rootID: root.id, rootName: root.name, path,
            isDir: path === '/' || pub?.write_token != null || users.some((u) => u.can_write),
            aggregateID: users[0]?.share_id ?? null,
            users, pub,
          })
        }
      }
      next.sort((a, b) =>
        displayPath(a.rootName, a.path).localeCompare(displayPath(b.rootName, b.path), undefined, { sensitivity: 'base' }))
      setGroups(next)
    } catch {
      setError(t('shares.loadFailed'))
    } finally {
      setLoading(false)
    }
  }, [t])

  useEffect(() => { load() }, [load])

  useSSE({
    share_added:   () => { load() },
    share_revoked: () => { load() },
    share_updated: () => { load() },
  }, load)

  // Old links / the share badge: /shares?root&path&dir opens the dialog for
  // that path straight away (also when it has no share yet).
  useEffect(() => {
    if (autoOpened || !qRoot || !qPath) return
    const root = roots.find((r) => r.id === qRoot)
    if (!root) return
    setAutoOpened(true)
    setTarget({ rootID: root.id, rootName: root.name, path: qPath, isDir: qDir })
  }, [autoOpened, qRoot, qPath, qDir, roots])

  // A path navigated in from the Files view that has no share yet gets a
  // synthetic, empty group so it can be configured straight away.
  const visible = useMemo<ShareGroup[]>(() => {
    let list = groups
    if (qRoot && qPath && !groups.some((g) => g.rootID === qRoot && g.path === qPath)) {
      const root = roots.find((r) => r.id === qRoot)
      if (root) {
        list = [
          { rootID: qRoot, rootName: root.name, path: qPath, isDir: qDir, aggregateID: null, users: [], pub: null },
          ...groups,
        ]
      }
    }
    if (qPath) list = list.filter((g) => g.path === qPath && (!qRoot || g.rootID === qRoot))
    const q = query.trim().toLowerCase()
    if (q) {
      list = list.filter((g) =>
        displayPath(g.rootName, g.path).toLowerCase().includes(q)
        || g.users.some((u) => (u.target_username ?? '').toLowerCase().includes(q)))
    }
    return list
  }, [groups, roots, qRoot, qPath, qDir, query])

  // Filter chip shows the root-aware label, never a bare "/".
  const filterLabel = qPath
    ? displayPath(roots.find((r) => r.id === qRoot)?.name ?? '', qPath)
    : ''

  return (
    <div className="flex flex-col h-full">
      <PageHeader
        title={t('shares.title')}
        subtitle={t('shares.subtitle')}
        scrolled={scrolled}
        actions={
          <div className="relative w-full sm:w-64">
            <Search className="pointer-events-none absolute left-2.5 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              type="search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t('shares.searchPlaceholder')}
              aria-label={t('shares.searchPlaceholder')}
              className="pl-8"
            />
          </div>
        }
      />

      <div className="flex-1 overflow-auto" onScroll={onScroll}>
        <div className="max-w-7xl mx-auto p-4 sm:p-6 space-y-4">
          {error && (
            <div className="flex items-center gap-2 rounded-md border border-destructive/50 bg-destructive/10 px-3 py-2 text-sm text-destructive">
              <AlertCircle className="h-4 w-4 shrink-0" />
              {error}
            </div>
          )}

          {qPath && (
            <div className="flex items-center gap-2 rounded-md border border-border bg-muted/40 px-3 py-2 text-sm">
              <span className="text-muted-foreground">{t('shares.filterPath')}:</span>
              <code className="font-mono">{filterLabel}</code>
              <button
                type="button"
                onClick={clearTarget}
                className="ml-auto text-muted-foreground hover:text-foreground"
                aria-label={t('shares.filterClear')}
                title={t('shares.filterClear')}
              >
                <X className="h-4 w-4" />
              </button>
            </div>
          )}

          {loading && groups.length === 0 ? (
            <div className="flex items-center justify-center py-20 gap-2 text-muted-foreground">
              <Loader2 className="h-5 w-5 animate-spin" />
              <span className="text-sm">{t('shares.loading')}</span>
            </div>
          ) : visible.length === 0 ? (
            <div className="flex flex-col items-center justify-center py-20 gap-3 text-center">
              <Share2 className="h-12 w-12 text-muted-foreground/40" />
              <div>
                <p className="text-base font-medium">{t('shares.noneTitle')}</p>
                <p className="text-sm text-muted-foreground mt-1">{t('shares.noneHint')}</p>
              </div>
            </div>
          ) : (
            <div className="space-y-3">
              {visible.map((g) => (
                <ShareCard
                  key={keyOf(g.rootID, g.path)}
                  group={g}
                  localeTag={localeTag}
                  onManage={() => setTarget({ rootID: g.rootID, rootName: g.rootName, path: g.path, isDir: g.isDir })}
                  onChanged={load}
                  onError={() => setError(t('shares.deleteFailed'))}
                />
              ))}
            </div>
          )}
        </div>
      </div>

      {target && (
        <ShareDialog
          {...target}
          open
          onClose={() => setTarget(null)}
          onChanged={load}
        />
      )}
    </div>
  )
}

function ShareCard({
  group, localeTag, onManage, onChanged, onError,
}: {
  group:     ShareGroup
  localeTag: string
  onManage:  () => void
  onChanged: () => void
  onError:   () => void
}) {
  const { t } = useTranslation()
  const [busy, setBusy] = useState(false)
  const link = linkOf(group.pub)

  const deleteGroup = async () => {
    setBusy(true)
    try {
      if (group.aggregateID) await apiClient.shares.delete(group.aggregateID)
      if (group.pub) await apiClient.shares.delete(group.pub.id)
      onChanged()
    } catch { onError() } finally { setBusy(false) }
  }

  const chip = 'inline-flex items-center gap-1 rounded-full bg-muted px-2 py-0.5 text-xs text-muted-foreground'

  return (
    <div className="rounded-lg border border-border bg-card p-4 space-y-2">
      <div className="flex items-center gap-2">
        <Share2 className="h-4 w-4 text-muted-foreground" />
        <span className="font-medium truncate flex-1">{displayPath(group.rootName, group.path)}</span>
        <Button size="sm" variant="outline" onClick={onManage} disabled={busy}>{t('shares.manage')}</Button>
        <button
          type="button"
          disabled={busy}
          onClick={deleteGroup}
          className="rounded-sm p-1 text-muted-foreground hover:text-destructive"
          aria-label={t('shares.delete')}
          title={t('shares.delete')}
        >
          <Trash2 className="h-4 w-4" />
        </button>
      </div>

      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-sm">
        {group.users.length === 0
          ? <span className="text-muted-foreground">{t('shares.peopleNone')}</span>
          : group.users.map((u) => (
            <span key={u.id} className="inline-flex items-center gap-1">
              {u.can_write
                ? <FilePen className="h-3.5 w-3.5 text-muted-foreground" aria-label={t('shareDialog.roleEdit')} />
                : <Eye className="h-3.5 w-3.5 text-muted-foreground" aria-label={t('shareDialog.roleView')} />}
              {u.target_username}
            </span>
          ))}
      </div>

      {link && (
        <div className="flex flex-wrap items-center gap-1.5">
          <span className={chip}><Globe className="h-3 w-3" />{t('shares.chipPublicLink')}</span>
          {link.passwordProtected && <span className={chip}><Lock className="h-3 w-3" />{t('shares.chipPassword')}</span>}
          {link.expiresAt && (
            <span className={chip}>
              <Clock className="h-3 w-3" />
              {t('shares.chipExpires', { when: new Date(link.expiresAt).toLocaleDateString(localeTag) })}
            </span>
          )}
        </div>
      )}
    </div>
  )
}
