import { describe, expect, it } from 'vitest'
import { formatTime } from './OrderBook'

describe('Order Book time column', () => {
  it('shows Eastern time, 12-hour, with AM/PM', () => {
    // 19:37:35 UTC in December is 2:37:35 PM EST.
    expect(formatTime('2026-12-02T19:37:35Z')).toBe('2:37:35 PM')
    // In summer the same UTC hour is an hour later (EDT).
    expect(formatTime('2026-07-01T19:37:35Z')).toBe('3:37:35 PM')
    expect(formatTime('2026-12-02T14:05:09Z')).toBe('9:05:09 AM')
  })

  it('leaves an unreadable time as it came', () => {
    expect(formatTime('not a time')).toBe('not a time')
  })
})
