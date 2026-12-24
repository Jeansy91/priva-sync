import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { cleanup, render, screen, waitFor } from '@testing-library/react'

/**
 * Routing guard after a reload (audit #33): no token in memory, so the guard
 * restores the session from the refresh cookie before it redirects.
 */

const ME = { id: 'u1', username: 'alice', role: 'user', preferred_language: '' }
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status })

describe('RequireAuth — Session-Wiederherstellung beim Laden', () => {
  let fetchSpy: ReturnType<typeof vi.spyOn>

  beforeEach(() => {
    vi.resetModules()
    localStorage.clear()
    window.history.pushState({}, '', '/files')
    fetchSpy = vi.spyOn(globalThis, 'fetch')
    // jsdom has no EventSource; the shell opens the SSE stream once logged in.
    class FakeEventSource {
      static OPEN = 1
      static CLOSED = 2
      readyState = 0
      addEventListener() {}
      removeEventListener() {}
      close() {}
    }
    vi.stubGlobal('EventSource', FakeEventSource)
  })
  afterEach(() => {
    // Before the stubs go: the app is still loading its page and would open
    // the event stream without a fake EventSource.
    cleanup()
    fetchSpy.mockRestore()
    vi.unstubAllGlobals()
  })

  it('leitet ohne gültiges Cookie genau einmal auf /login um, ohne Schleife', async () => {
    fetchSpy.mockImplementation(async (url: unknown) => {
      const path = new URL(String(url)).pathname
      if (path.endsWith('/setup/status')) return json({ needs_setup: false })
      return json({ error: 'unauthorized' }, 401)
    })
    const { default: App } = await import('../App')

    render(<App />)

    await waitFor(() => expect(window.location.pathname).toBe('/login'))
    const refreshes = fetchSpy.mock.calls.filter((c: unknown[]) => String(c[0]).endsWith('/auth/refresh'))
    expect(refreshes).toHaveLength(1)
    // No protected request went out without a token.
    expect(fetchSpy.mock.calls.some((c: unknown[]) => String(c[0]).includes('/sync-roots'))).toBe(false)
  })

  it('bleibt mit gültigem Cookie auf der Seite (kein Redirect auf /login)', async () => {
    fetchSpy.mockImplementation(async (url: unknown) => {
      const path = new URL(String(url)).pathname
      if (path.endsWith('/auth/refresh')) return json({ access_token: 'fresh', expires_in: 900 })
      if (path.endsWith('/auth/me')) return json(ME)
      return json({ error: 'not-mocked' }, 404)
    })
    const { default: App } = await import('../App')
    const { useAuthStore } = await import('../store/auth')

    render(<App />)

    await waitFor(() => expect(useAuthStore.getState().isAuthenticated).toBe(true))
    expect(window.location.pathname).toBe('/files')
    expect(screen.queryByText(/login/i)).toBeNull()
  })
})
