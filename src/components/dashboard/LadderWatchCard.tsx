import {
  ColorType,
  createChart,
  type IChartApi,
  LineSeries,
  LineStyle,
  type UTCTimestamp,
} from 'lightweight-charts'
import { Eye, Loader2, Plus, X } from 'lucide-react'
import { type KeyboardEvent, type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import {
  fundsCommands,
  type LadderSuggestion,
  ladderWatchCommands,
  providerCommands,
} from '@/api/tauri-client'
import { tradingApi } from '@/api/trading'
import { Button } from '@/components/ui/button'
import { Card, CardContent } from '@/components/ui/card'
import { formatUSD } from '@/lib/format'
import {
  barsToPoints,
  cleanSymbol,
  knownExchange,
  type LineKind,
  ladderBuyOrder,
  missedRules,
  plainError,
  planSuggestion,
  priceBasis,
  protectOrder,
  rangeWithLines,
  type SuggestionPlan,
  shortDate,
  stopWhy,
  suggestedLines,
  type WatchLine,
  type WatchOrder,
  type WatchPosition,
  watchLines,
  watchSymbols,
} from '@/lib/ladderWatch'
import { tradedAt } from '@/lib/orderExplain'
import { cn } from '@/lib/utils'
import { useActionQueueStore } from '@/stores/actionQueueStore'
import { useThemeStore } from '@/stores/themeStore'
import type { OrderRecommendation } from '@/types/actionQueue'

// Yahoo interval/range pairs behind each toggle.
const RANGES = [
  { key: '1D', interval: '5m', range: '1d', refreshMs: 60_000 },
  { key: '1M', interval: '1d', range: '1mo', refreshMs: 300_000 },
  { key: '1Y', interval: '1d', range: '1y', refreshMs: 600_000 },
] as const
type RangeKey = (typeof RANGES)[number]['key']

/** How often open orders are re-read, so a filled or new order shows up. */
const ORDERS_POLL_MS = 30_000

/** How often the suggestion is re-read, so it follows the latest trade. */
const SUGGESTION_POLL_MS = 60_000

const LINE_COLORS: Record<LineKind, string> = {
  sell: '#22c55e',
  buy: '#3b82f6',
  stop: '#ef4444',
  paid: '#f59e0b',
}

/** Suggested lines: the same colors, lighter, so they read as "not placed". */
const SUGGESTED_COLORS: Record<LineKind, string> = {
  sell: 'rgba(34, 197, 94, 0.6)',
  buy: 'rgba(59, 130, 246, 0.6)',
  stop: 'rgba(239, 68, 68, 0.6)',
  paid: 'rgba(245, 158, 11, 0.6)',
}

const lineColor = (l: WatchLine) => (l.suggested ? SUGGESTED_COLORS : LINE_COLORS)[l.kind]

const toggleClass = (active: boolean) =>
  cn(
    'h-7 rounded-md px-3 text-xs font-medium transition-colors',
    active ? 'bg-primary text-primary-foreground' : 'text-muted-foreground hover:text-foreground'
  )

type PriceState = 'loading' | 'ready' | 'error'

/** The picked stock's suggestion, as last read. */
type SuggestionLoad =
  | { status: 'loading'; symbol: string }
  | { status: 'ready'; symbol: string; data: LadderSuggestion; cash: number | null }
  | { status: 'error'; symbol: string; message: string }

/**
 * One stock's price with a line at each of its open order prices and at what
 * was paid for it, plus a suggested stop and sell by the ladder's rules. The
 * buttons are the stocks with open orders, then Ladder Watch's own list.
 */
export function LadderWatchCard({ positions }: { positions: WatchPosition[] }) {
  const { mode } = useThemeStore()
  const isDark = mode === 'dark'

  const [orders, setOrders] = useState<WatchOrder[]>([])
  const [ladderList, setLadderList] = useState<string[]>([])
  const [listsLoaded, setListsLoaded] = useState(false)
  const [picked, setPicked] = useState<string | null>(null)
  const [rangeKey, setRangeKey] = useState<RangeKey>('1D')
  const [points, setPoints] = useState<{ time: number; value: number }[]>([])
  const [priceState, setPriceState] = useState<PriceState>('loading')
  const [retry, setRetry] = useState(0)

  const [adding, setAdding] = useState(false)
  const [draft, setDraft] = useState('')
  const [listBusy, setListBusy] = useState(false)
  const [listError, setListError] = useState<string | null>(null)

  const [suggestion, setSuggestion] = useState<SuggestionLoad | null>(null)
  const [suggestionRetry, setSuggestionRetry] = useState(0)
  const [queueing, setQueueing] = useState(false)

  const containerRef = useRef<HTMLDivElement>(null)
  const chartRef = useRef<IChartApi | null>(null)

  const range = RANGES.find((r) => r.key === rangeKey) ?? RANGES[0]

  const loadOrders = useCallback(async () => {
    try {
      const res = await tradingApi.getOrders('')
      if (res.status === 'success' && res.data) setOrders(res.data.orders as WatchOrder[])
    } catch {
      // transient; keep the last known orders
    }
  }, [])

  // Open orders (polled) and Ladder Watch's own list (read once).
  useEffect(() => {
    let cancelled = false
    Promise.allSettled([
      loadOrders(),
      ladderWatchCommands.getSymbols().then((items) => {
        if (!cancelled) setLadderList(items.map((i) => i.symbol))
      }),
    ]).finally(() => {
      if (!cancelled) setListsLoaded(true)
    })
    const id = setInterval(loadOrders, ORDERS_POLL_MS)
    return () => {
      cancelled = true
      clearInterval(id)
    }
  }, [loadOrders])

  const symbols = useMemo(() => watchSymbols(orders, ladderList), [orders, ladderList])
  const active = picked && symbols.includes(picked) ? picked : (symbols[0] ?? null)

  // The picked stock's suggestion: the broker's latest trade sets the stop,
  // and the available cash sizes a ladder buy. Re-read every minute.
  useEffect(() => {
    if (!active) return
    let cancelled = false
    setSuggestion({ status: 'loading', symbol: active })
    const load = async () => {
      const cash = await fundsCommands
        .getFunds()
        .then((f) => f.available_cash)
        .catch(() => null)
      try {
        const data = await providerCommands.getLadderSuggestion(active, cash)
        if (!cancelled) setSuggestion({ status: 'ready', symbol: active, data, cash })
      } catch (e) {
        // A failed refresh keeps the suggestion already shown.
        if (!cancelled) {
          setSuggestion((prev) =>
            prev?.status === 'ready' && prev.symbol === active
              ? prev
              : { status: 'error', symbol: active, message: plainError(e) }
          )
        }
      }
    }
    load()
    const id = setInterval(load, SUGGESTION_POLL_MS)
    return () => {
      cancelled = true
      clearInterval(id)
    }
  }, [active, suggestionRetry])

  const current = suggestion && suggestion.symbol === active ? suggestion : null
  const ready = current?.status === 'ready' ? current : null
  const plan: SuggestionPlan | null =
    active && ready ? planSuggestion(active, orders, positions, ready.data) : null

  // Positions change with every price tick and orders on every poll; the
  // chart is rebuilt only when a line itself changes.
  const orderLinesKey = JSON.stringify(active ? watchLines(active, orders, positions) : [])
  const suggestedKey = JSON.stringify(plan ? suggestedLines(plan) : [])
  const orderLines = useMemo(() => JSON.parse(orderLinesKey) as WatchLine[], [orderLinesKey])
  const suggested = useMemo(() => JSON.parse(suggestedKey) as WatchLine[], [suggestedKey])
  const lines = useMemo(() => [...orderLines, ...suggested], [orderLines, suggested])

  // The picked stock's prices for the picked range, refreshed on an interval.
  useEffect(() => {
    if (!active) return
    let cancelled = false
    setPoints([])
    setPriceState('loading')
    const load = async () => {
      try {
        const bars = await providerCommands.getYahooHistorical(active, range.interval, range.range)
        if (cancelled) return
        setPoints(barsToPoints(bars))
        setPriceState('ready')
      } catch {
        // A failed refresh keeps the prices already shown.
        if (!cancelled) setPriceState((s) => (s === 'ready' ? 'ready' : 'error'))
      }
    }
    load()
    const id = setInterval(load, range.refreshMs)
    return () => {
      cancelled = true
      clearInterval(id)
    }
  }, [active, range.interval, range.range, range.refreshMs, retry])

  // Build / rebuild the chart with its order lines and suggested lines.
  useEffect(() => {
    const container = containerRef.current
    if (!container || points.length === 0) return
    const chart = createChart(container, {
      width: container.offsetWidth || 600,
      height: 220,
      layout: {
        background: { type: ColorType.Solid, color: 'transparent' },
        textColor: isDark ? '#a6adbb' : '#64748b',
      },
      grid: { vertLines: { visible: false }, horzLines: { visible: false } },
      rightPriceScale: { borderVisible: false },
      timeScale: { borderVisible: false, timeVisible: rangeKey === '1D', secondsVisible: false },
      crosshair: { horzLine: { visible: true }, vertLine: { visible: true } },
      handleScroll: false,
      handleScale: false,
    })
    const series = chart.addSeries(LineSeries, {
      color: isDark ? '#e5e7eb' : '#0f172a',
      lineWidth: 2,
      priceLineVisible: false,
      // Keep every line on screen, however far it is from today's price.
      autoscaleInfoProvider: (original: () => { priceRange: { minValue: number; maxValue: number } } | null) => {
        const res = original()
        if (!res) return res
        return {
          ...res,
          priceRange: rangeWithLines(res.priceRange.minValue, res.priceRange.maxValue, lines),
        }
      },
    })
    series.setData(points.map((p) => ({ time: p.time as UTCTimestamp, value: p.value })))
    for (const line of lines) {
      series.createPriceLine({
        price: line.price,
        color: lineColor(line),
        lineWidth: 1,
        lineStyle: line.suggested ? LineStyle.Dotted : LineStyle.Dashed,
        axisLabelVisible: true,
        title: line.label,
      })
    }
    chart.timeScale().fitContent()
    chartRef.current = chart

    const ro = new ResizeObserver(() => {
      if (container.offsetWidth > 0) chart.applyOptions({ width: container.offsetWidth })
    })
    ro.observe(container)
    return () => {
      ro.disconnect()
      chart.remove()
      chartRef.current = null
    }
  }, [points, lines, isDark, rangeKey])

  const addSymbol = async () => {
    const typed = draft.trim()
    if (!typed) {
      setAdding(false)
      setListError(null)
      return
    }
    const symbol = cleanSymbol(typed)
    if (!symbol) {
      setListError(`"${typed}" isn't a stock symbol.`)
      return
    }
    setListBusy(true)
    try {
      const item = await ladderWatchCommands.add(symbol)
      setLadderList((list) => [item.symbol, ...list.filter((s) => s !== item.symbol)])
      setPicked(item.symbol)
      setAdding(false)
      setDraft('')
      setListError(null)
    } catch (e) {
      setListError(`Couldn't add ${symbol}: ${plainError(e)}`)
    } finally {
      setListBusy(false)
    }
  }

  const removeSymbol = async (symbol: string) => {
    setListBusy(true)
    try {
      await ladderWatchCommands.remove(symbol)
      setLadderList((list) => list.filter((s) => s !== symbol))
      setListError(null)
    } catch (e) {
      setListError(`Couldn't remove ${symbol}: ${plainError(e)}`)
    } finally {
      setListBusy(false)
    }
  }

  const onDraftKey = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Enter') {
      e.preventDefault()
      void addSymbol()
    } else if (e.key === 'Escape') {
      e.preventDefault()
      setAdding(false)
      setDraft('')
      setListError(null)
    }
  }

  const review = (order: OrderRecommendation) => {
    setQueueing(true)
    useActionQueueStore
      .getState()
      .setItemsAndOpenWithFundsCheck([order])
      .catch((e) => toast.error(`Couldn't open Review Recommendations: ${plainError(e)}`))
      .finally(() => setQueueing(false))
  }

  const last = points[points.length - 1]?.value

  return (
    <Card>
      <CardContent className="pt-6">
        <div className="flex flex-col gap-4 sm:flex-row sm:items-start sm:justify-between">
          <div className="min-w-0 space-y-3">
            <div className="flex items-center gap-2 text-sm text-muted-foreground">
              <Eye className="h-4 w-4 text-primary" />
              Ladder Watch
            </div>
            {listsLoaded && (
              <div className="flex flex-wrap gap-1" role="group" aria-label="Stock to chart">
                {symbols.map((s) => {
                  const removable = ladderList.includes(s)
                  return (
                    <span key={s} className="inline-flex h-7 overflow-hidden rounded-md border border-border">
                      <button
                        type="button"
                        aria-pressed={s === active}
                        onClick={() => setPicked(s)}
                        className={cn(toggleClass(s === active), removable && 'rounded-r-none')}
                      >
                        {s}
                      </button>
                      {removable && (
                        <button
                          type="button"
                          aria-label={`Remove ${s} from Ladder Watch`}
                          title={`Remove ${s} from Ladder Watch`}
                          disabled={listBusy}
                          onClick={() => void removeSymbol(s)}
                          className="flex h-7 w-7 items-center justify-center border-l border-border text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:cursor-not-allowed disabled:opacity-50"
                        >
                          <X className="h-3 w-3" />
                        </button>
                      )}
                    </span>
                  )
                })}
                {adding ? (
                  <input
                    // biome-ignore lint/a11y/noAutofocus: opened by the user's own click on Add
                    autoFocus
                    aria-label="Stock symbol to add"
                    placeholder="Symbol"
                    value={draft}
                    disabled={listBusy}
                    onChange={(e) => setDraft(e.target.value.toUpperCase())}
                    onKeyDown={onDraftKey}
                    onBlur={() => {
                      if (!draft.trim()) {
                        setAdding(false)
                        setListError(null)
                      }
                    }}
                    className="h-7 w-24 rounded-md border border-primary bg-transparent px-2 font-mono text-xs uppercase outline-none ring-1 ring-primary placeholder:normal-case placeholder:text-muted-foreground"
                  />
                ) : (
                  <button
                    type="button"
                    onClick={() => {
                      setAdding(true)
                      setListError(null)
                    }}
                    className="inline-flex h-7 items-center gap-1 rounded-md border border-dashed border-border px-3 text-xs font-medium text-muted-foreground transition-colors hover:text-foreground"
                  >
                    <Plus className="h-3 w-3" />
                    Add
                  </button>
                )}
              </div>
            )}
            {listError && <p className="text-xs font-semibold text-destructive">{listError}</p>}
          </div>
          <div className="flex h-8 shrink-0 items-center gap-1 rounded-lg border border-border p-0.5">
            {RANGES.map((r) => (
              <button
                key={r.key}
                type="button"
                aria-pressed={rangeKey === r.key}
                onClick={() => setRangeKey(r.key)}
                className={toggleClass(rangeKey === r.key)}
              >
                {r.key}
              </button>
            ))}
          </div>
        </div>

        {active && last !== undefined && (
          <div className="mt-3 text-sm">
            <span className="font-semibold">{active}</span>{' '}
            <span className="font-mono tabular-nums">{formatUSD(last)}</span>
          </div>
        )}

        <div className="relative mt-3 h-[220px]">
          {!listsLoaded ? (
            <div className="flex h-full items-center justify-center text-muted-foreground">
              <Loader2 className="h-5 w-5 animate-spin" />
            </div>
          ) : !active ? (
            <div className="flex h-full items-center justify-center px-4 text-center text-sm text-muted-foreground">
              Nothing to watch yet. Use Add to put a stock here; stocks with open orders show up on their own.
            </div>
          ) : priceState === 'loading' ? (
            <div className="flex h-full items-center justify-center text-muted-foreground">
              <Loader2 className="h-5 w-5 animate-spin" />
            </div>
          ) : priceState === 'error' ? (
            <div className="flex h-full flex-col items-center justify-center gap-3 rounded-lg border border-destructive/50">
              <p className="text-sm text-destructive">Couldn&apos;t load {active}&apos;s prices.</p>
              <Button variant="outline" size="sm" className="h-8" onClick={() => setRetry((n) => n + 1)}>
                Retry
              </Button>
            </div>
          ) : points.length === 0 ? (
            <div className="flex h-full items-center justify-center text-sm text-muted-foreground">
              No prices for {active} in this range yet.
            </div>
          ) : (
            <div ref={containerRef} data-testid="ladder-watch-chart" className="absolute inset-0" />
          )}
        </div>

        {active && (
          <div data-testid="ladder-watch-lines" className="mt-3 flex flex-wrap gap-x-4 gap-y-1 text-xs">
            {orderLines.length === 0 && (
              <span className="text-muted-foreground">No open orders or shares in {active}.</span>
            )}
            {lines.map((l) => (
              <span key={`${l.suggested ? 's' : 'o'}-${l.kind}-${l.price}`} className="flex items-center gap-1.5">
                {l.suggested ? (
                  <span className="w-3 border-t-2 border-dotted" style={{ borderColor: lineColor(l) }} />
                ) : (
                  <span className="h-0.5 w-3" style={{ backgroundColor: lineColor(l) }} />
                )}
                <span className="text-muted-foreground">{l.label}</span>
                <span className="font-mono tabular-nums">{formatUSD(l.price)}</span>
              </span>
            ))}
          </div>
        )}

        {active && current && (
          <SuggestionPanel
            symbol={active}
            load={current}
            plan={plan}
            // Like the AI's orders, "US" when unknown: Alpaca places by symbol alone.
            exchange={knownExchange(active, orders, positions) ?? ready?.data.exchange ?? 'US'}
            queueing={queueing}
            onRetry={() => setSuggestionRetry((n) => n + 1)}
            onReview={review}
          />
        )}
      </CardContent>
    </Card>
  )
}

