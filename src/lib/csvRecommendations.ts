import { hasAttachedStop } from '@/lib/orderExplain'
import type { OrderRecommendation } from '@/types/actionQueue'

const HEADER = 'symbol,exchange,side,quantity,price,stop,rationale'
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
 * The stop price for the `stop` column: a buy's attached stop, or a stop
 * order's trigger. Empty when there is none (trailing stops have no fixed price).
 */
function stopField(item: OrderRecommendation): string {
  if (hasAttachedStop(item)) return (item.stopLoss ?? 0) > 0 ? (item.stopLoss as number).toFixed(2) : ''
  if ((item.orderType === 'SL' || item.orderType === 'SL-M') && (item.triggerPrice ?? 0) > 0) {
    return (item.triggerPrice as number).toFixed(2)
  }
  return ''
}

/**
 * Format a list of order recommendations as RFC 4180 CSV.
 * Always returns the header row; each item contributes one data row.
 * Price and stop are always rendered with two decimal places.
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
      item.rationale,
    ].map(escapeCsvField)
    return fields.join(',')
  })

  return [HEADER, ...rows].join(ROW_TERMINATOR) + ROW_TERMINATOR
}
