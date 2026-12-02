import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { OrderRecommendation } from '@/types/actionQueue'

const mocks = vi.hoisted(() => ({
  checkStockRule: vi.fn(),
  readHeldLongQty: vi.fn(),
}))

vi.mock('@/api/tauri-client', () => ({
  providerCommands: { checkStockRule: mocks.checkStockRule },
}))
vi.mock('@/lib/affordability', () => ({ readHeldLongQty: mocks.readHeldLongQty }))

import { applyStockRule, joinNotices } from './stockRule'

const rec = (over: Partial<OrderRecommendation>): OrderRecommendation => ({
  id: over.symbol ?? 'x',
  symbol: 'NVDA',
  exchange: 'NASDAQ',
  side: 'BUY',
  quantity: 5,
  orderType: 'LIMIT',
  product: 'CNC',
  price: 150,
  rationale: '',
  source: 'copilot',
  ...over,
})

const allowed = (symbol: string) => ({ symbol, allowed: true, reason: null })
const blocked = (symbol: string, reason: string) => ({ symbol, allowed: false, reason })

beforeEach(() => {
  vi.resetAllMocks()
  mocks.readHeldLongQty.mockResolvedValue({})
})

describe('applyStockRule', () => {
  it('removes a buy that breaks the rule and says why', async () => {
    mocks.checkStockRule.mockResolvedValue([
      allowed('NVDA'),
      blocked('F', '$11.79 a share, 200-day average $13.15'),
    ])
    const nvda = rec({ id: 'n' })
    const ford = rec({ id: 'f', symbol: 'F', price: 11.5 })

    const { items, notice } = await applyStockRule([nvda, ford])

    expect(items).toEqual([nvda])
    expect(mocks.checkStockRule).toHaveBeenCalledWith(['NVDA', 'F'])
    expect(notice).toBe(
      'Removed by your stock rule (no micro caps; nothing at $50 or below unless its 200-day average is $100 or more): ' +
        'F ($11.79 a share, 200-day average $13.15).'
    )
  })

  it('leaves buys of stocks already owned, sells and stops alone', async () => {
    mocks.readHeldLongQty.mockResolvedValue({ F: 40 })
    const items = [
      rec({ id: 'f', symbol: 'F', price: 11.5 }),
      rec({ id: 's', symbol: 'KO', side: 'SELL', orderType: 'MARKET', price: 0 }),
    ]

    const result = await applyStockRule(items)

    expect(result).toEqual({ items, notice: null })
    expect(mocks.checkStockRule).not.toHaveBeenCalled()
  })

  it('removes a whole rotation when its buy breaks the rule', async () => {
    const fund = rec({ id: 'fund', symbol: 'PFE', side: 'SELL', group: 'r1', role: 'fund', orderType: 'MARKET', price: 0 })
    const buy = rec({ id: 'buy', symbol: 'XYZ', group: 'r1', role: 'buy', orderType: 'MARKET', price: 0 })
    const protect = rec({ id: 'p', symbol: 'XYZ', side: 'SELL', group: 'r1', role: 'protect', orderType: 'TRAILING_STOP', price: 0 })
    const other = rec({ id: 'o', symbol: 'MSFT' })
    mocks.checkStockRule.mockResolvedValue([blocked('XYZ', 'a micro cap, worth $120 million'), allowed('MSFT')])

    const { items, notice } = await applyStockRule([fund, buy, protect, other])

    expect(items).toEqual([other])
    expect(notice).toContain('XYZ (a micro cap, worth $120 million).')
    expect(notice).toContain('A rotation built around a removed buy was removed whole, so nothing is sold for it.')
  })

  it("removes the buys it couldn't check", async () => {
    mocks.checkStockRule.mockRejectedValue('network down')

    const { items, notice } = await applyStockRule([rec({ symbol: 'AMD' })])

    expect(items).toEqual([])
    expect(notice).toContain("AMD (couldn't be checked: the price lookup failed)")
  })

  it('applies the rule to every buy when holdings can\'t be read', async () => {
    mocks.readHeldLongQty.mockResolvedValue(null)
    mocks.checkStockRule.mockResolvedValue([blocked('F', '$11.79 a share, 200-day average $13.15')])

    const { items } = await applyStockRule([rec({ symbol: 'F' })])

    expect(items).toEqual([])
  })
})

describe('joinNotices', () => {
  it('joins the notices that exist', () => {
    expect(joinNotices('A.', null, 'B.')).toBe('A. B.')
    expect(joinNotices(null, null)).toBeNull()
  })
})
