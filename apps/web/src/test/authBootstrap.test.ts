import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'

/**
 * The access token lives in memory only (audit #33). A reload therefore starts
 * without one and must restore the session from the HttpOnly refresh cookie
 * before any protected request runs.
 */

const ME = { id: 'u1', username: 'alice', role: 'user', preferred_language: '' }

function json(body: unknown, status = 200) {
  return new Response(JSON.stringify(body), { status })
}

const pathOf = (url: unknown) => new URL(String(url)).pathname

describe('Auth-Store — Token nur im Speicher', () => {
  let fetchSpy: ReturnType<typeof vi.spyOn>

  beforeEach(() => {
    vi.resetModules()
    localStorage.clear()
    fetchSpy = vi.spyOn(globalThis, 'fetch')
  })
  afterEach(() => { fetchSpy.mockRestore() })

  it('schreibt das Access-Token nie in localStorage', async () => {
    const { useAuthStore } = await import('../store/auth')
    useAuthStore.getState().setTokens('secret-token')
    useAuthStore.getState().setUser(ME as never)

    expect(useAuthStore.getState().accessToken).toBe('secret-token')
    expect(localStorage.length).toBe(0)
  })

  it('entfernt einen alten persistierten Eintrag mit Token beim Start', async () => {
    localStorage.setItem('privasync-auth', JSON.stringify({ state: { accessToken: 'old' }, version: 0 }))
    localStorage.setItem('other-key', 'keep')

    const { useAuthStore } = await import('../store/auth')

    expect(localStorage.getItem('privasync-auth')).toBeNull()
    expect(localStorage.getItem('other-key')).toBe('keep')
    // The old token is dropped, not migrated into memory.
    expect(useAuthStore.getState().accessToken).toBeNull()
    expect(useAuthStore.getState().isAuthenticated).toBe(false)
  })

  it('purgeLegacyPersistedAuth verträgt gesperrten Speicher', async () => {
    const { purgeLegacyPersistedAuth } = await import('../store/auth')
    expect(() => purgeLegacyPersistedAuth({ removeItem: () => { throw new Error('blocked') } })).not.toThrow()
    expect(() => purgeLegacyPersistedAuth(undefined)).not.toThrow()
  })
})

describe('Auth-Store — Refresh beim Laden (bootstrapSession)', () => {
  let fetchSpy: ReturnType<typeof vi.spyOn>

  beforeEach(() => {
    vi.resetModules()
    localStorage.clear()
    fetchSpy = vi.spyOn(globalThis, 'fetch')
  })
  afterEach(() => { fetchSpy.mockRestore() })

  const calls = () => fetchSpy.mock.calls.map((c: unknown[]) => pathOf(c[0]))

  const okBackend = async (url: unknown) =>
    pathOf(url).endsWith('/auth/refresh')
      ? json({ access_token: 'fresh', expires_in: 900 })
      : json(ME)

  it('holt per Cookie ein neues Token, lädt /me und meldet an', async () => {
    fetchSpy.mockImplementation(okBackend)
    const { bootstrapSession, useAuthStore } = await import('../store/auth')

    await expect(bootstrapSession()).resolves.toBe('authenticated')

    const s = useAuthStore.getState()
    expect(s.isAuthenticated).toBe(true)
    expect(s.accessToken).toBe('fresh')
    expect(s.user?.username).toBe('alice')
    // /me ran with the fresh token, after the refresh.
    expect(calls()).toEqual(['/api/v1/auth/refresh', '/api/v1/auth/me'])
    const meInit = fetchSpy.mock.calls[1][1] as RequestInit
    expect((meInit.headers as Record<string, string>).Authorization).toBe('Bearer fresh')
    expect(localStorage.length).toBe(0)
  })

  it('führt parallele Aufrufe (StrictMode) zu einem einzigen Refresh zusammen', async () => {
    fetchSpy.mockImplementation(okBackend)
    const { bootstrapSession } = await import('../store/auth')

    const [a, b] = await Promise.all([bootstrapSession(), bootstrapSession()])

    expect([a, b]).toEqual(['authenticated', 'authenticated'])
    expect(calls().filter((p: string) => p.endsWith('/auth/refresh'))).toHaveLength(1)
  })

  it('macht nichts, wenn schon angemeldet (kein Refresh nach frischem Login)', async () => {
    const { bootstrapSession, useAuthStore } = await import('../store/auth')
    useAuthStore.getState().setTokens('tok')

    await expect(bootstrapSession()).resolves.toBe('authenticated')
    expect(fetchSpy).not.toHaveBeenCalled()
  })

  it('401 auf /auth/refresh: unauthenticated, kein weiterer Request, kein Token', async () => {
    fetchSpy.mockResolvedValue(json({ error: 'unauthorized' }, 401))
    const { bootstrapSession, useAuthStore } = await import('../store/auth')

    await expect(bootstrapSession()).resolves.toBe('unauthenticated')

    expect(calls()).toEqual(['/api/v1/auth/refresh'])
    expect(useAuthStore.getState().isAuthenticated).toBe(false)
    expect(useAuthStore.getState().accessToken).toBeNull()
  })

  it('5xx oder Netzwerkfehler: unavailable, nicht angemeldet, erneuter Versuch möglich', async () => {
    fetchSpy.mockResolvedValueOnce(json({ error: 'internal' }, 500))
    const { bootstrapSession, useAuthStore } = await import('../store/auth')
    await expect(bootstrapSession()).resolves.toBe('unavailable')

    fetchSpy.mockRejectedValueOnce(new TypeError('Failed to fetch'))
    await expect(bootstrapSession()).resolves.toBe('unavailable')
    expect(useAuthStore.getState().isAuthenticated).toBe(false)

    // The server is back: a later attempt (new mount) is not blocked.
    fetchSpy.mockImplementation(okBackend)
    await expect(bootstrapSession()).resolves.toBe('authenticated')
  })

  it('/me scheitert nach dem Refresh: Store bleibt abgemeldet', async () => {
    fetchSpy.mockImplementation(async (url: unknown) =>
      pathOf(url).endsWith('/auth/refresh')
        ? json({ access_token: 'fresh', expires_in: 900 })
        : json({ error: 'internal' }, 500))
    const { bootstrapSession, useAuthStore } = await import('../store/auth')

    await expect(bootstrapSession()).resolves.toBe('unavailable')

    expect(useAuthStore.getState().isAuthenticated).toBe(false)
    expect(useAuthStore.getState().accessToken).toBeNull()
  })
})
