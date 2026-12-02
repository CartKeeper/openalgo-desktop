import { describe, expect, it } from 'vitest'
import { latestAnswerActions, parseActionsFromMarkdown } from './parseActions'

function block(items: unknown[]): string {
  return `Briefing text\n\n<!-- ACTIONS_JSON\n${JSON.stringify(items)}\n-->\n`
}

const protectItem = {
  symbol: 'BAC',
  exchange: 'NYSE',
  side: 'SELL',
  quantity: 13,
  orderType: 'TRAILING_STOP',
  product: 'CNC',
  price: 0,
  trailPercent: 4.2,
  validity: 'DAY',
  group: 'rotation-1',
  role: 'protect',
  rationale: 'Trail 4.2%',
}

const fundItem = {
  symbol: 'PFE',
  exchange: 'NYSE',
  side: 'SELL',
  quantity: 11,
  orderType: 'MARKET',
  product: 'CNC',
  price: 0,
  validity: 'DAY',
  group: 'rotation-1',
  role: 'fund',
  rationale: 'Dormant',
}

const cancelItem = {
  symbol: 'NVDA',
  exchange: 'NASDAQ',
  side: 'SELL',
  group: 'protect-NVDA',
  role: 'cancel',
  cancelOrderId: '3f9c2b1e-7a4d-4c8e-9b0f-5d6e7a8b9c01',
  rationale: 'Cancel the DAY stop',
}

describe('parseActionsFromMarkdown strategy fields', () => {
  it('forces GTC on trailing stops and keeps group/role', () => {
    const [rec] = parseActionsFromMarkdown(block([protectItem]), 'briefing')
    expect(rec.orderType).toBe('TRAILING_STOP')
    expect(rec.validity).toBe('GTC')
    expect(rec.group).toBe('rotation-1')
    expect(rec.role).toBe('protect')
    expect(rec.trailPercent).toBe(4.2)
  })

  it('passes DAY through for a market fund sell', () => {
    const [rec] = parseActionsFromMarkdown(block([fundItem]), 'briefing')
    expect(rec.validity).toBe('DAY')
    expect(rec.group).toBe('rotation-1')
    expect(rec.role).toBe('fund')
    expect(rec.quantity).toBe(11)
  })

  it('keeps a cancel leg with cancelOrderId and drops one without', () => {
    const noId = { ...cancelItem, cancelOrderId: undefined }
    const emptyId = { ...cancelItem, cancelOrderId: '' }
    const recs = parseActionsFromMarkdown(block([cancelItem, noId, emptyId]), 'briefing')
    expect(recs).toHaveLength(1)
    expect(recs[0].cancelOrderId).toBe(cancelItem.cancelOrderId)
  })

  it('emits a cancel leg with quantity 0, its role, cancelOrderId and group', () => {
    const [rec] = parseActionsFromMarkdown(block([cancelItem]), 'briefing')
    expect(rec.quantity).toBe(0)
    expect(rec.role).toBe('cancel')
    expect(rec.cancelOrderId).toBe(cancelItem.cancelOrderId)
    expect(rec.group).toBe('protect-NVDA')
    expect(rec.price).toBe(0)
    expect(rec.orderType).toBe('MARKET')
  })

  it('defaults validity to DAY and leaves role/group unset for an ordinary item', () => {
    const plain = {
      symbol: 'aapl',
      side: 'BUY',
      quantity: 3,
      orderType: 'LIMIT',
      price: 100,
      rationale: 'x',
    }
    const [rec] = parseActionsFromMarkdown(block([plain]), 'copilot')
    expect(rec.validity).toBe('DAY')
    expect(rec.role).toBeUndefined()
    expect(rec.group).toBeUndefined()
    expect(rec.cancelOrderId).toBeUndefined()
  })

  it('honors GTC on non-trailing items and ignores an unknown role', () => {
    const item = { ...fundItem, validity: 'GTC', role: 'bogus' }
    const [rec] = parseActionsFromMarkdown(block([item]), 'briefing')
    expect(rec.validity).toBe('GTC')
    expect(rec.role).toBeUndefined()
  })

  it('always emits a protect as a SELL', () => {
    const [rec] = parseActionsFromMarkdown(block([{ ...protectItem, side: 'BUY' }]), 'briefing')
    expect(rec.role).toBe('protect')
    expect(rec.side).toBe('SELL')
  })

  it('skips a protect that is not a TRAILING_STOP, SL or SL-M order', () => {
    const market = { ...protectItem, symbol: 'KO', orderType: 'MARKET' }
    const limit = { ...protectItem, symbol: 'T', orderType: 'LIMIT', price: 20 }
    const untyped = { ...protectItem, symbol: 'F', orderType: undefined }
    const slm = { ...protectItem, symbol: 'PFE', orderType: 'SL-M', triggerPrice: 25, trailPercent: undefined }
    const recs = parseActionsFromMarkdown(block([market, limit, untyped, protectItem, slm]), 'briefing')
    expect(recs.map((r) => `${r.symbol}:${r.orderType}`)).toEqual(['BAC:TRAILING_STOP', 'PFE:SL-M'])
  })

  it('reads every ACTIONS_JSON block and skips a block that is not an array', () => {
    const text = `${block([fundItem])}<!-- ACTIONS_JSON\n{"symbol":"X"}\n-->\n${block([protectItem])}`
    const recs = parseActionsFromMarkdown(text, 'briefing')
    expect(recs.map((r) => r.symbol)).toEqual(['PFE', 'BAC'])
    // Repeat calls start from the top of the text each time.
    expect(parseActionsFromMarkdown(text, 'briefing')).toHaveLength(2)
  })
})

