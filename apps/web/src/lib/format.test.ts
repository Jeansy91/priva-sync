import { describe, it, expect } from 'vitest'
import { formatBytes, formatPlaybackTime, localeTag } from './format'

describe('formatBytes', () => {
  it('picks the unit and trims a trailing zero', () => {
    expect(formatBytes(0)).toBe('0 B')
    expect(formatBytes(512)).toBe('512 B')
    expect(formatBytes(1023)).toBe('1023 B')
    expect(formatBytes(1024)).toBe('1 KB')
    expect(formatBytes(1536)).toBe('1.5 KB')
    expect(formatBytes(5 * 1024 ** 2)).toBe('5 MB')
    expect(formatBytes(3 * 1024 ** 3)).toBe('3 GB')
    expect(formatBytes(2.25 * 1024 ** 4)).toBe('2.3 TB')
  })

  it('keeps a unit for very large sizes', () => {
    expect(formatBytes(1024 ** 5)).toBe('1 PB')
    expect(formatBytes(2048 * 1024 ** 5)).toBe('2048 PB')
  })
})

describe('localeTag', () => {
  it('knows German and falls back to US English', () => {
    expect(localeTag('de')).toBe('de-DE')
    expect(localeTag('en')).toBe('en-US')
    expect(localeTag('fr')).toBe('en-US')
    expect(localeTag('de-AT')).toBe('en-US')
  })
})

describe('formatPlaybackTime', () => {
  it('renders minutes and padded seconds', () => {
    expect(formatPlaybackTime(5)).toBe('0:05')
    expect(formatPlaybackTime(65.9)).toBe('1:05')
    expect(formatPlaybackTime(3600)).toBe('60:00')
  })

  it('reads unknown or non-positive values as 0:00', () => {
    expect(formatPlaybackTime(0)).toBe('0:00')
    expect(formatPlaybackTime(-3)).toBe('0:00')
    expect(formatPlaybackTime(NaN)).toBe('0:00')
    expect(formatPlaybackTime(Infinity)).toBe('0:00')
  })
})
