import type { OrderRecommendation } from '@/types/actionQueue'

/**
 * Plain-English wording for the Review Recommendations popup: what each order
 * does, how long it lasts, and whether a stop comes with a buy.
 */

/** What happens to a buy's attached stop on placement. */
export type StopSupport =
  /** Live, and the broker takes it: sent with the buy as one "oto" order. */
  | 'sent'
  /** Paper (sandbox) mode: the sandbox places only the buy. */
  | 'paper'
  /** Live, but the broker adapter can't attach it. */
  | 'unsupported'

export type OrderLength = 'DAY' | 'GTC'

export const ORDER_LENGTH_LABELS: Record<OrderLength, string> = {
  DAY: 'Today only',
  GTC: 'Until I cancel',
}

const CLOSE = 'by the 4:00 PM ET close'

const usd = (n: number) => n.toLocaleString('en-US', { style: 'currency', currency: 'USD' })
const usdWhole = (n: number) =>
  n.toLocaleString('en-US', { style: 'currency', currency: 'USD', maximumFractionDigits: 0 })

const shares = (qty: number, symbol: string) => `${qty} ${symbol} share${qty === 1 ? '' : 's'}`
const they = (qty: number) => (qty === 1 ? 'it' : 'they')

/** An ungrouped limit or market buy: the only order a stop can be attached to. */
export function canAttachStop(item: OrderRecommendation): boolean {
  return (
    item.side === 'BUY' &&
    !item.group &&
    item.role !== 'cancel' &&
    (item.orderType === 'LIMIT' || item.orderType === 'MARKET')
  )
}

export function hasAttachedStop(item: OrderRecommendation): boolean {
  return canAttachStop(item) && item.stopLoss !== undefined
}

/** True when this order goes to the broker with its stop attached. */
export function sendsAttachedStop(item: OrderRecommendation, stopSupport: StopSupport): boolean {
  return stopSupport === 'sent' && hasAttachedStop(item)
}

/** A sell price rides on the same kind of buy a stop can. */
export function hasAttachedTarget(item: OrderRecommendation): boolean {
  return canAttachStop(item) && item.takeProfit !== undefined
}

/** True when this order goes to the broker with its sell price attached. */
export function sendsAttachedTarget(item: OrderRecommendation, stopSupport: StopSupport): boolean {
  return stopSupport === 'sent' && hasAttachedTarget(item)
}

/**
 * A limit sell of shares already owned with a stop riding along (Ladder Watch,
 * decided 2026-12-04): Alpaca's one-cancels-other exit. Whichever fills first,
 * the sell at the limit or the stop, cancels the other. Alpaca won't take two
 * separate sell orders for the same shares, so the pair must go as one.
 */
export function isOcoSell(item: OrderRecommendation): boolean {
  return (
    item.side === 'SELL' &&
    !item.group &&
    item.role !== 'cancel' &&
    item.orderType === 'LIMIT' &&
    item.stopLoss !== undefined
  )
}

/** True when this sell goes to the broker with its stop, as one OCO order. */
export function sendsOcoStop(item: OrderRecommendation, stopSupport: StopSupport): boolean {
  return stopSupport === 'sent' && isOcoSell(item)
}

/**
 * The order length the broker receives. Trailing stops are always GTC. A buy
 * sent with its stop or sell price is GTC too: Alpaca ends the attached orders
 * when the buy's order ends, so a Today-only buy would drop them at the close.
 */
export function effectiveOrderLength(item: OrderRecommendation, stopSupport: StopSupport): OrderLength {
  if (item.orderType === 'TRAILING_STOP') return 'GTC'
  if (sendsAttachedStop(item, stopSupport) || sendsAttachedTarget(item, stopSupport)) return 'GTC'
  if (sendsOcoStop(item, stopSupport)) return 'GTC'
  return item.validity === 'GTC' ? 'GTC' : 'DAY'
}

/**
 * Why an attached stop can't be sent as typed, or null. Alpaca wants the stop
 * at least $0.01 below a limit buy's price.
 */
export function attachedStopError(item: OrderRecommendation): string | null {
  const stop = item.stopLoss ?? 0
  if (!(stop > 0)) return 'Enter a stop price above $0.'
  if (
    item.orderType === 'LIMIT' &&
    item.price > 0 &&
    Math.round(stop * 100) > Math.round(item.price * 100) - 1
  ) {
    return `The stop must be below the ${usd(item.price)} buy price.`
  }
  return null
}

