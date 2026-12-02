import type { PathShareInfo } from '@privasync/api-client'

// Human label for a share location. A root share has path "/", which is
// meaningless on its own — fall back to the sync-root name.
export const displayPath = (rootName: string, path: string) =>
  `${rootName}${path === '/' ? '' : path}`

// Last path segment (or the root name for "/").
export const baseName = (rootName: string, path: string) =>
  path === '/' ? rootName : path.split('/').filter(Boolean).pop() ?? rootName

// `YYYY-MM-DDTHH:mm` local shape the DateTimePicker round-trips.
export function isoToLocalInput(iso: string): string {
  const d = new Date(iso)
  const pad = (n: number) => String(n).padStart(2, '0')
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`
}

export interface LinkState {
  token:     string
  canWrite:  boolean
  expiresAt: string | null
  passwordProtected: boolean
}

// Derive the single live link from a path's public entry. Legacy data may
// carry both tokens; the write link wins (the next PUT normalizes).
export function linkOf(pub: PathShareInfo | null | undefined): LinkState | null {
  if (!pub) return null
  const canWrite = !!pub.write_token
  const token = pub.write_token || pub.read_token
  if (!token) return null
  const expiresAt = (canWrite ? pub.write_expires_at : pub.read_expires_at) ?? pub.expires_at ?? null
  return { token, canWrite, expiresAt, passwordProtected: !!pub.password_protected }
}

export const linkURL = (token: string) => `${window.location.origin}/s/${token}`

// 12 random chars from an unambiguous alphabet (crypto-strength).
export function generatePassword(len = 12): string {
  const alphabet = 'abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789'
  const buf = new Uint32Array(len)
  crypto.getRandomValues(buf)
  return Array.from(buf, (n) => alphabet[n % alphabet.length]).join('')
}
