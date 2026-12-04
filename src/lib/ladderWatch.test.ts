import { describe, expect, it } from 'vitest'
import type { LadderSuggestion } from '@/api/tauri-client'
import {
  barsToPoints,
  cleanSymbol,
  knownExchange,
  ladderBuyOrder,
  lineFor,
  missedRules,
  plainError,
  planSuggestion,
  protectOrder,
  rangeWithLines,
  sharesOwned,
  stopWhy,
  suggestedLines,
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

/** NVDA as read live on 2026-12-04: stop $121.47, sell at the Oct 6 high. */
const nvda = (o: Partial<LadderSuggestion> = {}): LadderSuggestion => ({
  symbol: 'NVDA',
  price: 139.46,
  price_is_live: true,
  old_high: 239.24,
  old_high_date: '2026-10-06',
  fell_pct: 41.7,
  below_old_high_pct: 41.7,
  rise_to_old_high_pct: 71.5,
  back_above_20d_on: '2026-11-28',
  sell_at: 239.24,
  stop_price: 121.47,
  stop_pct: 12.9,
  stop_reason: '2× its usual daily move of 6.5%',
  fell_enough: true,
  room_left: true,
  turned_up: true,
  sizing: { shares: 4, cost: 557.84, gain_at_sell: 399.12, loss_at_stop: 71.96 },
  exchange: 'NASDAQ',
  price_at: '2026-12-04T14:23:05Z',
  ...o,
})

const held = [{ symbol: 'NVDA', exchange: 'NASDAQ', quantity: 7, average_price: 150 }]
const sellOrder = (o: Partial<WatchOrder>) => order({ symbol: 'NVDA', action: 'SELL', ...o })

describe('planSuggestion', () => {
  it('suggests both exits for owned shares with no stop and no sell', () => {
    expect(planSuggestion('NVDA', [], held, nvda())).toEqual({ kind: 'protect', shares: 7, stop: 121.47, sell: 239.24 })
  })

  it('suggests the stop alone for owned shares at or above the old high', () => {
    expect(planSuggestion('NVDA', [], held, nvda({ sell_at: null }))).toEqual({
      kind: 'protect',
      shares: 7,
      stop: 121.47,
      sell: null,
    })
  })

  it('suggests only the missing exit when one is already working', () => {
    const stop = sellOrder({ pricetype: 'SL-M', trigger_price: 130 })
    const sell = sellOrder({ price: 200 })
    expect(planSuggestion('NVDA', [stop], held, nvda())).toEqual({ kind: 'missing', stop: null, sell: 239.24 })
    expect(planSuggestion('NVDA', [sell], held, nvda())).toEqual({ kind: 'missing', stop: 121.47, sell: null })
  })

  it('suggests nothing when both exits are working, or a stop is working at the old high', () => {
    const stop = sellOrder({ pricetype: 'SL-M', trigger_price: 130 })
    const sell = sellOrder({ price: 200 })
    expect(planSuggestion('NVDA', [stop, sell], held, nvda()).kind).toBe('none')
    expect(planSuggestion('NVDA', [stop], held, nvda({ sell_at: null })).kind).toBe('none')
  })

  it('ignores finished orders', () => {
    const done = sellOrder({ pricetype: 'SL-M', trigger_price: 130, order_status: 'cancelled' })
    expect(planSuggestion('NVDA', [done], held, nvda()).kind).toBe('protect')
  })

  it('suggests a ladder buy for a stock not owned, sized by the budget', () => {
    expect(planSuggestion('NVDA', [], [], nvda())).toEqual({
      kind: 'ladder-buy',
      price: 139.46,
      shares: 4,
      stop: 121.47,
      sell: 239.24,
    })
    expect(planSuggestion('NVDA', [], [], nvda({ sizing: null }))).toMatchObject({ kind: 'ladder-buy', shares: 0 })
  })

  it('suggests no ladder buy when a buy is working or there is no climb left', () => {
    expect(planSuggestion('NVDA', [order({ symbol: 'NVDA', price: 135 })], [], nvda())).toEqual({
      kind: 'none',
      why: 'You already have a buy order working on NVDA.',
    })
    expect(planSuggestion('NVDA', [], [], nvda({ sell_at: null }))).toEqual({
      kind: 'none',
      why: "NVDA is at or above its 6-month high of $239.24, so there's no climb back to ride.",
    })
  })
})

describe('suggestedLines', () => {
  it('draws the suggested prices, marked as suggestions', () => {
    expect(suggestedLines({ kind: 'ladder-buy', price: 139.46, shares: 4, stop: 121.47, sell: 239.24 })).toEqual([
      { kind: 'sell', price: 239.24, label: 'Suggested sell', suggested: true },
      { kind: 'buy', price: 139.46, label: 'Suggested buy', suggested: true },
      { kind: 'stop', price: 121.47, label: 'Suggested stop', suggested: true },
    ])
    expect(suggestedLines({ kind: 'missing', stop: null, sell: 239.24 })).toEqual([
      { kind: 'sell', price: 239.24, label: 'Suggested sell', suggested: true },
    ])
    expect(suggestedLines({ kind: 'none', why: '' })).toEqual([])
  })
})

describe('protectOrder', () => {
  it('sells the shares at the old high with the stop riding along, until cancelled', () => {
    const plan = { kind: 'protect' as const, shares: 7, stop: 121.47, sell: 239.24 }
    expect(protectOrder('nvda', 'NASDAQ', plan, nvda())).toMatchObject({
      symbol: 'NVDA',
      exchange: 'NASDAQ',
      side: 'SELL',
      quantity: 7,
      orderType: 'LIMIT',
      price: 239.24,
      stopLoss: 121.47,
      validity: 'GTC',
      source: 'ladder-watch',
      rationale:
        'Sells at $239.24, its 6-month high from Oct 6, or at the $121.47 stop if it falls first. The stop is 12.9% below the latest trade: 2× its usual daily move of 6.5%.',
    })
  })

  it('is a stop order alone when there is no sell', () => {
    const order = protectOrder('NVDA', 'NASDAQ', { kind: 'protect', shares: 7, stop: 121.47, sell: null }, nvda())
    expect(order).toMatchObject({ side: 'SELL', orderType: 'SL-M', price: 0, triggerPrice: 121.47, quantity: 7 })
    expect(order.stopLoss).toBeUndefined()
  })
})

describe('ladderBuyOrder', () => {
  it('buys at the price with the old-high sell and the stop attached', () => {
    const plan = { kind: 'ladder-buy' as const, price: 139.46, shares: 4, stop: 121.47, sell: 239.24 }
    expect(ladderBuyOrder('NVDA', 'NASDAQ', plan, nvda())).toMatchObject({
      side: 'BUY',
      quantity: 4,
      orderType: 'LIMIT',
      price: 139.46,
      stopLoss: 121.47,
      takeProfit: 239.24,
      validity: 'GTC',
      source: 'ladder-watch',
    })
  })
})

describe('suggestion wording', () => {
  it('says what the stop is set from and why', () => {
    expect(stopWhy(nvda({ price_is_live: false }))).toBe(
      'The stop is 12.9% below the last close: 2× its usual daily move of 6.5%.'
    )
    // The no-swing reason already says how far below it is.
    const reason = "3.0% below today's price, the lowest allowed, because its usual daily move couldn't be read"
    expect(stopWhy(nvda({ stop_reason: reason, stop_pct: 3 }))).toBe(`The stop is ${reason}.`)
  })

  it('lists the ladder rules a stock misses', () => {
    expect(missedRules(nvda())).toEqual([])
    expect(missedRules(nvda({ fell_enough: false, fell_pct: 9.2, room_left: false, below_old_high_pct: 6.1 }))).toEqual([
      'it fell 9.2% from its high, not 15%',
      "it's 6.1% below its high, less than 10%",
    ])
  })

  it("drops the backend's error prefixes", () => {
    expect(plainError(new Error('Internal error: Provider error: API error: No recent prices for X.'))).toBe(
      'No recent prices for X.'
    )
    expect(plainError(new Error('Validation error: Type a stock symbol.'))).toBe('Type a stock symbol.')
    expect(plainError('offline')).toBe('offline')
  })
})

describe('shares and symbols', () => {
  it('counts long shares and finds the exchange from positions or orders', () => {
    expect(sharesOwned('nvda', [...held, { symbol: 'NVDA', quantity: 3, average_price: 140 }])).toBe(10)
    expect(sharesOwned('NVDA', [{ symbol: 'NVDA', quantity: -2, average_price: 140 }])).toBe(0)
    expect(knownExchange('NVDA', [], held)).toBe('NASDAQ')
    expect(knownExchange('CMI', [order({ exchange: 'NYSE' })], [])).toBe('NYSE')
    expect(knownExchange('AAPL', [], [])).toBeNull()
  })

  it('cleans a typed symbol, or turns it down', () => {
    expect(cleanSymbol(' brk.b ')).toBe('BRK.B')
    expect(cleanSymbol('msft')).toBe('MSFT')
    expect(cleanSymbol('12$')).toBeNull()
    expect(cleanSymbol('')).toBeNull()
  })
})
