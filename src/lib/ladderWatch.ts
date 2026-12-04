import type { LadderSuggestion } from '@/api/tauri-client'
import { toEtSeconds } from '@/lib/chartTime'
import type { OrderRecommendation } from '@/types/actionQueue'

/**
 * The Dashboard's Ladder Watch card (decided 2026-12-02): a price chart for one
 * stock at a time, picked from the stocks with open orders and Ladder Watch's
 * own list, with a line at each of its order prices and at what was paid for it.
 */

/** The order fields the card reads (the frontend's mapped order book rows). */
export interface WatchOrder {
  symbol: string
  exchange?: string
  action: string
  pricetype: string
  price: number
  trigger_price: number
  order_status: string
}

/** The position fields the card reads. */
export interface WatchPosition {
  symbol: string
  exchange?: string
  quantity: number
  average_price: number
}

/**
 * Orders still waiting to fill: open, pending, a stop waiting for its trigger,
 * and a bracket's sell and stop held until the buy fills.
 */
const WORKING = new Set(['open', 'pending', 'trigger pending', 'held'])

export function isWorking(order: WatchOrder): boolean {
  return WORKING.has(order.order_status)
}

/** Stocks with working orders first (in book order), then Ladder Watch's list, each once. */
export function watchSymbols(orders: WatchOrder[], watchlist: string[]): string[] {
  const out: string[] = []
  const add = (symbol: string) => {
    const s = symbol.trim().toUpperCase()
    if (s && !out.includes(s)) out.push(s)
  }
  orders.filter(isWorking).forEach((o) => add(o.symbol))
  watchlist.forEach(add)
  return out
}

export type LineKind = 'sell' | 'buy' | 'stop' | 'paid'

export interface WatchLine {
  kind: LineKind
  price: number
  label: string
  /** A Ladder Watch suggestion, not a working order. */
  suggested?: boolean
}

export const LINE_LABELS: Record<LineKind, string> = {
  sell: 'Sell',
  buy: 'Buy',
  stop: 'Stop',
  paid: 'Paid',
}

const STOP_TYPES = new Set(['SL', 'SL-M', 'TRAILING_STOP'])

/** The line one working order draws, or null for a market order (no price). */
export function lineFor(order: WatchOrder): WatchLine | null {
  const type = order.pricetype.toUpperCase()
  const isStop = STOP_TYPES.has(type)
  const at = (kind: LineKind, price: number) =>
    price > 0 ? { kind, price, label: LINE_LABELS[kind] } : null

  if (order.action.toUpperCase() === 'BUY') {
    // A stop buy waits for its trigger; a limit buy pays its limit.
    return at('buy', isStop ? order.trigger_price || order.price : order.price)
  }
  if (isStop) return at('stop', order.trigger_price || order.price)
  return at('sell', order.price)
}

/**
 * Every line for one stock, highest price first: its working orders, then what
 * was paid (the average cost across its positions) when it is held.
 */
export function watchLines(symbol: string, orders: WatchOrder[], positions: WatchPosition[]): WatchLine[] {
  const sym = symbol.toUpperCase()
  const lines: WatchLine[] = []
  for (const o of orders) {
    if (o.symbol.toUpperCase() !== sym || !isWorking(o)) continue
    const line = lineFor(o)
    if (line && !lines.some((l) => l.kind === line.kind && l.price === line.price)) lines.push(line)
  }

  let shares = 0
  let cost = 0
  for (const p of positions) {
    if (p.symbol.toUpperCase() !== sym || !p.quantity || !(p.average_price > 0)) continue
    shares += Math.abs(p.quantity)
    cost += Math.abs(p.quantity) * p.average_price
  }
  if (shares > 0) lines.push({ kind: 'paid', price: Math.round((cost / shares) * 100) / 100, label: LINE_LABELS.paid })

  return lines.sort((a, b) => b.price - a.price)
}

/** Yahoo's [UTC "YYYY-MM-DD HH:MM:SS", open, high, low, close, volume] rows. */
export type YahooBar = [string, number, number, number, number, number]

/** Closing prices as chart points on an Eastern-time axis, oldest first, one per time. */
export function barsToPoints(bars: YahooBar[]): { time: number; value: number }[] {
  const byTime = new Map<number, number>()
  for (const [stamp, , , , close] of bars) {
    const m = /^(\d{4})-(\d{2})-(\d{2}) (\d{2}):(\d{2}):(\d{2})$/.exec(stamp)
    if (!m || !Number.isFinite(close) || close <= 0) continue
    const utc = Date.UTC(+m[1], +m[2] - 1, +m[3], +m[4], +m[5], +m[6]) / 1000
    byTime.set(toEtSeconds(utc), close)
  }
  return [...byTime.entries()].sort((a, b) => a[0] - b[0]).map(([time, value]) => ({ time, value }))
}

