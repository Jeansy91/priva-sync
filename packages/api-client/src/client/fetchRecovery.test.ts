import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { ApiClient } from '../client'
import { HttpClient } from './http'

/**
 * Calls outside the JSON pipeline (blobs, uploads, text saves) recover from a
 * 401 the same way `request` does (ADR-0046).
 */
describe('401 recovery of direct fetch calls', () => {
  let fetchSpy: ReturnType<typeof vi.spyOn>

  beforeEach(() => {
    fetchSpy = vi.spyOn(globalThis, 'fetch').mockImplementation(
      async (_url: unknown, init?: RequestInit) => {
        const headers = init?.headers as Record<string, string>
        return headers['Authorization'] === 'Bearer new'
          ? new Response('{"server_version":2}', { status: 200 })
          : new Response('{"error":"unauthorized"}', { status: 401 })
      },
    )
  })
  afterEach(() => { fetchSpy.mockRestore() })

  const refresh = () => vi.fn(async () => ({ status: 'refreshed', accessToken: 'new' }) as const)

  const file = new Blob(['x'])
  const calls: [string, (c: ApiClient) => Promise<unknown>][] = [
    ['files.downloadSyncRoot',     (c) => c.files.downloadSyncRoot('r')],
    ['files.upload',               (c) => c.files.upload('r', '/a', file)],
    ['files.download',             (c) => c.files.download('r', '/a', { range: 'bytes=0-1' })],
    ['files.saveText',             (c) => c.files.saveText('r', '/a', 'text', { ifMatch: 1 })],
    ['files.thumbnail',            (c) => c.files.thumbnail('r', '/a')],
    ['files.conflictFile',         (c) => c.files.conflictFile('c')],
    ['sharedMounts.thumbnail',     (c) => c.sharedMounts.thumbnail('s', '/a')],
    ['sharedMounts.download',      (c) => c.sharedMounts.download('s', '/a')],
    ['sharedMounts.conflictFile',  (c) => c.sharedMounts.conflictFile('s', 'c')],
    ['sharedMounts.upload',        (c) => c.sharedMounts.upload('s', '/a', file)],
    ['sharedMounts.saveText',      (c) => c.sharedMounts.saveText('s', '/a', 'text')],
    ['auth.uploadAvatar',          (c) => c.auth.uploadAvatar(file)],
    ['auth.fetchAvatar',           (c) => c.auth.fetchAvatar('u')],
  ]

  it.each(calls)('%s refreshes and repeats the same request once', async (_name, call) => {
    const client = new ApiClient('http://localhost')
    client.setAccessToken('old')
    const refreshFn = refresh()
    client.setRefreshFn(refreshFn)

    await call(client)

    expect(refreshFn).toHaveBeenCalledTimes(1)
    expect(fetchSpy).toHaveBeenCalledTimes(2)
    const [first, second] = fetchSpy.mock.calls as [string, RequestInit][]
    expect(second[0]).toBe(first[0])
    expect(second[1].method).toBe(first[1].method)
    expect(second[1].body).toBe(first[1].body)
    expect(second[1].credentials).toBe('include')
    expect(second[1].headers).toEqual({ ...first[1].headers, Authorization: 'Bearer new' })
  })

  it('shares one refresh with parallel JSON requests', async () => {
    const http = new HttpClient('http://localhost')
    http.setAccessToken('old')
    const refreshFn = refresh()
    http.setRefreshFn(refreshFn)

    const [a, b] = await Promise.all([
      http.fetch('http://localhost/a'),
      http.fetch('http://localhost/b'),
      http.request('GET', '/c'),
    ])

    expect(refreshFn).toHaveBeenCalledTimes(1)
    expect([a.status, b.status]).toEqual([200, 200])
  })

  it('retries only once when the new token is rejected too', async () => {
    fetchSpy.mockImplementation(async () => new Response('', { status: 401 }))
    const http = new HttpClient('http://localhost')
    http.setAccessToken('old')
    const refreshFn = refresh()
    http.setRefreshFn(refreshFn)

    const res = await http.fetch('http://localhost/a')

    expect(res.status).toBe(401)
    expect(fetchSpy).toHaveBeenCalledTimes(2)
    expect(refreshFn).toHaveBeenCalledTimes(1)
  })

  it('ends the session and keeps the 401 when the refresh is rejected', async () => {
    const http = new HttpClient('http://localhost')
    http.setAccessToken('old')
    http.setRefreshFn(async () => ({ status: 'unauthorized' }))
    const onUnauthorized = vi.fn()
    http.setOnUnauthorized(onUnauthorized)

    const res = await http.fetch('http://localhost/a')

    expect(res.status).toBe(401)
    expect(fetchSpy).toHaveBeenCalledTimes(1)
    expect(onUnauthorized).toHaveBeenCalledTimes(1)
  })

  it('does not replay a stream body, but still refreshes', async () => {
    const http = new HttpClient('http://localhost')
    http.setAccessToken('old')
    const refreshFn = refresh()
    http.setRefreshFn(refreshFn)

    const res = await http.fetch('http://localhost/a', { method: 'PUT', body: new ReadableStream() })

    expect(res.status).toBe(401)
    expect(fetchSpy).toHaveBeenCalledTimes(1)
    expect(refreshFn).toHaveBeenCalledTimes(1)
    expect(http.accessToken).toBe('new')
  })
})
