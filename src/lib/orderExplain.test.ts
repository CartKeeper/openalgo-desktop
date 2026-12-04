import { describe, expect, it } from 'vitest'
import type { OrderRecommendation } from '@/types/actionQueue'
import {
  attachedStopError,
  attachedTargetError,
  cashLeftSentence,
  describeOrder,
  effectiveOrderLength,
  isOcoSell,
  isSellStop,
  ocoLine,
  ocoStopError,
  sellStopPriceError,
  sendsOcoStop,
  sendsAttachedStop,
  sendsAttachedTarget,
  stopLine,
  targetLine,
  tradedAt,
} from './orderExplain'

const nvdaBuy: OrderRecommendation = {
  id: 'n1',
  symbol: 'NVDA',
  exchange: 'NASDAQ',
  side: 'BUY',
  quantity: 6,
  orderType: 'LIMIT',
  product: 'CNC',
  price: 150.5,
  rationale: 'A first, smaller buy.',
  source: 'copilot',
}

describe('describeOrder', () => {
  it('explains a Today-only limit buy, with its total and what happens at the close', () => {
    expect(describeOrder(nvdaBuy, 'DAY')).toBe(
      'Buy 6 NVDA shares, paying no more than $150.50 each (about $903). ' +
        "If they can't be bought at $150.50 or less by the 4:00 PM ET close, the order cancels itself and nothing is bought."
    )
  })

  it('explains an Until-I-cancel limit buy', () => {
    expect(describeOrder(nvdaBuy, 'GTC')).toBe(
      'Buy 6 NVDA shares, paying no more than $150.50 each (about $903). ' +
        'The order stays open until they can be bought at $150.50 or less, or until you cancel it.'
    )
  })

  it('uses "share" and "it" for one share', () => {
    expect(describeOrder({ ...nvdaBuy, quantity: 1 }, 'DAY')).toContain(
      "Buy 1 NVDA share, paying no more than $150.50 each (about $151). If it can't be bought"
    )
  })

  it('explains market orders without a fixed price', () => {
    expect(describeOrder({ ...nvdaBuy, orderType: 'MARKET', price: 0 }, 'DAY')).toBe(
      "Buy 6 NVDA shares at the going price as soon as the market is open. The price isn't fixed: you pay what NVDA trades at then."
    )
    expect(describeOrder({ ...nvdaBuy, side: 'SELL', orderType: 'MARKET', price: 0 }, 'DAY')).toContain(
      'Sell 6 NVDA shares at the going price'
    )
  })

  it('explains a protective stop-market sell and when it ends', () => {
    const stop: OrderRecommendation = {
      ...nvdaBuy,
      side: 'SELL',
      orderType: 'SL-M',
      price: 0,
      triggerPrice: 145,
    }
    expect(describeOrder(stop, 'DAY')).toBe(
      'If NVDA falls to $145.00, sell 6 NVDA shares at the next available price. This protection ends at the 4:00 PM ET close.'
    )
    expect(describeOrder(stop, 'GTC')).toContain('It stays in place until it sells or you cancel it.')
  })

  it('warns that a stop-limit sell may not fill', () => {
    const stopLimit: OrderRecommendation = {
      ...nvdaBuy,
      side: 'SELL',
      orderType: 'SL',
      price: 144.5,
      triggerPrice: 145,
    }
    expect(describeOrder(stopLimit, 'GTC')).toBe(
      'If NVDA falls to $145.00, try to sell 6 NVDA shares for no less than $144.50 each. ' +
        'If the price drops past $144.50 too fast, they may not sell. It stays in place until it sells or you cancel it.'
    )
  })

  it('explains a trailing stop by percent', () => {
    const trailing: OrderRecommendation = {
      ...nvdaBuy,
      side: 'SELL',
      orderType: 'TRAILING_STOP',
      price: 0,
      trailPercent: 9.9,
    }
    expect(describeOrder(trailing, 'GTC')).toBe(
      'Sell 6 NVDA shares if the price falls 9.9% from its highest point after this order is placed. It stays in place until it sells or you cancel it.'
    )
  })
})