/** The price range the chart must show: the prices and every line. */
export function rangeWithLines(
  min: number,
  max: number,
  lines: WatchLine[]
): { minValue: number; maxValue: number } {
  let lo = min
  let hi = max
  for (const l of lines) {
    lo = Math.min(lo, l.price)
    hi = Math.max(hi, l.price)
  }
  return { minValue: lo, maxValue: hi }
}

// ---------------------------------------------------------------------------
// Suggestions (decided 2026-12-04): a stop by the ladder's rule and the old
// high as the sell, for any stock on Ladder Watch.
//  - Owned, no stop and no sell: both, and a button that queues them as one
//    order (Alpaca won't take two separate sells for the same shares).
//  - Owned, one of them set: the missing line only, no button.
//  - Not owned: a ladder buy (today's price, the old-high sell and the stop),
//    and a button that queues it as one bracket buy.
// ---------------------------------------------------------------------------

export type SuggestionPlan =
  | { kind: 'protect'; shares: number; stop: number; sell: number | null }
  | { kind: 'missing'; stop: number | null; sell: number | null }
  | { kind: 'ladder-buy'; price: number; shares: number; stop: number; sell: number }
  | { kind: 'none'; why: string }

const usd = (n: number) => n.toLocaleString('en-US', { style: 'currency', currency: 'USD' })

/** Long shares owned in a stock, across its positions. */
export function sharesOwned(symbol: string, positions: WatchPosition[]): number {
  const sym = symbol.toUpperCase()
  return positions
    .filter((p) => p.symbol.toUpperCase() === sym && p.quantity > 0)
    .reduce((n, p) => n + p.quantity, 0)
}

/** What Ladder Watch suggests for one stock, given its working orders and shares. */
export function planSuggestion(
  symbol: string,
  orders: WatchOrder[],
  positions: WatchPosition[],
  s: LadderSuggestion
): SuggestionPlan {
  const sym = symbol.toUpperCase()
  const working = orders.filter((o) => o.symbol.toUpperCase() === sym && isWorking(o))
  const sells = working.filter((o) => o.action.toUpperCase() === 'SELL').map(lineFor)
  const hasStop = sells.some((l) => l?.kind === 'stop')
  const hasSell = sells.some((l) => l?.kind === 'sell')
  const owned = sharesOwned(sym, positions)

  if (owned > 0) {
    if (!hasStop && !hasSell) return { kind: 'protect', shares: owned, stop: s.stop_price, sell: s.sell_at }
    if (hasStop && hasSell) return { kind: 'none', why: `${sym} already has a working stop and sell.` }
    const stop = hasStop ? null : s.stop_price
    const sell = hasSell ? null : s.sell_at
    if (stop === null && sell === null) {
      return {
        kind: 'none',
        why: `${sym} already has a working stop, and it's at or above its 6-month high, so there's no sell to suggest.`,
      }
    }
    return { kind: 'missing', stop, sell }
  }

  if (working.some((o) => o.action.toUpperCase() === 'BUY')) {
    return { kind: 'none', why: `You already have a buy order working on ${sym}.` }
  }
  if (s.sell_at === null) {
    return {
      kind: 'none',
      why: `${sym} is at or above its 6-month high of ${usd(s.old_high)}, so there's no climb back to ride.`,
    }
  }
  return { kind: 'ladder-buy', price: s.price, shares: s.sizing?.shares ?? 0, stop: s.stop_price, sell: s.sell_at }
}

/** The plan's suggested lines, drawn apart from the working orders' lines. */
export function suggestedLines(plan: SuggestionPlan): WatchLine[] {
  const line = (kind: LineKind, price: number | null, label: string): WatchLine[] =>
    price !== null && price > 0 ? [{ kind, price, label, suggested: true }] : []
  switch (plan.kind) {
    case 'protect':
    case 'missing':
      return [...line('sell', plan.sell, 'Suggested sell'), ...line('stop', plan.stop, 'Suggested stop')]
    case 'ladder-buy':
      return [
        ...line('sell', plan.sell, 'Suggested sell'),
        ...line('buy', plan.price, 'Suggested buy'),
        ...line('stop', plan.stop, 'Suggested stop'),
      ]
    case 'none':
      return []
  }
}

