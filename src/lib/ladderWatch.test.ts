import { describe, expect, it } from 'vitest'
import {
  barsToPoints,
  lineFor,
  rangeWithLines,
  type WatchOrder,
  watchLines,
  watchSymbols,
} from './ladderWatch'

const order = (o: Partial<WatchOrder>): WatchOrder => ({
  symbol: 'CMI',
  action: 'BUY',
  pricetype: 'LIMIT',
  price: 0,
  trigger_price: 0,
  order_status: 'open',
  ...o,
})

// The CMI ladder bracket and the NVDA limit buy, as the order book shows them.
const book: WatchOrder[] = [
  order({ symbol: 'CMI', action: 'BUY', price: 450.69 }),
  order({ symbol: 'CMI', action: 'SELL', price: 727.59, order_status: 'held' }),
  order({ symbol: 'CMI', action: 'SELL', pricetype: 'SL-M', trigger_price: 420.94, order_status: 'held' }),
  order({ symbol: 'NVDA', action: 'BUY', price: 150.5 }),
  order({ symbol: 'PFE', action: 'SELL', pricetype: 'TRAILING_STOP', trigger_price: 27.5, order_status: 'complete' }),
]

describe('watchSymbols', () => {
  it('lists stocks with working orders first, then the watchlist, each once', () => {
    expect(watchSymbols(book, ['aapl', 'NVDA', 'MSFT'])).toEqual(['CMI', 'NVDA', 'AAPL', 'MSFT'])
  })

  it('leaves out stocks whose orders are done', () => {
    expect(watchSymbols(book, [])).not.toContain('PFE')
  })
})

describe('lineFor', () => {
  it('draws a buy at its limit, a sell at its limit and a stop at its trigger', () => {
    expect(lineFor(book[0])).toEqual({ kind: 'buy', price: 450.69, label: 'Buy' })
    expect(lineFor(book[1])).toEqual({ kind: 'sell', price: 727.59, label: 'Sell' })
    expect(lineFor(book[2])).toEqual({ kind: 'stop', price: 420.94, label: 'Stop' })
  })

  it('draws a trailing stop at its current stop, and a stop buy at its trigger', () => {
    expect(lineFor(order({ action: 'SELL', pricetype: 'TRAILING_STOP', trigger_price: 61.2 }))?.price).toBe(61.2)
    expect(lineFor(order({ action: 'BUY', pricetype: 'SL-M', trigger_price: 160 }))).toEqual({
      kind: 'buy',
      price: 160,
      label: 'Buy',
    })
  })

  it('draws nothing for a market order', () => {
    expect(lineFor(order({ pricetype: 'MARKET', price: 0 }))).toBeNull()
  })
})

describe('watchLines', () => {
  it("gives CMI's bracket its sell, buy and stop, highest first", () => {
    expect(watchLines('cmi', book, []).map((l) => [l.label, l.price])).toEqual([
      ['Sell', 727.59],
      ['Buy', 450.69],
      ['Stop', 420.94],
    ])
  })

  it('adds what was paid for a held stock, averaged across its positions', () => {
    const lines = watchLines('NVDA', book, [
      { symbol: 'NVDA', quantity: 4, average_price: 140 },
      { symbol: 'NVDA', quantity: 2, average_price: 152 },
      { symbol: 'AMD', quantity: 1, average_price: 400 },
    ])
    expect(lines.map((l) => [l.label, l.price])).toEqual([
      ['Buy', 150.5],
      ['Paid', 144],
    ])
  })

  it('has no lines for a watchlist stock with no orders and no shares', () => {
    expect(watchLines('MSFT', book, [])).toEqual([])
  })
})

describe('barsToPoints', () => {
  it('turns UTC bars into Eastern-time closes, oldest first, skipping bad rows', () => {
    const points = barsToPoints([
      ['2026-12-02 19:35:00', 0, 0, 0, 453.3, 0],
      ['2026-12-02 19:30:00', 0, 0, 0, 452.1, 0],
      ['bad', 0, 0, 0, 1, 0],
      ['2026-12-02 19:40:00', 0, 0, 0, 0, 0],
    ])
    expect(points.map((p) => p.value)).toEqual([452.1, 453.3])
    // 19:30 UTC in December reads as 2:30 PM on the Eastern axis.
    expect(new Date(points[0].time * 1000).toISOString()).toBe('2026-12-02T14:30:00.000Z')
  })
})

describe('rangeWithLines', () => {
  it('stretches the price range to show every line', () => {
    const lines = watchLines('CMI', book, [])
    expect(rangeWithLines(440, 460, lines)).toEqual({ minValue: 420.94, maxValue: 727.59 })
  })
})