const cents = (n: number) => Math.round(n * 100)

/**
 * Why an attached sell price can't be sent as typed, or null. Alpaca wants it
 * above the stop; above the buy price is the app's own check, since a sell
 * below what you pay would fill at a loss the moment the buy fills.
 */
export function attachedTargetError(item: OrderRecommendation): string | null {
  const target = item.takeProfit ?? 0
  if (!(target > 0)) return 'Enter a sell price above $0.'
  if (item.orderType === 'LIMIT' && item.price > 0 && cents(target) <= cents(item.price)) {
    return `The sell price must be above the ${usd(item.price)} buy price.`
  }
  const stop = item.stopLoss ?? 0
  if (hasAttachedStop(item) && stop > 0 && cents(target) <= cents(stop)) {
    return `The sell price must be above the ${usd(stop)} stop.`
  }
  return null
}

/**
 * Why a sell's stop can't be sent as typed, or null. Alpaca wants the stop at
 * least $0.01 below the sell's limit price.
 */
export function ocoStopError(item: OrderRecommendation): string | null {
  const stop = item.stopLoss ?? 0
  if (!(stop > 0)) return 'Enter a stop price above $0.'
  if (item.price > 0 && cents(stop) > cents(item.price) - 1) {
    return `The stop must be below the ${usd(item.price)} sell price.`
  }
  return null
}

/** A stock's latest trade, as the broker's quote reports it. */
export interface LastTrade {
  price: number
  /** When it traded: the broker's ISO time, or '' when unknown. */
  at: string
}

/**
 * A sell with a fixed stop price: a stop or stop-limit order, or a limit sell
 * carrying a stop (OCO). Trailing stops have no fixed price.
 */
export function isSellStop(item: OrderRecommendation): boolean {
  return (
    (item.side === 'SELL' && item.role !== 'cancel' && (item.orderType === 'SL' || item.orderType === 'SL-M')) ||
    isOcoSell(item)
  )
}

/** A sell's stop price: the stop order's trigger, or the stop riding on a limit sell. */
function sellStopPrice(item: OrderRecommendation): number {
  return (isOcoSell(item) ? item.stopLoss : item.triggerPrice) ?? 0
}

const ET_DAY = new Intl.DateTimeFormat('en-US', {
  timeZone: 'America/New_York',
  year: 'numeric',
  month: '2-digit',
  day: '2-digit',
})
const ET_TIME = new Intl.DateTimeFormat('en-US', {
  timeZone: 'America/New_York',
  hour: 'numeric',
  minute: '2-digit',
  hour12: true,
})
const ET_DATE = new Intl.DateTimeFormat('en-US', {
  timeZone: 'America/New_York',
  month: 'short',
  day: 'numeric',
})

/**
 * " (9:23 AM ET)" for a trade from today, " (Dec 3, 4:59 PM ET)" for an older
 * one, '' when the time can't be read. Alpaca sends nanoseconds; they're cut to
 * milliseconds first, since not every browser parses more digits.
 */
export function tradedAt(at: string, now: Date = new Date()): string {
  const when = new Date(at.replace(/(\.\d{3})\d+/, '$1'))
  if (!at || Number.isNaN(when.getTime())) return ''
  const time = ET_TIME.format(when)
  return ET_DAY.format(when) === ET_DAY.format(now)
    ? ` (${time} ET)`
    : ` (${ET_DATE.format(when)}, ${time} ET)`
}

/**
 * Why a sell stop can't go to the broker at today's price, or null. A sell stop
 * must sit below where the stock trades now (Alpaca refuses it otherwise: "stop
 * price must be less than current price"). Null when the price is unknown.
 */
export function sellStopPriceError(
  item: OrderRecommendation,
  last: LastTrade | null | undefined,
  now: Date = new Date()
): string | null {
  if (!isSellStop(item) || !last || !(last.price > 0)) return null
  const stop = sellStopPrice(item)
  if (!(stop > 0) || cents(stop) < cents(last.price)) return null
  const fix = isOcoSell(item)
    ? 'Type a lower price in "Stop at", or remove the stop.'
    : 'Type a lower price in Trigger, or remove this order.'
  return `${item.symbol} last traded at ${usd(last.price)}${tradedAt(last.at, now)}. A sell stop has to be below that, so the broker won't take this ${usd(stop)} stop. ${fix}`
}

