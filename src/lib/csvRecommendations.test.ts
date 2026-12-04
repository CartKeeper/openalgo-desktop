import { describe, expect, it } from 'vitest'
import type { OrderRecommendation } from '@/types/actionQueue'
import { formatRecommendationsAsCsv } from './csvRecommendations'

function item(overrides: Partial<OrderRecommendation> = {}): OrderRecommendation {
  return {
    id: 'a',
    symbol: 'AAPL',
    exchange: 'NASDAQ',
    side: 'BUY',
    quantity: 10,
    orderType: 'MARKET',
    product: 'CNC',
    price: 180,
    rationale: 'Strong Q2 earnings',
    source: 'copilot',
    ...overrides,
  }
}

const HEADER = 'symbol,exchange,side,quantity,price,stop,sell,rationale'

describe('formatRecommendationsAsCsv', () => {
  it('renders header + one row per item with \\r\\n separators', () => {
    const csv = formatRecommendationsAsCsv([
      item({ symbol: 'AAPL', price: 180 }),
      item({ symbol: 'TSLA', side: 'SELL', quantity: 5, price: 240, rationale: 'Reducing risk' }),
    ])
    expect(csv).toBe(
      `${HEADER}\r\nAAPL,NASDAQ,BUY,10,180.00,,,Strong Q2 earnings\r\nTSLA,NASDAQ,SELL,5,240.00,,,Reducing risk\r\n`
    )
  })

  it('returns header alone when items is empty', () => {
    const csv = formatRecommendationsAsCsv([])
    expect(csv).toBe(`${HEADER}\r\n`)
  })

  it('formats integer prices to two decimals', () => {
    const csv = formatRecommendationsAsCsv([item({ price: 180 })])
    expect(csv).toContain(',180.00,')
  })

  it('formats fractional prices to two decimals', () => {
    const csv = formatRecommendationsAsCsv([item({ price: 180.5 })])
    expect(csv).toContain(',180.50,')
  })

  it('renders empty rationale as an empty field (not empty quotes)', () => {
    const csv = formatRecommendationsAsCsv([item({ rationale: '' })])
    expect(csv.endsWith(',\r\n')).toBe(true)
    expect(csv).not.toContain(',""\r\n')
  })

  it('quotes and escapes rationale containing a comma', () => {
    const csv = formatRecommendationsAsCsv([item({ rationale: 'hedge, short term' })])
    expect(csv).toContain(',"hedge, short term"\r\n')
  })

  it('quotes and doubles embedded quotes in rationale', () => {
    const csv = formatRecommendationsAsCsv([item({ rationale: 'She said "hi".' })])
    expect(csv).toContain(',"She said ""hi""."\r\n')
  })

  it('quotes rationale containing a newline', () => {
    const csv = formatRecommendationsAsCsv([item({ rationale: 'line one\nline two' })])
    expect(csv).toContain(',"line one\nline two"\r\n')
  })

  it("puts a buy's attached stop in the stop column", () => {
    const csv = formatRecommendationsAsCsv([
      item({ symbol: 'NVDA', orderType: 'LIMIT', quantity: 6, price: 150.5, stopLoss: 145, rationale: 'Starter buy' }),
    ])
    expect(csv).toBe(`${HEADER}\r\nNVDA,NASDAQ,BUY,6,150.50,145.00,,Starter buy\r\n`)
  })

  it("puts a stop order's trigger in the stop column and leaves trailing stops empty", () => {
    const csv = formatRecommendationsAsCsv([
      item({ symbol: 'KO', side: 'SELL', orderType: 'SL-M', price: 0, triggerPrice: 58.25, rationale: 'Protect' }),
      item({ symbol: 'BAC', side: 'SELL', orderType: 'TRAILING_STOP', price: 0, trailPercent: 4, rationale: 'Trail' }),
    ])
    expect(csv).toContain('KO,NASDAQ,SELL,10,0.00,58.25,,Protect\r\n')
    expect(csv).toContain('BAC,NASDAQ,SELL,10,0.00,,,Trail\r\n')
  })

  it('leaves the stop column empty for a stop added but not yet priced', () => {
    const csv = formatRecommendationsAsCsv([item({ orderType: 'LIMIT', stopLoss: 0 })])
    expect(csv).toContain(',180.00,,,Strong Q2 earnings\r\n')
  })

  it("puts a ladder buy's sell price in the sell column, after its stop", () => {
    const csv = formatRecommendationsAsCsv([
      item({
        symbol: 'CMI',
        exchange: 'NYSE',
        orderType: 'LIMIT',
        quantity: 1,
        price: 450.69,
        stopLoss: 420.94,
        takeProfit: 727.59,
        rationale: 'Ladder buy',
      }),
    ])
    expect(csv).toBe(`${HEADER}\r\nCMI,NYSE,BUY,1,450.69,420.94,727.59,Ladder buy\r\n`)
  })

  it('fills the sell column for a sell without a stop, and leaves it empty while unpriced', () => {
    const csv = formatRecommendationsAsCsv([
      item({ symbol: 'CMI', orderType: 'LIMIT', price: 450.69, takeProfit: 727.59, rationale: 'Sell only' }),
      item({ symbol: 'AMD', orderType: 'LIMIT', price: 120, takeProfit: 0, rationale: 'Unpriced' }),
    ])
    expect(csv).toContain('CMI,NASDAQ,BUY,10,450.69,,727.59,Sell only\r\n')
    expect(csv).toContain('AMD,NASDAQ,BUY,10,120.00,,,Unpriced\r\n')
  })

  it("puts the stop riding on a limit sell (Ladder Watch's one-order exit) in the stop column", () => {
    const csv = formatRecommendationsAsCsv([
      item({ symbol: 'NVDA', side: 'SELL', quantity: 7, orderType: 'LIMIT', price: 239.24, stopLoss: 121.47, rationale: '' }),
    ])
    expect(csv).toBe(`${HEADER}\r\nNVDA,NASDAQ,SELL,7,239.24,121.47,,\r\n`)
  })

  it('leaves the sell column empty for a sell order (only a buy carries a sell price)', () => {
    const csv = formatRecommendationsAsCsv([
      item({ symbol: 'KO', side: 'SELL', orderType: 'LIMIT', price: 60, takeProfit: 70, rationale: 'Trim' }),
    ])
    expect(csv).toContain('KO,NASDAQ,SELL,10,60.00,,,Trim\r\n')
  })
})