describe('attached stops', () => {
  const withStop = { ...nvdaBuy, stopLoss: 145 }

  it('sends the stop only live on a broker that takes it, and then forces Until I cancel', () => {
    expect(sendsAttachedStop(withStop, 'sent')).toBe(true)
    expect(effectiveOrderLength(withStop, 'sent')).toBe('GTC')
    expect(sendsAttachedStop(withStop, 'paper')).toBe(false)
    expect(effectiveOrderLength(withStop, 'paper')).toBe('DAY')
    expect(sendsAttachedStop(withStop, 'unsupported')).toBe(false)
  })

  it('never attaches to a grouped buy or a stop-entry buy', () => {
    expect(sendsAttachedStop({ ...withStop, group: 'rotation-1' }, 'sent')).toBe(false)
    expect(sendsAttachedStop({ ...withStop, orderType: 'SL-M' }, 'sent')).toBe(false)
  })

  it('keeps trailing stops Until I cancel', () => {
    expect(effectiveOrderLength({ ...nvdaBuy, orderType: 'TRAILING_STOP' }, 'paper')).toBe('GTC')
  })

  it('needs the stop at least a cent below a limit buy', () => {
    expect(attachedStopError(withStop)).toBeNull()
    expect(attachedStopError({ ...withStop, stopLoss: 150.49 })).toBeNull()
    expect(attachedStopError({ ...withStop, stopLoss: 150.5 })).toBe(
      'The stop must be below the $150.50 buy price.'
    )
    expect(attachedStopError({ ...withStop, stopLoss: 0 })).toBe('Enter a stop price above $0.')
  })

  it('says what the stop does, or that there is none', () => {
    expect(stopLine(withStop, 'sent', false)).toBe(
      'Stop: if NVDA falls to $145.00 after the buy fills, all 6 shares sell at the next available price. ' +
        'With a stop attached, the order lasts until you cancel it, so the stop keeps protecting the shares after today. ' +
        'Alpaca cancels orders left open 90 days.'
    )
    expect(stopLine(withStop, 'paper', false)).toBe(
      "Stop at $145.00 isn't simulated in paper mode: only the buy is placed."
    )
    expect(stopLine(withStop, 'unsupported', false)).toContain('works with Alpaca only')
    expect(stopLine(nvdaBuy, 'sent', false)).toBe(
      'No stop included: nothing sells automatically if NVDA falls.'
    )
    expect(stopLine({ ...nvdaBuy, group: 'r1' }, 'sent', true)).toBe(
      'Stop: the automatic sell below protects these shares once the buy fills.'
    )
    expect(stopLine({ ...nvdaBuy, side: 'SELL' }, 'sent', false)).toBeNull()
    expect(stopLine({ ...nvdaBuy, stopLoss: 0 }, 'sent', false)).toContain(
      'Stop: type a price in "Stop at". If NVDA falls to it after the buy fills, all 6 shares sell'
    )
    expect(stopLine({ ...nvdaBuy, stopLoss: 0 }, 'paper', false)).toBe(
      "The stop isn't simulated in paper mode: only the buy is placed."
    )
  })
})

describe('cashLeftSentence', () => {
  it('states what the buys use and what is left', () => {
    expect(cashLeftSentence(1536, 903, 0, 0)).toBe('This uses about $903, leaving about $633.')
  })

  it('counts sell proceeds and flags market-price buys it cannot total', () => {
    expect(cashLeftSentence(1000, 600, 400, 1)).toBe(
      'After these orders, about $800 is left, counting the sell proceeds, before the 1 buy at the market price.'
    )
  })

  it('says nothing when nothing is bought', () => {
    expect(cashLeftSentence(1000, 0, 400, 0)).toBeNull()
  })
})

