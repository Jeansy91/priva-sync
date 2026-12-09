import type {
  CreateShareRequest, PublicShareInfo, PublicShareView, Share, ShareAccess, UpdateGrantRequest,
} from '../types'
import type { HttpClient } from './http'

export function makeSharesApi(http: HttpClient) {
  return {
    list: () =>
      http.request<Share[]>('GET', '/shares'),

    // get-or-create the share aggregate for a path and, for user-shares, upsert
    // the recipient's grant. Returns the share with grant_id / dual tokens.
    create: (rootID: string, body: CreateShareRequest) =>
      http.request<Share>('POST', `/sync-roots/${rootID}/shares`, { body }),

    // Owner-only in-place change of one recipient's grant (can_write, expiry).
    // Avoids the revoke+recreate dance that would tear down the recipient's
    // mount; the server broadcasts share_updated. See ADR-0015.
    updateGrant: (shareID: string, userID: string, body: UpdateGrantRequest) =>
      http.request<Share>('PATCH', `/shares/${shareID}/grants/${userID}`, { body }),

    // Owner removes one recipient from a share aggregate.
    removeGrant: (shareID: string, userID: string) =>
      http.request<void>('DELETE', `/shares/${shareID}/grants/${userID}`),

    // Effective access map for a path inside one of the caller's own roots:
    // recipients split into writers/readers, inherited from ancestor shares.
    access: (rootID: string, path: string) =>
      http.request<ShareAccess>('GET', `/sync-roots/${rootID}/access`, { query: { path } }),

    // Create or update THE public link of a path (exactly one live link per
    // path). `password` omitted = unchanged, null/"" = remove, string = set.
    // Switching can_write swaps the token (the URL changes); an expiry change
    // keeps it.
    upsertPublicLink: (
      rootID: string,
      body: { path: string; canWrite: boolean; expiresAt: string | null; password?: string | null },
    ) => {
      const payload: Record<string, unknown> = {
        path: body.path, can_write: body.canWrite, expires_at: body.expiresAt,
      }
      if (body.password !== undefined) payload.password = body.password
      return http.request<Share>('PUT', `/sync-roots/${rootID}/public-link`, { body: payload })
    },

    removePublicLink: (rootID: string, path: string) =>
      http.request<void>('DELETE', `/sync-roots/${rootID}/public-link`, { query: { path } }),

    // Anonymous: exchange the share password for a token-scoped HttpOnly
    // cookie (sent because http.request uses credentials: 'include').
    unlockPublic: (token: string, password: string) =>
      http.request<void>('POST', `/public/shares/${token}/unlock`, { body: { password } }),

    delete: (shareID: string) =>
      http.request<void>('DELETE', `/shares/${shareID}`),

    getPublic: (token: string) =>
      http.request<PublicShareInfo>('GET', `/public/shares/${token}`),

    publicEntries: (token: string, sub?: string) =>
      http.request<PublicShareView>(
        'GET',
        `/public/shares/${token}/entries`,
        sub ? { query: { sub } } : {},
      ),

    publicDownloadURL: (token: string, sub?: string): string => {
      const u = new URL(`${http.absoluteBase()}/api/v1/public/shares/${token}/download`)
      if (sub) u.searchParams.set('sub', sub)
      return u.toString()
    },
  }
}

export type SharesApi = ReturnType<typeof makeSharesApi>