/** One or two sentences saying what the order does and how long it lasts. */
export function describeOrder(item: OrderRecommendation, length: OrderLength): string {
  const { symbol, quantity: qty } = item
  const what = shares(qty, symbol)

  switch (item.orderType) {
    case 'MARKET':
      return item.side === 'BUY'
        ? `Buy ${what} at the going price as soon as the market is open. The price isn't fixed: you pay what ${symbol} trades at then.`
        : `Sell ${what} at the going price as soon as the market is open. The price isn't fixed: you get what ${symbol} trades at then.`

    case 'LIMIT': {
      const price = usd(item.price)
      const about = usdWhole(qty * item.price)
      if (item.side === 'BUY') {
        const head = `Buy ${what}, paying no more than ${price} each (about ${about}).`
        return length === 'DAY'
          ? `${head} If ${they(qty)} can't be bought at ${price} or less ${CLOSE}, the order cancels itself and nothing is bought.`
          : `${head} The order stays open until ${they(qty)} can be bought at ${price} or less, or until you cancel it.`
      }
      const head = `Sell ${what} for no less than ${price} each (about ${about}).`
      return length === 'DAY'
        ? `${head} If ${they(qty)} can't be sold at ${price} or more ${CLOSE}, the order cancels itself.`
        : `${head} The order stays open until ${they(qty)} can be sold at ${price} or more, or until you cancel it.`
    }

    case 'SL':
    case 'SL-M': {
      const trigger = usd(item.triggerPrice ?? 0)
      const limit = usd(item.price)
      const stopLimit = item.orderType === 'SL' && item.price > 0
      if (item.side === 'SELL') {
        const action = stopLimit
          ? `try to sell ${what} for no less than ${limit} each. If the price drops past ${limit} too fast, ${they(qty)} may not sell.`
          : `sell ${what} at the next available price.`
        const lasts =
          length === 'DAY'
            ? 'This protection ends at the 4:00 PM ET close.'
            : 'It stays in place until it sells or you cancel it.'
        return `If ${symbol} falls to ${trigger}, ${action} ${lasts}`
      }
      const action = stopLimit
        ? `buy ${what}, paying no more than ${limit} each.`
        : `buy ${what} at the next available price.`
      const lasts =
        length === 'DAY'
          ? `If it doesn't rise that far ${CLOSE}, the order cancels itself.`
          : 'The order stays open until it buys or you cancel it.'
      return `If ${symbol} rises to ${trigger}, ${action} ${lasts}`
    }

    case 'TRAILING_STOP': {
      const by = item.trailPercent ? `${item.trailPercent}%` : usd(item.trailPrice ?? 0)
      return item.side === 'SELL'
        ? `Sell ${what} if the price falls ${by} from its highest point after this order is placed. It stays in place until it sells or you cancel it.`
        : `Buy ${what} if the price rises ${by} from its lowest point after this order is placed. It stays in place until it buys or you cancel it.`
    }
  }
}

/**
 * Whether a stop comes with this buy, in plain words. Null for anything that
 * isn't a buy. `groupProtected` = a protect leg in the same group covers it.
 */
export function stopLine(
  item: OrderRecommendation,
  stopSupport: StopSupport,
  groupProtected: boolean
): string | null {
  if (item.side !== 'BUY' || item.role === 'cancel') return null
  const none = `No stop included: nothing sells automatically if ${item.symbol} falls.`
  if (item.group) {
    return groupProtected ? 'Stop: the automatic sell below protects these shares once the buy fills.' : none
  }
  if (!hasAttachedStop(item)) return none

  // A stop just added with "Add stop" has no price until one is typed.
  const priced = (item.stopLoss ?? 0) > 0
  const stop = usd(item.stopLoss ?? 0)
  switch (stopSupport) {
    case 'sent': {
      const all = item.quantity === 1 ? 'the share sells' : `all ${item.quantity} shares sell`
      const trigger = priced
        ? `if ${item.symbol} falls to ${stop} after the buy fills`
        : `type a price in "Stop at". If ${item.symbol} falls to it after the buy fills`
      return `Stop: ${trigger}, ${all} at the next available price. With a stop attached, the order lasts until you cancel it, so the stop keeps protecting the shares after today. Alpaca cancels orders left open 90 days.`
    }
    case 'paper':
      return `${priced ? `Stop at ${stop}` : 'The stop'} isn't simulated in paper mode: only the buy is placed.`
    case 'unsupported':
      return `${priced ? `Stop at ${stop}` : 'The stop'} isn't sent: attaching a stop to a buy works with Alpaca only. Set it after the buy fills.`
  }
}