/** Which ladder rules a stock misses, in plain words; empty when it meets them all. */
export function missedRules(s: LadderSuggestion): string[] {
  const out: string[] = []
  if (!s.fell_enough) out.push(`it fell ${s.fell_pct}% from its high, not 15%`)
  if (!s.room_left) out.push(`it's ${s.below_old_high_pct}% below its high, less than 10%`)
  if (!s.turned_up) out.push("it hasn't climbed back above its 20-day average in the last 2 weeks")
  return out
}

export const shortDate = (iso: string) => {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso)
  if (!m) return iso
  return new Date(Date.UTC(+m[1], +m[2] - 1, +m[3], 12)).toLocaleDateString('en-US', {
    timeZone: 'UTC',
    month: 'short',
    day: 'numeric',
  })
}

/** What the suggestion's price is: the broker's latest trade or the last close. */
export function priceBasis(s: LadderSuggestion): string {
  return s.price_is_live ? 'the latest trade' : 'the last close'
}

/** Why the stop sits where it does, as one sentence. */
export function stopWhy(s: LadderSuggestion): string {
  // The no-swing reason already says how far below the price it is.
  if (/^\d+(\.\d+)?% /.test(s.stop_reason)) return `The stop is ${s.stop_reason}.`
  return `The stop is ${s.stop_pct.toFixed(1)}% below ${priceBasis(s)}: ${s.stop_reason}.`
}

/** An error from the app's backend without its "Internal error: Provider error: …" prefixes. */
export function plainError(e: unknown): string {
  const raw = e instanceof Error ? e.message : String(e)
  return raw.replace(/^(?:[A-Za-z]+(?: [A-Za-z]+)? error: )+/, '') || raw
}

let nextId = 0
const newId = (symbol: string) => `ladder-watch-${symbol}-${Date.now()}-${nextId++}`

/**
 * The order the "protect" button queues: a limit sell at the old high with the
 * stop riding along (one OCO order), or the stop alone when there's no sell.
 */
export function protectOrder(
  symbol: string,
  exchange: string,
  plan: Extract<SuggestionPlan, { kind: 'protect' }>,
  s: LadderSuggestion
): OrderRecommendation {
  const base = {
    id: newId(symbol),
    symbol: symbol.toUpperCase(),
    exchange,
    side: 'SELL' as const,
    quantity: plan.shares,
    product: 'CNC' as const,
    validity: 'GTC' as const,
    source: 'ladder-watch' as const,
  }
  if (plan.sell !== null) {
    return {
      ...base,
      orderType: 'LIMIT',
      price: plan.sell,
      stopLoss: plan.stop,
      rationale: `Sells at ${usd(plan.sell)}, its 6-month high from ${shortDate(s.old_high_date)}, or at the ${usd(plan.stop)} stop if it falls first. ${stopWhy(s)}`,
    }
  }
  return {
    ...base,
    orderType: 'SL-M',
    price: 0,
    triggerPrice: plan.stop,
    rationale: `Sells if it falls to ${usd(plan.stop)}. It's at or above its 6-month high, so there's no sell point. ${stopWhy(s)}`,
  }
}

/** The bracket buy the "ladder buy" button queues: buy now, sell at the old high, stop below. */
export function ladderBuyOrder(
  symbol: string,
  exchange: string,
  plan: Extract<SuggestionPlan, { kind: 'ladder-buy' }>,
  s: LadderSuggestion
): OrderRecommendation {
  return {
    id: newId(symbol),
    symbol: symbol.toUpperCase(),
    exchange,
    side: 'BUY',
    quantity: plan.shares,
    orderType: 'LIMIT',
    product: 'CNC',
    price: plan.price,
    stopLoss: plan.stop,
    takeProfit: plan.sell,
    validity: 'GTC',
    source: 'ladder-watch',
    rationale: `${symbol.toUpperCase()} fell ${s.fell_pct}% from its ${usd(plan.sell)} high on ${shortDate(s.old_high_date)}; this sells at that old high, or at the stop if it falls. ${stopWhy(s)}`,
  }
}

/** The exchange an order for this stock goes to: from its positions or its orders. */
export function knownExchange(symbol: string, orders: WatchOrder[], positions: WatchPosition[]): string | null {
  const sym = symbol.toUpperCase()
  const from = [...positions, ...orders].find((x) => x.symbol.toUpperCase() === sym && x.exchange)
  return from?.exchange ?? null
}

/** A typed symbol, cleaned up, or null when it can't be a stock symbol. */
export function cleanSymbol(raw: string): string | null {
  const s = raw.trim().toUpperCase()
  return /^[A-Z][A-Z0-9.-]{0,9}$/.test(s) ? s : null
}
