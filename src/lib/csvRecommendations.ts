import { hasAttachedStop, hasAttachedTarget, isOcoSell } from '@/lib/orderExplain'
import type { OrderRecommendation } from '@/types/actionQueue'

const HEADER = 'symbol,exchange,side,quantity,price,stop,sell,rationale'
const ROW_TERMINATOR = '\r\n'

/**
 * Wraps a field in double quotes and doubles embedded quotes when the value
 * contains a comma, double quote, or newline. Per RFC 4180.
 * Empty strings pass through unquoted (rendered as an empty field).
 */
function escapeCsvField(value: string): string {
  if (value === '') return ''
  if (/[",\r\n]/.test(value)) {
    return `"${value.replace(/"/g, '""')}"`
  }
  return value
}

/**
 * The stop price for the `stop` column: a buy's attached stop, the stop paired
 * with a limit sell, or a stop order's trigger. Empty when there is none
 * (trailing stops have no fixed price).
 */
function stopField(item: OrderRecommendation): string {
  if (hasAttachedStop(item) || isOcoSell(item)) return (item.stopLoss ?? 0) > 0 ? (item.stopLoss as number).toFixed(2) : ''
  if ((item.orderType === 'SL' || item.orderType === 'SL-M') && (item.triggerPrice ?? 0) > 0) {
    return (item.triggerPrice as number).toFixed(2)
  }
  return ''
}

/**
 * The sell price for the `sell` column: a buy's attached sell (a ladder buy's
 * take-profit at the old high). Empty when there is none or it isn't priced yet.
 */
function sellField(item: OrderRecommendation): string {
  return hasAttachedTarget(item) && (item.takeProfit ?? 0) > 0 ? (item.takeProfit as number).toFixed(2) : ''
}

/**
 * Format a list of order recommendations as RFC 4180 CSV.
 * Always returns the header row; each item contributes one data row.
 * Price, stop and sell are always rendered with two decimal places.
 */
export function formatRecommendationsAsCsv(items: OrderRecommendation[]): string {
  const rows = items.map((item) => {
    const fields = [
      item.symbol,
      item.exchange,
      item.side,
      String(item.quantity),
      item.price.toFixed(2),
      stopField(item),
      sellField(item),
      item.rationale,
    ].map(escapeCsvField)
    return fields.join(',')
  })

  return [HEADER, ...rows].join(ROW_TERMINATOR) + ROW_TERMINATOR
}
