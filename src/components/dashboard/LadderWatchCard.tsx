import { invoke } from '@tauri-apps/api/core'
import {
  ColorType,
  createChart,
  type IChartApi,
  LineSeries,
  LineStyle,
  type UTCTimestamp,
} from 'lightweight-charts'
import { Eye, Loader2 } from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { providerCommands } from '@/api/tauri-client'
import { tradingApi } from '@/api/trading'
import { Button } from '@/components/ui/button'
import { Card, CardContent } from '@/components/ui/card'
import { formatUSD } from '@/lib/format'
import {
  barsToPoints,
  type LineKind,
  rangeWithLines,
  type WatchLine,
  type WatchOrder,
  type WatchPosition,
  watchLines,
  watchSymbols,
} from '@/lib/ladderWatch'
import { cn } from '@/lib/utils'
import { useThemeStore } from '@/stores/themeStore'

// Yahoo interval/range pairs behind each toggle.
const RANGES = [
  { key: '1D', interval: '5m', range: '1d', refreshMs: 60_000 },
  { key: '1M', interval: '1d', range: '1mo', refreshMs: 300_000 },
  { key: '1Y', interval: '1d', range: '1y', refreshMs: 600_000 },
] as const
type RangeKey = (typeof RANGES)[number]['key']

/** How often open orders are re-read, so a filled or new order shows up. */
const ORDERS_POLL_MS = 30_000

const LINE_COLORS: Record<LineKind, string> = {
  sell: '#22c55e',
  buy: '#3b82f6',
  stop: '#ef4444',
  paid: '#f59e0b',
}

const toggleClass = (active: boolean) =>
  cn(
    'h-7 rounded-md px-3 text-xs font-medium transition-colors',
    active ? 'bg-primary text-primary-foreground' : 'text-muted-foreground hover:text-foreground'
  )

type PriceState = 'loading' | 'ready' | 'error'

/**
 * One stock's price with a line at each of its open order prices and at what
 * was paid for it. The buttons are the stocks with open orders, then the
 * watchlist.
 */
export function LadderWatchCard({ positions }: { positions: WatchPosition[] }) {
  const { mode } = useThemeStore()
  const isDark = mode === 'dark'

  const [orders, setOrders] = useState<WatchOrder[]>([])
  const [watchlist, setWatchlist] = useState<string[]>([])
  const [listsLoaded, setListsLoaded] = useState(false)
  const [picked, setPicked] = useState<string | null>(null)
  const [rangeKey, setRangeKey] = useState<RangeKey>('1D')
  const [points, setPoints] = useState<{ time: number; value: number }[]>([])
  const [priceState, setPriceState] = useState<PriceState>('loading')
  const [retry, setRetry] = useState(0)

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

  // Open orders (polled) and the watchlist (read once).
  useEffect(() => {
    let cancelled = false
    Promise.allSettled([
      loadOrders(),
      invoke<{ symbol: string }[]>('get_watchlist_symbols').then((items) => {
        if (!cancelled) setWatchlist(items.map((i) => i.symbol))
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

  const symbols = useMemo(() => watchSymbols(orders, watchlist), [orders, watchlist])
  const active = picked && symbols.includes(picked) ? picked : (symbols[0] ?? null)
  // Positions change with every price tick and orders on every poll; the
  // chart is rebuilt only when a line itself changes.
  const linesKey = JSON.stringify(active ? watchLines(active, orders, positions) : [])
  const lines = useMemo(() => JSON.parse(linesKey) as WatchLine[], [linesKey])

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

  // Build / rebuild the chart with its order lines.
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
      // Keep every order line on screen, however far it is from today's price.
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
        color: LINE_COLORS[line.kind],
        lineWidth: 1,
        lineStyle: LineStyle.Dashed,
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
            {symbols.length > 0 && (
              <div className="flex flex-wrap gap-1" role="group" aria-label="Stock to chart">
                {symbols.map((s) => (
                  <button
                    key={s}
                    type="button"
                    aria-pressed={s === active}
                    onClick={() => setPicked(s)}
                    className={cn(toggleClass(s === active), 'border border-border')}
                  >
                    {s}
                  </button>
                ))}
              </div>
            )}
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
              Nothing to watch yet. Stocks with open orders and your watchlist show up here.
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
            {lines.length === 0 ? (
              <span className="text-muted-foreground">No open orders or shares in {active}.</span>
            ) : (
              lines.map((l) => (
                <span key={`${l.kind}-${l.price}`} className="flex items-center gap-1.5">
                  <span className="h-0.5 w-3" style={{ backgroundColor: LINE_COLORS[l.kind] }} />
                  <span className="text-muted-foreground">{l.label}</span>
                  <span className="font-mono tabular-nums">{formatUSD(l.price)}</span>
                </span>
              ))
            )}
          </div>
        )}
      </CardContent>
    </Card>
  )
}