describe('parseActionsFromMarkdown attached stop', () => {
  const buy = {
    symbol: 'NVDA',
    exchange: 'NASDAQ',
    side: 'BUY',
    quantity: 6,
    orderType: 'LIMIT',
    price: 150.5,
    stopLoss: 145,
    rationale: 'A first, smaller buy.',
  }

  it('keeps the stop on an ungrouped limit or market buy and leaves its order length alone', () => {
    const [limit, market] = parseActionsFromMarkdown(
      block([buy, { ...buy, symbol: 'AMD', orderType: 'MARKET', price: 0, stopLoss: '120.5' }]),
      'copilot'
    )
    expect(limit.stopLoss).toBe(145)
    expect(limit.validity).toBe('DAY')
    expect(market.stopLoss).toBe(120.5)
  })

  it('drops the stop on sells, grouped buys, stop-entry buys and non-positive prices', () => {
    const recs = parseActionsFromMarkdown(
      block([
        { ...buy, symbol: 'A', side: 'SELL' },
        { ...buy, symbol: 'B', group: 'rotation-1', role: 'buy' },
        { ...buy, symbol: 'C', orderType: 'SL-M', triggerPrice: 160 },
        { ...buy, symbol: 'D', stopLoss: 0 },
        { ...buy, symbol: 'E', stopLoss: 'soon' },
      ]),
      'copilot'
    )
    expect(recs.map((r) => r.stopLoss)).toEqual([undefined, undefined, undefined, undefined, undefined])
  })
})

describe('parseActionsFromMarkdown attached sell', () => {
  const ladder = {
    symbol: 'CMI',
    exchange: 'NYSE',
    side: 'BUY',
    quantity: 1,
    orderType: 'LIMIT',
    price: 455.91,
    stopLoss: 425.82,
    takeProfit: 727.59,
    validity: 'GTC',
    rationale: 'CMI fell 44% and turned back up.',
  }

  it('keeps the sell price next to the stop on an ungrouped limit or market buy', () => {
    const [limit, market] = parseActionsFromMarkdown(
      block([ladder, { ...ladder, symbol: 'CAT', orderType: 'MARKET', price: 0, takeProfit: '1064.9' }]),
      'copilot'
    )
    expect(limit.takeProfit).toBe(727.59)
    expect(limit.stopLoss).toBe(425.82)
    expect(limit.validity).toBe('GTC')
    expect(market.takeProfit).toBe(1064.9)
  })

  it('drops the sell price on sells, grouped buys, stop-entry buys and non-positive prices', () => {
    const recs = parseActionsFromMarkdown(
      block([
        { ...ladder, symbol: 'A', side: 'SELL' },
        { ...ladder, symbol: 'B', group: 'rotation-1', role: 'buy' },
        { ...ladder, symbol: 'C', orderType: 'SL-M', triggerPrice: 160 },
        { ...ladder, symbol: 'D', takeProfit: 0 },
        { ...ladder, symbol: 'E', takeProfit: 'later' },
      ]),
      'copilot'
    )
    expect(recs.map((r) => r.takeProfit)).toEqual([undefined, undefined, undefined, undefined, undefined])
  })
})

describe('latestAnswerActions', () => {
  const trade = (symbol: string) => ({
    symbol,
    exchange: 'GENERIC',
    side: 'SELL',
    quantity: 10,
    orderType: 'MARKET',
    product: 'CNC',
    price: 0,
    rationale: 'r',
  })

  it("takes only the latest answer's trades, not every answer's", () => {
    const actions = latestAnswerActions(
      [
        { role: 'user', content: 'Analyze this portfolio' },
        { role: 'assistant', content: block([trade('AABB'), trade('TQQQ')]) },
        { role: 'user', content: 'Run a full analysis' },
        { role: 'assistant', content: block([trade('AABB'), trade('AG')]) },
      ],
      'report'
    )
    expect(actions.map((a) => a.symbol)).toEqual(['AABB', 'AG'])
  })

  it('skips a later answer that recommends no trades', () => {
    const actions = latestAnswerActions(
      [
        { role: 'assistant', content: block([trade('AABB')]) },
        { role: 'user', content: 'Why?' },
        { role: 'assistant', content: 'Because it is near worthless.' },
      ],
      'report'
    )
    expect(actions.map((a) => a.symbol)).toEqual(['AABB'])
  })

  it('returns nothing when no answer has trades', () => {
    expect(latestAnswerActions([{ role: 'assistant', content: 'No trades.' }], 'report')).toEqual([])
  })
})