/**
 * Whether a sell price comes with this buy, in plain words. Null where none can
 * be attached, and where none is attached and none could reach the broker.
 */
export function targetLine(item: OrderRecommendation, stopSupport: StopSupport): string | null {
  if (!canAttachStop(item)) return null
  if (!hasAttachedTarget(item)) {
    return stopSupport === 'sent' ? 'No automatic sell: you decide when to take the profit.' : null
  }

  // A sell just added with "Add sell" has no price until one is typed.
  const target = item.takeProfit ?? 0
  const priced = target > 0
  const sell = usd(target)
  switch (stopSupport) {
    case 'sent': {
      const all = item.quantity === 1 ? 'the share sells' : `all ${item.quantity} shares sell`
      const when = priced
        ? `if ${item.symbol} rises to ${sell} after the buy fills`
        : `type a price in "Sell at". If ${item.symbol} rises to it after the buy fills`
      const each = priced ? `for no less than ${sell} each` : 'for no less than that price each'
      const gain =
        priced && item.orderType === 'LIMIT' && item.price > 0 && target > item.price
          ? ` That's about ${usdWhole(item.quantity * (target - item.price))} more than you pay.`
          : ''
      const lasts = hasAttachedStop(item)
        ? ' Whichever comes first, this sell or the stop, cancels the other.'
        : ' With a sell attached, the order lasts until you cancel it. Alpaca cancels orders left open 90 days.'
      return `Sell: ${when}, ${all} ${each}.${gain}${lasts}`
    }
    case 'paper':
      return `${priced ? `Sell at ${sell}` : 'The sell'} isn't simulated in paper mode: only the buy is placed.`
    case 'unsupported':
      return `${priced ? `Sell at ${sell}` : 'The sell'} isn't sent: attaching a sell to a buy works with Alpaca only. Set it after the buy fills.`
  }
}

/**
 * The stop riding on a limit sell of owned shares, in plain words. Null for
 * anything that isn't one.
 */
export function ocoLine(item: OrderRecommendation, stopSupport: StopSupport): string | null {
  if (!isOcoSell(item)) return null
  const stop = item.stopLoss ?? 0
  const priced = stop > 0
  const price = usd(stop)
  switch (stopSupport) {
    case 'sent': {
      const all = item.quantity === 1 ? 'the share sells' : `all ${item.quantity} shares sell`
      const when = priced
        ? `if ${item.symbol} falls to ${price} first`
        : `type a price in "Stop at". If ${item.symbol} falls to it first`
      return `Stop: ${when}, ${all} at the next available price instead. Whichever comes first, this sell or the stop, cancels the other. It lasts until you cancel it; Alpaca cancels orders left open 90 days.`
    }
    case 'paper':
      return `${priced ? `Stop at ${price}` : 'The stop'} isn't simulated in paper mode: only the sell is placed.`
    case 'unsupported':
      return `${priced ? `Stop at ${price}` : 'The stop'} isn't sent: a stop paired with a sell works with Alpaca only.`
  }
}

/**
 * The red LIVE box's "what's left" sentence, or null when nothing is bought.
 * `unpricedBuys` = buys at the market price, which the total can't include.
 */
export function cashLeftSentence(
  availableCash: number,
  buyCost: number,
  sellProceeds: number,
  unpricedBuys: number
): string | null {
  if (buyCost <= 0) return null
  const left = usdWhole(availableCash + sellProceeds - buyCost)
  const head =
    sellProceeds > 0
      ? `After these orders, about ${left} is left, counting the sell proceeds`
      : `This uses about ${usdWhole(buyCost)}, leaving about ${left}`
  const tail =
    unpricedBuys > 0
      ? `, before the ${unpricedBuys} buy${unpricedBuys === 1 ? '' : 's'} at the market price`
      : ''
  return `${head}${tail}.`
}