/** One suggested price: what it is, the price, and why. */
function PlanRow({ label, price, kind, why }: { label: string; price: number; kind: LineKind; why: string }) {
  return (
    <div className="flex flex-wrap items-baseline gap-x-2">
      <span className="w-16 shrink-0 text-xs font-semibold text-muted-foreground">{label}</span>
      <span className="font-mono text-sm font-semibold tabular-nums" style={{ color: LINE_COLORS[kind] }}>
        {formatUSD(price)}
      </span>
      <span className="text-xs text-muted-foreground">{why}</span>
    </div>
  )
}

const pct = (n: number) => `${n.toFixed(1)}%`

/**
 * The suggestion under the chart: the prices and why, and a button that puts
 * the order into Review Recommendations (nothing is placed from here).
 */
function SuggestionPanel({
  symbol,
  load,
  plan,
  exchange,
  queueing,
  onRetry,
  onReview,
}: {
  symbol: string
  load: SuggestionLoad
  plan: SuggestionPlan | null
  exchange: string
  queueing: boolean
  onRetry: () => void
  onReview: (order: OrderRecommendation) => void
}) {
  if (load.status === 'loading') {
    return (
      <div data-testid="ladder-suggestion" className="mt-3 space-y-2 rounded-lg border border-dashed border-border p-4">
        <div className="h-3 w-40 animate-pulse rounded bg-muted" />
        <div className="h-4 w-full animate-pulse rounded bg-muted" />
        <div className="h-4 w-3/4 animate-pulse rounded bg-muted" />
      </div>
    )
  }
  if (load.status === 'error') {
    return (
      <div
        data-testid="ladder-suggestion"
        className="mt-3 flex flex-wrap items-center justify-between gap-3 rounded-lg border border-destructive/50 p-4"
      >
        <p className="text-sm text-destructive">
          Couldn&apos;t work out a suggestion for {symbol}: {load.message}
        </p>
        <Button variant="outline" size="sm" className="h-8" onClick={onRetry}>
          Retry
        </Button>
      </div>
    )
  }
  if (!plan) return null

  const s = load.data
  const tradeTime = s.price_is_live && s.price_at ? tradedAt(s.price_at) : ''
  const basis = `Set from ${priceBasis(s)}, ${formatUSD(s.price)}${tradeTime}.`
  const sellWhy = `its 6-month high from ${shortDate(s.old_high_date)}, ${pct(s.rise_to_old_high_pct)} above ${formatUSD(s.price)}.`

  let body: ReactNode = null
  let button: { label: string; order: OrderRecommendation | null; blocked: string | null } | null = null
  let note: string | null = null

  switch (plan.kind) {
    case 'protect': {
      body = (
        <>
          {plan.sell !== null && <PlanRow label="Sell at" price={plan.sell} kind="sell" why={sellWhy} />}
          <PlanRow label="Stop at" price={plan.stop} kind="stop" why={stopWhy(s)} />
          <p className="text-xs text-muted-foreground">
            Your {plan.shares} {plan.shares === 1 ? 'share' : 'shares'}:{' '}
            {plan.sell !== null && (
              <>
                <span className="font-mono tabular-nums">{formatUSD(plan.shares * plan.sell)}</span> if it sells,{' '}
              </>
            )}
            <span className="font-mono tabular-nums">{formatUSD(plan.shares * plan.stop)}</span> if the stop sells.
          </p>
        </>
      )
      note =
        plan.sell !== null
          ? 'One order: whichever price is reached first sells your shares, and the other is cancelled.'
          : `It's at or above its 6-month high of ${formatUSD(s.old_high)}, so there's no sell to suggest.`
      button = {
        label: plan.sell !== null ? 'Review stop and sell' : 'Review stop',
        order: protectOrder(symbol, exchange, plan, s),
        blocked: null,
      }
      break
    }
    case 'missing': {
      const working = plan.stop === null ? 'stop' : 'sell'
      body = (
        <>
          {plan.sell !== null && <PlanRow label="Sell at" price={plan.sell} kind="sell" why={sellWhy} />}
          {plan.stop !== null && <PlanRow label="Stop at" price={plan.stop} kind="stop" why={stopWhy(s)} />}
        </>
      )
      note = `No button: ${symbol} already has a working ${working}, and the broker won't take a second sell order on the same shares.`
      break
    }
    case 'ladder-buy': {
      const sizing = s.sizing
      const rules = missedRules(s)
      body = (
        <>
          <PlanRow
            label="Buy"
            price={plan.price}
            kind="buy"
            why={
              plan.shares > 0 && sizing
                ? `${plan.shares} ${plan.shares === 1 ? 'share' : 'shares'}, ${formatUSD(sizing.cost)}${
                    load.cash !== null ? ` of your ${formatUSD(load.cash)} available cash` : ''
                  }.`
                : `At ${priceBasis(s)}.`
            }
          />
          <PlanRow
            label="Sell at"
            price={plan.sell}
            kind="sell"
            why={`${sellWhy}${plan.shares > 0 && sizing ? ` Gain: ${formatUSD(sizing.gain_at_sell)}.` : ''}`}
          />
          <PlanRow
            label="Stop at"
            price={plan.stop}
            kind="stop"
            why={`${stopWhy(s)}${plan.shares > 0 && sizing ? ` Loss: ${formatUSD(sizing.loss_at_stop)}.` : ''}`}
          />
          <p className={cn('text-xs', rules.length === 0 ? 'text-foreground' : 'text-muted-foreground')}>
            {rules.length === 0 ? 'Meets your ladder rules.' : `Doesn't meet your ladder rules: ${rules.join('; ')}.`}
          </p>
        </>
      )
      note = `One order: buys at ${formatUSD(plan.price)} or less; once it fills, the sell and the stop wait, and whichever is reached first cancels the other.`
      const blocked =
        plan.shares > 0
          ? null
          : load.cash === null
            ? "Couldn't read your available cash, so the buy can't be sized."
            : `Your available cash, ${formatUSD(load.cash)}, doesn't buy one share at ${formatUSD(plan.price)}.`
      button = {
        label: 'Review ladder buy',
        order: plan.shares > 0 ? ladderBuyOrder(symbol, exchange, plan, s) : null,
        blocked,
      }
      break
    }
    case 'none':
      body = <p className="text-sm text-muted-foreground">{plan.why}</p>
      break
  }

  return (
    <div data-testid="ladder-suggestion" className="mt-3 space-y-2 rounded-lg border border-dashed border-border p-4">
      <div className="flex flex-wrap items-baseline gap-x-2">
        <span className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">Suggested</span>
        <span className="text-xs text-muted-foreground">{basis}</span>
      </div>
      {body}
      {(note || button) && (
        <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
          <p className="min-w-0 flex-1 text-xs text-muted-foreground">{button?.blocked ?? note}</p>
          {button && (
            <Button
              size="sm"
              className="h-8 shrink-0"
              disabled={!button.order || queueing}
              onClick={() => button.order && onReview(button.order)}
            >
              {queueing && <Loader2 className="mr-1 h-3 w-3 animate-spin" />}
              {button.label}
            </Button>
          )}
        </div>
      )}
    </div>
  )
}
