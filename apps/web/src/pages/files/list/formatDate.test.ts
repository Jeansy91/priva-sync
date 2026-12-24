import { describe, it, expect } from 'vitest'
import { formatDate } from './formatDate'

describe('formatDate', () => {
  it('rendert ein gültiges ISO-Datum lokalisiert', () => {
    const out = formatDate('2026-04-01T10:30:00Z', 'de')
    expect(out).toMatch(/2026/)
    expect(out).not.toMatch(/Invalid/i)
  })

  it('gibt em-dash statt "Invalid Date" bei leerem String', () => {
    expect(formatDate('', 'de')).toBe('—')
  })

  it('gibt em-dash bei unparsbarem Datum', () => {
    expect(formatDate('not-a-date', 'de')).toBe('—')
  })
})
