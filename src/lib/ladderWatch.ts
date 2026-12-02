import { toEtSeconds } from '@/lib/chartTime'

/**
 * The Dashboard's Ladder Watch card (decided 2026-12-02): a price chart for one
 * stock at a time, picked from the stocks with open orders and the watchlist,
 * with a line at each of its order prices and at what was paid for it.
 */

/** The order fields the card reads (the frontend's mapped order book rows). */
export interface WatchOrder {
  symbol: string
  action: string
  pricetype: string
  price: number
  trigger_price: number
  order_status: string
}

/** The position fields the card reads. */
export interface WatchPosition {
  symbol: string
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

/** Stocks with working orders first (in book order), then the watchlist, each once. */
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
