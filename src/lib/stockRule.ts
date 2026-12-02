import { providerCommands, type StockRuleVerdict } from '@/api/tauri-client'
import { readHeldLongQty } from '@/lib/affordability'
import type { OrderRecommendation } from '@/types/actionQueue'

/**
 * Jason's stock rule on AI-suggested buys (decided 2026-12-02): no micro caps
 * (under $300 million), and nothing at $50 a share or less unless its 200-day
 * average is $100 or more. ETFs follow the price part only. Buys of symbols
 * already held are exempt. The facts and the judgment come from
 * src-tauri services/stock_rule.rs; this removes what it rejects.
 */

export const STOCK_RULE_SUMMARY =
  'no micro caps; nothing at $50 or below unless its 200-day average is $100 or more'

export interface StockRuleResult {
  items: OrderRecommendation[]
  /** What was removed and why, or null when nothing was. */
  notice: string | null
}

const isBuy = (item: OrderRecommendation) => item.side === 'BUY' && item.role !== 'cancel'

/**
 * Removes buys that break the rule. A removed buy inside a strategy group takes
 * its whole group with it, so nothing is sold to fund a buy that won't happen.
 * When the check can't run, the buys it covers are removed: the rule exists to
 * keep these out, not to wave them through.
 */
export async function applyStockRule(
  items: OrderRecommendation[],
  options: {
    /**
     * Shares held per symbol, which exempts their buys. Client screens pass the
     * scenario's holdings; without it, the user's own account is read.
     */
    held?: Record<string, number>
  } = {}
): Promise<StockRuleResult> {
  const buys = items.filter(isBuy)
  if (buys.length === 0) return { items, notice: null }

  // Holdings unknown (null) = treat nothing as held, so the rule still applies.
  const held = options.held
    ? Object.fromEntries(Object.entries(options.held).map(([s, q]) => [s.toUpperCase(), q]))
    : await readHeldLongQty()
  const covered = buys.filter((b) => !((held?.[b.symbol.toUpperCase()] ?? 0) > 0))
  if (covered.length === 0) return { items, notice: null }

  const symbols = [...new Set(covered.map((b) => b.symbol.toUpperCase()))]
  let verdicts: StockRuleVerdict[] = []
  try {
    verdicts = await providerCommands.checkStockRule(symbols)
  } catch {
    // Every covered symbol falls through to "couldn't be checked" below.
  }

  const reasons = new Map<string, string>()
  for (const symbol of symbols) {
    const verdict = verdicts.find((v) => v.symbol.toUpperCase() === symbol)
    if (!verdict) reasons.set(symbol, "couldn't be checked: the price lookup failed")
    else if (!verdict.allowed) reasons.set(symbol, verdict.reason ?? 'breaks the rule')
  }
  if (reasons.size === 0) return { items, notice: null }

  const removedBuys = new Set(covered.filter((b) => reasons.has(b.symbol.toUpperCase())))
  const removedGroups = new Set(
    [...removedBuys].flatMap((b) => (b.group ? [b.group] : []))
  )
  const kept = items.filter(
    (item) => !removedBuys.has(item) && !(item.group && removedGroups.has(item.group))
  )

  const list = [...reasons].map(([symbol, why]) => `${symbol} (${why})`).join('; ')
  const groups =
    removedGroups.size > 0
      ? ' A rotation built around a removed buy was removed whole, so nothing is sold for it.'
      : ''
  return {
    items: kept,
    notice: `Removed by your stock rule (${STOCK_RULE_SUMMARY}): ${list}.${groups}`,
  }
}

/** Joins notices that may be null into one, or null. */
export function joinNotices(...notices: (string | null)[]): string | null {
  const present = notices.filter((n): n is string => !!n)
  return present.length > 0 ? present.join(' ') : null
}