describe('attached sell', () => {
  const ladder: OrderRecommendation = { ...nvdaBuy, quantity: 2, takeProfit: 180, stopLoss: 145 }

  it('only rides on an ungrouped limit or market buy, and only reaches the broker when live', () => {
    expect(sendsAttachedTarget(ladder, 'sent')).toBe(true)
    expect(sendsAttachedTarget(ladder, 'paper')).toBe(false)
    expect(sendsAttachedTarget({ ...ladder, group: 'rotation-1' }, 'sent')).toBe(false)
    expect(sendsAttachedTarget({ ...ladder, side: 'SELL' }, 'sent')).toBe(false)
  })

  it('makes the order last until cancelled, even without a stop', () => {
    const sellOnly = { ...ladder, stopLoss: undefined }
    expect(effectiveOrderLength(sellOnly, 'sent')).toBe('GTC')
    expect(effectiveOrderLength(sellOnly, 'paper')).toBe('DAY')
  })

  it('needs a price above the buy price and above the stop', () => {
    expect(attachedTargetError(ladder)).toBeNull()
    expect(attachedTargetError({ ...ladder, takeProfit: 0 })).toBe('Enter a sell price above $0.')
    expect(attachedTargetError({ ...ladder, takeProfit: 150.5 })).toBe(
      'The sell price must be above the $150.50 buy price.'
    )
    // A market buy has no price to compare with, but the stop still counts.
    expect(attachedTargetError({ ...ladder, orderType: 'MARKET', price: 0, takeProfit: 140 })).toBe(
      'The sell price must be above the $145.00 stop.'
    )
  })

  it('says what the sell does, what it makes, and that it cancels the stop', () => {
    expect(targetLine(ladder, 'sent')).toBe(
      "Sell: if NVDA rises to $180.00 after the buy fills, all 2 shares sell for no less than $180.00 each. That's about $59 more than you pay. Whichever comes first, this sell or the stop, cancels the other."
    )
  })

  it('without a stop, says the order lasts until cancelled', () => {
    expect(targetLine({ ...ladder, stopLoss: undefined }, 'sent')).toMatch(
      /With a sell attached, the order lasts until you cancel it\. Alpaca cancels orders left open 90 days\.$/
    )
  })

  it('offers no line for a buy without a sell unless one could be sent', () => {
    const plain = { ...nvdaBuy }
    expect(targetLine(plain, 'sent')).toBe('No automatic sell: you decide when to take the profit.')
    expect(targetLine(plain, 'paper')).toBeNull()
    expect(targetLine(plain, 'unsupported')).toBeNull()
    expect(targetLine({ ...nvdaBuy, side: 'SELL' }, 'sent')).toBeNull()
  })

  it('in paper mode and on other brokers, says the sell is not sent', () => {
    expect(targetLine(ladder, 'paper')).toBe("Sell at $180.00 isn't simulated in paper mode: only the buy is placed.")
    expect(targetLine(ladder, 'unsupported')).toBe(
      "Sell at $180.00 isn't sent: attaching a sell to a buy works with Alpaca only. Set it after the buy fills."
    )
  })
})

describe('sell stop against the current price', () => {
  // This morning's order: a stop on 7 NVDA at $141 while NVDA traded at $139.46.
  const nvdaStop: OrderRecommendation = {
    ...nvdaBuy,
    id: 's1',
    side: 'SELL',
    quantity: 7,
    orderType: 'SL-M',
    price: 0,
    triggerPrice: 141,
  }
  const now = new Date('2026-12-04T14:25:00Z') // 9:25 AM ET
  const preMarket = { price: 139.46, at: '2026-12-04T14:23:01.123456789Z' }

  it('applies to sell stops with a fixed stop price only', () => {
    expect(isSellStop(nvdaStop)).toBe(true)
    expect(isSellStop({ ...nvdaStop, orderType: 'SL', price: 140 })).toBe(true)
    expect(isSellStop({ ...nvdaStop, orderType: 'TRAILING_STOP', trailPercent: 5 })).toBe(false)
    expect(isSellStop({ ...nvdaStop, side: 'BUY' })).toBe(false)
    expect(isSellStop({ ...nvdaStop, role: 'cancel' })).toBe(false)
  })

  it('says when the price traded, in Eastern time, with the date when not today', () => {
    expect(tradedAt(preMarket.at, now)).toBe(' (9:23 AM ET)')
    expect(tradedAt('2026-12-03T21:59:30Z', now)).toBe(' (Dec 3, 4:59 PM ET)')
    expect(tradedAt('', now)).toBe('')
    expect(tradedAt('not a time', now)).toBe('')
  })

  it("explains this morning's refused NVDA stop", () => {
    expect(sellStopPriceError(nvdaStop, preMarket, now)).toBe(
      "NVDA last traded at $139.46 (9:23 AM ET). A sell stop has to be below that, so the broker won't take this $141.00 stop. Type a lower price in Trigger, or remove this order."
    )
  })

  it('refuses a stop at the price, and passes one a cent below it', () => {
    expect(sellStopPriceError({ ...nvdaStop, triggerPrice: 139.46 }, preMarket, now)).not.toBeNull()
    expect(sellStopPriceError({ ...nvdaStop, triggerPrice: 139.45 }, preMarket, now)).toBeNull()
  })

  it('stays quiet without a price, without a stop price, and for other orders', () => {
    expect(sellStopPriceError(nvdaStop, null, now)).toBeNull()
    expect(sellStopPriceError(nvdaStop, undefined, now)).toBeNull()
    expect(sellStopPriceError(nvdaStop, { price: 0, at: '' }, now)).toBeNull()
    expect(sellStopPriceError({ ...nvdaStop, triggerPrice: 0 }, preMarket, now)).toBeNull()
    expect(sellStopPriceError({ ...nvdaStop, orderType: 'TRAILING_STOP', trailPercent: 5 }, preMarket, now)).toBeNull()
  })
})

