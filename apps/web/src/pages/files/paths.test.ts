import { describe, it, expect } from 'vitest'
import { isAncestorOrEqual, parentPath, pathSegments, rebasePath, toFilesUrl, toMountUrl } from './paths'

describe('path helpers', () => {
  it('splits, compares and rebases paths', () => {
    expect(pathSegments('/')).toEqual([])
    expect(pathSegments('/a/b')).toEqual([{ label: 'a', path: '/a' }, { label: 'b', path: '/a/b' }])
    expect(isAncestorOrEqual('/a', '/a')).toBe(true)
    expect(isAncestorOrEqual('/a', '/a/b')).toBe(true)
    expect(isAncestorOrEqual('/', '/a')).toBe(true)
    expect(isAncestorOrEqual('/a', '/ab')).toBe(false)
    expect(parentPath('/a/b')).toBe('/a')
    expect(parentPath('/a')).toBe('/')
    expect(rebasePath('/a', '/a', '/z')).toBe('/z')
    expect(rebasePath('/a/b', '/a', '/z')).toBe('/z/b')
    expect(rebasePath('/ab', '/a', '/z')).toBe('/ab')
  })

  it('builds encoded files and mount URLs', () => {
    expect(toFilesUrl('My Root')).toBe('/files/My%20Root')
    expect(toFilesUrl('r', '/a b/#c')).toBe('/files/r/a%20b/%23c')
    expect(toMountUrl('s-1')).toBe('/files/_m/s-1')
    expect(toMountUrl('s-1', '/a b/c')).toBe('/files/_m/s-1/a%20b/c')
  })
})
