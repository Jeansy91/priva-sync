import { create } from 'zustand'
import { ApiClient, ApiRequestError, type Me, type RefreshResult } from '@privasync/api-client'
import { changeLanguage } from '@privasync/i18n'

const BASE_URL = import.meta.env.VITE_API_URL ?? ''

// Older versions persisted the access token under this localStorage key
// (zustand-persist, audit #33). The token now lives in memory only; the
// session survives a reload through the HttpOnly refresh cookie
// (bootstrapSession below). Entries left behind by an old version are removed
// on load, never read: the stored token is short-lived and stale anyway.
export const LEGACY_AUTH_STORAGE_KEY = 'privasync-auth'

export function purgeLegacyPersistedAuth(storage: Pick<Storage, 'removeItem'> | undefined = safeLocalStorage()): void {
  try {
    storage?.removeItem(LEGACY_AUTH_STORAGE_KEY)
  } catch { /* storage blocked: nothing to purge */ }
}

function safeLocalStorage(): Storage | undefined {
  try { return typeof localStorage === 'undefined' ? undefined : localStorage } catch { return undefined }
}

purgeLegacyPersistedAuth()

export const apiClient = new ApiClient(BASE_URL)

// On 401: try refreshing the token first (uses the HttpOnly refresh_token cookie).
// Only a 401 from /auth/refresh itself ends the session — a transport error or
// a 5xx is temporary and must not log the user out (ADR-0046).
apiClient.setRefreshFn(async (): Promise<RefreshResult> => {
  try {
    const { access_token } = await apiClient.auth.refresh()
    if (!access_token) return { status: 'unauthorized' }
    // Through the store, not just the client: the token is persisted and every
    // consumer of it (SSE, rehydration after a reload) sees the new one.
    useAuthStore.getState().setTokens(access_token)
    return { status: 'refreshed', accessToken: access_token }
  } catch (err) {
    if (err instanceof ApiRequestError && err.status === 401) return { status: 'unauthorized' }
    return { status: 'unavailable' }
  }
})

apiClient.setOnUnauthorized(() => {
  useAuthStore.getState().logout()
})

interface AuthState {
  user: Me | null
  accessToken: string | null
  isAuthenticated: boolean

  setTokens: (accessToken: string) => void
  setUser: (user: Me) => void
  logout: () => void
}

export const useAuthStore = create<AuthState>()((set) => ({
  user: null,
  // In memory only. Never add this to a persisted slice (audit #33).
  accessToken: null,
  isAuthenticated: false,

  setTokens: (accessToken) => {
    apiClient.setAccessToken(accessToken)
    set({ accessToken, isAuthenticated: true })
  },

  setUser: (user) => {
    // Sprache an die Server-Praeferenz angleichen, sobald /me beantwortet ist.
    // '' = never explicitly set -> keep the browser/OS detection from main.tsx.
    if (user.preferred_language !== '') {
      changeLanguage(user.preferred_language).catch(() => {})
    }
    set({ user })
  },

  logout: () => {
    apiClient.setAccessToken(null)
    set({ user: null, accessToken: null, isAuthenticated: false })
  },
}))

export type BootstrapResult = 'authenticated' | 'unauthenticated' | 'unavailable'

let pendingBootstrap: Promise<BootstrapResult> | null = null

/**
 * Restores the session after a page load: the access token is not persisted,
 * so trade the HttpOnly refresh cookie for a new one, then load /me. Single
 * flight (React StrictMode runs effects twice, and rotation retires the
 * cookie, ADR-0046). Does nothing when the store is already authenticated.
 *
 * 'unauthenticated' = the server rejected the cookie (or there is none), go
 * to the login page. 'unavailable' = transport error or 5xx; the session is
 * not judged, the cookie stays, and the caller shows the login page without
 * having logged anybody out server-side.
 */
export function bootstrapSession(): Promise<BootstrapResult> {
  if (useAuthStore.getState().isAuthenticated) return Promise.resolve('authenticated')
  pendingBootstrap ??= runBootstrap().finally(() => { pendingBootstrap = null })
  return pendingBootstrap
}

async function runBootstrap(): Promise<BootstrapResult> {
  let token: string
  try {
    const res = await apiClient.auth.refresh()
    if (!res.access_token) return 'unauthenticated'
    token = res.access_token
  } catch (err) {
    return err instanceof ApiRequestError && err.status === 401 ? 'unauthenticated' : 'unavailable'
  }

  // Validate before flagging the store as authenticated, so guarded routes
  // never render with a token the server would reject.
  apiClient.setAccessToken(token)
  try {
    const user = await apiClient.auth.me()
    useAuthStore.getState().setTokens(token)
    useAuthStore.getState().setUser(user)
    return 'authenticated'
  } catch (err) {
    apiClient.setAccessToken(null)
    return err instanceof ApiRequestError && err.status === 401 ? 'unauthenticated' : 'unavailable'
  }
}