describe('limit sell with a stop (one OCO order)', () => {
  const exit: OrderRecommendation = {
    id: 'x1',
    symbol: 'NVDA',
    exchange: 'NASDAQ',
    side: 'SELL',
    quantity: 7,
    orderType: 'LIMIT',
    product: 'CNC',
    price: 239.24,
    stopLoss: 121.47,
    rationale: '',
    source: 'ladder-watch',
  }

  it('is only an ungrouped limit sell carrying a stop', () => {
    expect(isOcoSell(exit)).toBe(true)
    expect(isOcoSell({ ...exit, stopLoss: undefined })).toBe(false)
    expect(isOcoSell({ ...exit, orderType: 'MARKET' })).toBe(false)
    expect(isOcoSell({ ...exit, side: 'BUY' })).toBe(false)
    expect(isOcoSell({ ...exit, group: 'g1' })).toBe(false)
    expect(isSellStop(exit)).toBe(true)
  })

  it('goes to the broker with its stop only where stops are sent, and then until cancelled', () => {
    expect(sendsOcoStop(exit, 'sent')).toBe(true)
    expect(sendsOcoStop(exit, 'paper')).toBe(false)
    expect(effectiveOrderLength({ ...exit, validity: 'DAY' }, 'sent')).toBe('GTC')
    expect(effectiveOrderLength({ ...exit, validity: 'DAY' }, 'paper')).toBe('DAY')
  })

  it('wants the stop priced and at least a cent below the sell', () => {
    expect(ocoStopError(exit)).toBeNull()
    expect(ocoStopError({ ...exit, stopLoss: 0 })).toBe('Enter a stop price above $0.')
    expect(ocoStopError({ ...exit, stopLoss: 239.24 })).toBe('The stop must be below the $239.24 sell price.')
    expect(ocoStopError({ ...exit, stopLoss: 239.23 })).toBeNull()
  })

  it('checks its stop against the current price', () => {
    expect(sellStopPriceError({ ...exit, stopLoss: 141 }, { price: 139.46, at: '' })).toBe(
      'NVDA last traded at $139.46. A sell stop has to be below that, so the broker won\'t take this $141.00 stop. Type a lower price in "Stop at", or remove the stop.'
    )
    expect(sellStopPriceError(exit, { price: 139.46, at: '' })).toBeNull()
  })

  it('says what the stop does, or why it is not sent', () => {
    expect(ocoLine(exit, 'sent')).toBe(
      'Stop: if NVDA falls to $121.47 first, all 7 shares sell at the next available price instead. Whichever comes first, this sell or the stop, cancels the other. It lasts until you cancel it; Alpaca cancels orders left open 90 days.'
    )
    expect(ocoLine(exit, 'paper')).toBe("Stop at $121.47 isn't simulated in paper mode: only the sell is placed.")
    expect(ocoLine(exit, 'unsupported')).toBe(
      "Stop at $121.47 isn't sent: a stop paired with a sell works with Alpaca only."
    )
    expect(ocoLine({ ...exit, stopLoss: undefined }, 'sent')).toBeNull()
  })
})
