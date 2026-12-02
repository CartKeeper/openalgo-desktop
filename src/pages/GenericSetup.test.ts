import { describe, expect, it } from 'vitest'
import { type EquiblesUsage, formatEquiblesUsage } from './GenericSetup'

const base: EquiblesUsage = {
  configured: true,
  day: '2026-12-02',
  requests: 0,
  remaining: null,
  daily_limit: null,
  reset_at: null,
  exhausted: false,
  fallbacks: 0,
  cache_hits: 0,
}

describe('formatEquiblesUsage', () => {
  it('says nothing was sent yet, with the reset at the next UTC midnight in Eastern time', () => {
    expect(formatEquiblesUsage(base)).toBe('No requests yet today · resets 7:00 PM ET')
  })

  it('counts the whole account, names what this app sent, and what the cache saved', () => {
    expect(
      formatEquiblesUsage({
        ...base,
        requests: 30,
        remaining: 63,
        daily_limit: 100,
        reset_at: '2026-12-03T00:00:00Z',
        cache_hits: 4,
      })
    ).toBe('37 of 100 used today (30 by this app) · resets 7:00 PM ET · 4 from cache')
  })

  it('says FMP answers until the reset once the day is used up', () => {
    expect(
      formatEquiblesUsage({
        ...base,
        requests: 88,
        remaining: 0,
        daily_limit: 100,
        reset_at: '2026-12-03T00:00:00Z',
        exhausted: true,
        fallbacks: 12,
      })
    ).toBe("Today's 100 requests are used up · FMP answers until 7:00 PM ET · 12 served by FMP")
  })

  it('follows daylight saving: a summer reset is 8:00 PM ET', () => {
    expect(formatEquiblesUsage({ ...base, day: '2026-07-01' })).toBe(
      'No requests yet today · resets 8:00 PM ET'
    )
  })
})
