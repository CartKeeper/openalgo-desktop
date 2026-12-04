import { Check, Copy, Loader2, ShoppingCart, X } from 'lucide-react'
import { Fragment, useCallback, useEffect, useRef, useState } from 'react'
import { toast } from 'sonner'
import { emit } from '@tauri-apps/api/event'
import {
  fundsCommands,
  marketStatusCommands,
  type OrderRequest,
  orderCommands,
  providerCommands,
  quoteCommands,
  settingsCommands,
  type StrategyLeg,
} from '@/api/tauri-client'
import { type PlaceOrderRequest, tradingApi } from '@/api/trading'
import { reconcileRecommendationsWithAccount } from '@/lib/affordability'
import { capabilitiesFor } from '@/lib/brokerCapabilities'
import {
  attachedStopError,
  attachedTargetError,
  canAttachStop,
  cashLeftSentence,
  describeOrder,
  effectiveOrderLength,
  hasAttachedStop,
  hasAttachedTarget,
  isOcoSell,
  isSellStop,
  type LastTrade,
  ocoLine,
  ocoStopError,
  ORDER_LENGTH_LABELS,
  type OrderLength,
  sellStopPriceError,
  sendsAttachedStop,
  sendsAttachedTarget,
  sendsOcoStop,
  type StopSupport,
  stopLine,
  targetLine,
} from '@/lib/orderExplain'
import { needsLivePrice, priceScenarioItems } from '@/lib/scenarioPricing'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'
import { formatRecommendationsAsCsv } from '@/lib/csvRecommendations'
import { cn } from '@/lib/utils'
import { groupHeader, useActionQueueStore } from '@/stores/actionQueueStore'
import { useAuthStore } from '@/stores/authStore'
import type { BasketOrderResult, OrderRecommendation, StrategyLegResult } from '@/types/actionQueue'

const ORDER_TYPE_LABELS: Record<string, string> = {
  MARKET: 'Market',
  LIMIT: 'Limit',
  SL: 'Stop Loss Limit',
  'SL-M': 'Stop Loss Market',
  TRAILING_STOP: 'Trailing Stop',
}

/** How often the market clock is re-read while a gated batch sits in review. */
const MARKET_CLOCK_POLL_MS = 60_000

const toCents = (n: number | undefined) => Math.round((n ?? 0) * 100) / 100

/** Price, validity, trailing and attached stop/sell fields — identical on both placement paths. */
function orderTerms(item: OrderRecommendation, stopSupport: StopSupport) {
  const isTrailing = item.orderType === 'TRAILING_STOP'
  const stop = sendsAttachedStop(item, stopSupport)
  const target = sendsAttachedTarget(item, stopSupport)
  const oco = sendsOcoStop(item, stopSupport)
  return {
    price: item.orderType === 'MARKET' || isTrailing ? 0 : item.price,
    trigger_price: item.triggerPrice,
    validity: effectiveOrderLength(item, stopSupport),
    amo: false,
    trail_price: isTrailing ? item.trailPrice : undefined,
    trail_percent: isTrailing ? item.trailPercent : undefined,
    // A buy and its exits go as one order: "bracket" with a sell and a stop
    // (whichever fills first cancels the other), "oto" with just one. The
    // broker arms them once the buy fills.
    ...(stop || target
      ? {
          order_class: stop && target ? 'bracket' : 'oto',
          ...(target ? { take_profit_price: toCents(item.takeProfit) } : {}),
          ...(stop ? { stop_loss_price: toCents(item.stopLoss) } : {}),
        }
      : {}),
    // A limit sell of owned shares with a stop goes as one "oco" order: the
    // sell at its limit or the stop, whichever fills first cancels the other.
    ...(oco
      ? {
          order_class: 'oco',
          take_profit_price: toCents(item.price),
          stop_loss_price: toCents(item.stopLoss),
        }
      : {}),
  }
}

/** Ungrouped batches: the `tradingApi.placeBasketOrder` request shape. */
function toBasketRequest(item: OrderRecommendation, stopSupport: StopSupport): PlaceOrderRequest {
  return {
    symbol: item.symbol,
    exchange: item.exchange,
    action: item.side,
    product: item.product,
    pricetype: item.orderType,
    quantity: item.quantity,
    ...orderTerms(item, stopSupport),
  }
}

/** Grouped batches: one strategy leg per item, in item order. */
function buildStrategyLegs(items: OrderRecommendation[], stopSupport: StopSupport): StrategyLeg[] {
  return items.map((item) => {
    if (item.role === 'cancel') {
      return {
        group: item.group ?? null,
        role: 'cancel',
        symbol: item.symbol,
        cancel_order_id: item.cancelOrderId,
      }
    }
    const order: OrderRequest = {
      symbol: item.symbol,
      exchange: item.exchange,
      side: item.side,
      quantity: item.quantity,
      order_type: item.orderType,
      product: item.product,
      ...orderTerms(item, stopSupport),
    }
    return {
      group: item.group ?? null,
      role: item.role ?? 'standalone',
      symbol: item.symbol,
      order,
    }
  })
}

/** Strategy leg results in the shape the results view renders (`SYMBOL · role`). */
function legResultsToBasketResults(
  results: StrategyLegResult[],
  items: OrderRecommendation[]
): BasketOrderResult[] {
  return results.map((r) => ({
    symbol: `${r.symbol} · ${r.role}`,
    exchange: items.find((i) => i.symbol === r.symbol)?.exchange ?? '',
    orderId: r.order_id,
    success: r.success,
    message: r.message,
  }))
}

/** A sell that turns shares into cash (not a stop, not a cancel). */
const isLiquidatingSell = (item: OrderRecommendation) =>
  item.side === 'SELL' &&
  (item.orderType === 'MARKET' || item.orderType === 'LIMIT') &&
  item.role !== 'cancel'

interface MarketClockState {
  isOpen: boolean
  readFailed: boolean
}

/** One market-clock read; a failed read counts as closed. */
async function readMarketClock(): Promise<MarketClockState> {
  try {
    const clock = await marketStatusCommands.getMarketClock()
    return { isOpen: clock.is_open, readFailed: false }
  } catch {
    return { isOpen: false, readFailed: true }
  }
}

/**
 * Market-hours gate: while enabled, reads the market clock immediately and then
 * every 60 s. `recheck` reads it once more (used at the top of Place).
 * `marketClock` is null until the first read lands. The last-ISSUED read wins:
 * a slower, older read never overwrites a newer one.
 */
function useMarketGate(enabled: boolean) {
  const [marketClock, setMarketClock] = useState<MarketClockState | null>(null)
  // Sequence number of the most recently issued read (bumped on disable too,
  // so reads in flight when the gate turns off are ignored).
  const latestRead = useRef(0)

  const issueRead = useCallback(async () => {
    const seq = ++latestRead.current
    const state = await readMarketClock()
    if (seq === latestRead.current) setMarketClock(state)
    return state
  }, [])

  useEffect(() => {
    if (!enabled) return
    setMarketClock(null)
    void issueRead()
    const timer = setInterval(() => void issueRead(), MARKET_CLOCK_POLL_MS)
    return () => {
      clearInterval(timer)
      latestRead.current++
    }
  }, [enabled, issueRead])

  const recheck = useCallback(async () => (await issueRead()).isOpen, [issueRead])

  return { marketClock, recheck }
}

/**
 * The latest trade of every sell stop's stock (by upper-cased symbol), from the
 * broker's quote. A stock the quote leaves out or prices at 0 is missing.
 */
async function readSellStopTrades(items: OrderRecommendation[]): Promise<Record<string, LastTrade>> {
  const stops = items.filter(isSellStop)
  if (stops.length === 0) return {}
  const seen = new Set<string>()
  const requests = stops.flatMap((i) => {
    const key = i.symbol.toUpperCase()
    if (seen.has(key)) return []
    seen.add(key)
    return [{ exchange: i.exchange, symbol: i.symbol }]
  })
  const quotes = await quoteCommands.getQuote(requests)
  return Object.fromEntries(
    quotes.filter((q) => q.ltp > 0).map((q) => [q.symbol.toUpperCase(), { price: q.ltp, at: q.timestamp ?? '' }])
  )
}

/** Scenario mode, $0 trade: 'loading', the live quote it applies at, or null (no quote). */
type ScenarioPrice = 'loading' | number | null

/** What an order card needs to explain itself on the order-placing path. */
interface LiveCardContext {
  stopSupport: StopSupport
  /** The broker takes good-until-cancelled orders. */
  gtcAllowed: boolean
  /** A protect leg in this buy's group covers the bought shares. */
  groupProtected: boolean
  /**
   * A sell stop's stock: its latest trade, null when it couldn't be read, or
   * undefined while reading (and for every other order).
   */
  lastTrade?: LastTrade | null
}

function RecommendationCard({
  item,
  onUpdate,
  onRemove,
  scenarioPrice,
  live,
}: {
  item: OrderRecommendation
  onUpdate: (id: string, patch: Partial<OrderRecommendation>) => void
  onRemove: (id: string) => void
  /** Only set for a scenario trade with no price of its own. */
  scenarioPrice?: ScenarioPrice
  /** Set on the order-placing path (live or paper); scenario cards leave it out. */
  live?: LiveCardContext
}) {
  const typeLabel = ORDER_TYPE_LABELS[item.orderType] || item.orderType
  const length: OrderLength | null = live ? effectiveOrderLength(item, live.stopSupport) : null
  const ocoSent = live ? sendsOcoStop(item, live.stopSupport) : false
  const stopSent = (live ? sendsAttachedStop(item, live.stopSupport) : false) || ocoSent
  const stopError = ocoSent ? ocoStopError(item) : stopSent ? attachedStopError(item) : null
  const stopText = live
    ? (stopLine(item, live.stopSupport, live.groupProtected) ?? ocoLine(item, live.stopSupport))
    : null
  const targetSent = live ? sendsAttachedTarget(item, live.stopSupport) : false
  const targetError = targetSent ? attachedTargetError(item) : null
  const targetText = live ? targetLine(item, live.stopSupport) : null
  const sellStopError = live ? sellStopPriceError(item, live.lastTrade) : null
  // Trailing stops are always GTC; a buy sent with its stop or sell must stay GTC so they outlive today.
  const lengthLocked =
    !!live && (item.orderType === 'TRAILING_STOP' || stopSent || targetSent || !live.gtcAllowed)

  return (
    <div className="rounded-lg border p-3 space-y-2">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2">
          <span className="text-sm font-semibold">{item.symbol}</span>
          <Badge
            className={cn(
              'text-[10px] font-semibold',
              item.side === 'BUY'
                ? 'bg-green-500/15 text-green-500 border-green-500/30'
                : 'bg-red-500/15 text-red-500 border-red-500/30'
            )}
          >
            {item.side}
          </Badge>
          <Badge variant="outline" className="text-[10px]">
            {length
              ? `${typeLabel} · ${ORDER_LENGTH_LABELS[length]}`
              : item.validity === 'GTC'
                ? `${typeLabel} · GTC`
                : typeLabel}
          </Badge>
        </div>
        <Button
          variant="ghost"
          size="sm"
          className="h-6 w-6 p-0 text-muted-foreground hover:text-destructive"
          onClick={() => onRemove(item.id)}
        >
          <X className="h-3.5 w-3.5" />
        </Button>
      </div>

      {length && (
        <p data-testid="order-explanation" className="text-xs leading-relaxed">
          {describeOrder(item, length)}
        </p>
      )}

      {item.rationale && (
        <p className="text-xs text-muted-foreground leading-relaxed">
          {live ? `Why: ${item.rationale}` : item.rationale}
        </p>
      )}

      {stopText && (
        <div className="flex items-start justify-between gap-2">
          <p data-testid="stop-line" className="text-xs text-muted-foreground leading-relaxed">
            {stopText}
          </p>
          {hasAttachedStop(item) || isOcoSell(item) ? (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-8 shrink-0 text-xs"
              onClick={() => onUpdate(item.id, { stopLoss: undefined })}
            >
              Remove stop
            </Button>
          ) : (
            // Only where the stop would actually reach the broker. It starts
            // unpriced: the user types the price, and Place waits for it.
            live?.stopSupport === 'sent' &&
            canAttachStop(item) && (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-8 shrink-0 text-xs"
                onClick={() => onUpdate(item.id, { stopLoss: 0 })}
              >
                Add stop
              </Button>
            )
          )}
        </div>
      )}
      {stopError && (
        <p className="text-xs font-semibold leading-[1.4] text-red-600 dark:text-red-400">
          {stopError}
        </p>
      )}

      {targetText && (
        <div className="flex items-start justify-between gap-2">
          <p data-testid="target-line" className="text-xs text-muted-foreground leading-relaxed">
            {targetText}
          </p>
          {hasAttachedTarget(item) ? (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-8 shrink-0 text-xs"
              onClick={() => onUpdate(item.id, { takeProfit: undefined })}
            >
              Remove sell
            </Button>
          ) : (
            // targetLine only offers this where the sell would reach the broker.
            // It starts unpriced: the user types the price, and Place waits for it.
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-8 shrink-0 text-xs"
              onClick={() => onUpdate(item.id, { takeProfit: 0 })}
            >
              Add sell
            </Button>
          )}
        </div>
      )}
      {targetError && (
        <p className="text-xs font-semibold leading-[1.4] text-red-600 dark:text-red-400">
          {targetError}
        </p>
      )}

      {sellStopError && (
        <p
          data-testid="sell-stop-error"
          className="text-xs font-semibold leading-[1.4] text-red-600 dark:text-red-400"
        >
          {sellStopError}
        </p>
      )}
      {live?.lastTrade === null && isSellStop(item) && (
        <p data-testid="sell-stop-unchecked" className="text-xs text-muted-foreground leading-relaxed">
          Couldn't read {item.symbol}'s current price, so this stop wasn't checked against it.
        </p>
      )}

      {scenarioPrice !== undefined && (
        <p
          data-testid="scenario-price"
          className={cn(
            'text-xs font-semibold leading-[1.4]',
            scenarioPrice === null ? 'text-red-600 dark:text-red-400' : 'text-muted-foreground'
          )}
        >
          {scenarioPrice === 'loading'
            ? 'Getting live price…'
            : scenarioPrice === null
              ? "No live price — this trade won't be applied."
              : (
                  <>
                    Applies at live price{' '}
                    <span className="font-mono tabular-nums">
                      {scenarioPrice.toLocaleString('en-US', { style: 'currency', currency: 'USD' })}
                    </span>
                  </>
                )}
        </p>
      )}

      <div className="grid grid-cols-3 gap-2">
        <div className="space-y-1">
          <Label className="text-[10px] text-muted-foreground">Qty</Label>
          <Input
            type="number"
            min={1}
            step={1}
            value={item.quantity}
            onChange={(e) => onUpdate(item.id, { quantity: parseInt(e.target.value) || 1 })}
            className="h-8 text-xs tabular-nums"
          />
        </div>
        {(item.orderType === 'LIMIT' || item.orderType === 'SL') && (
          <div className="space-y-1">
            <Label className="text-[10px] text-muted-foreground">Price</Label>
            <Input
              type="number"
              min={0}
              step={0.01}
              value={item.price}
              onChange={(e) => onUpdate(item.id, { price: parseFloat(e.target.value) || 0 })}
              className="h-8 text-xs tabular-nums"
            />
          </div>
        )}
        {(item.orderType === 'SL' || item.orderType === 'SL-M') && (
          <div className="space-y-1">
            <Label className="text-[10px] text-muted-foreground">Trigger</Label>
            <Input
              type="number"
              min={0}
              step={0.01}
              value={item.triggerPrice || 0}
              onChange={(e) =>
                onUpdate(item.id, { triggerPrice: parseFloat(e.target.value) || 0 })
              }
              className="h-8 text-xs tabular-nums"
            />
          </div>
        )}
        {item.orderType === 'TRAILING_STOP' && (
          <div className="space-y-1">
            <Label className="text-[10px] text-muted-foreground">
              {item.trailPercent ? 'Trail %' : 'Trail $'}
            </Label>
            <Input
              type="number"
              min={0}
              step={item.trailPercent ? 0.1 : 0.01}
              value={item.trailPercent || item.trailPrice || 0}
              onChange={(e) => {
                const val = parseFloat(e.target.value) || 0
                if (item.trailPercent) {
                  onUpdate(item.id, { trailPercent: val })
                } else {
                  onUpdate(item.id, { trailPrice: val })
                }
              }}
              className="h-8 text-xs tabular-nums"
            />
          </div>
        )}
        <div className="space-y-1">
          <Label className="text-[10px] text-muted-foreground">Type</Label>
          <Select
            value={item.orderType}
            onValueChange={(val) =>
              onUpdate(item.id, { orderType: val as OrderRecommendation['orderType'] })
            }
          >
            <SelectTrigger className="h-8 text-xs">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="MARKET">Market</SelectItem>
              <SelectItem value="LIMIT">Limit</SelectItem>
              <SelectItem value="SL">Stop Loss</SelectItem>
              <SelectItem value="SL-M">SL Market</SelectItem>
              <SelectItem value="TRAILING_STOP">Trailing</SelectItem>
            </SelectContent>
          </Select>
        </div>
        {live && length && (
          <div className="space-y-1">
            <Label className="text-[10px] text-muted-foreground">Lasts</Label>
            <Select
              value={length}
              disabled={lengthLocked}
              onValueChange={(val) => onUpdate(item.id, { validity: val as OrderLength })}
            >
              <SelectTrigger className="h-8 text-xs" aria-label={`How long the ${item.symbol} order lasts`}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="DAY">{ORDER_LENGTH_LABELS.DAY}</SelectItem>
                {(live.gtcAllowed || length === 'GTC') && (
                  <SelectItem value="GTC">{ORDER_LENGTH_LABELS.GTC}</SelectItem>
                )}
              </SelectContent>
            </Select>
          </div>
        )}
        {stopSent && (
          <div className="space-y-1">
            <Label className="text-[10px] text-muted-foreground">Stop at</Label>
            <Input
              type="number"
              min={0}
              step={0.01}
              // Empty until priced, so a just-added stop doesn't show a misleading 0.
              value={item.stopLoss ? item.stopLoss : ''}
              onChange={(e) => onUpdate(item.id, { stopLoss: parseFloat(e.target.value) || 0 })}
              autoFocus={item.stopLoss === 0}
              aria-label={`${item.symbol} stop price`}
              className="h-8 text-xs tabular-nums"
            />
          </div>
        )}
        {targetSent && (
          <div className="space-y-1">
            <Label className="text-[10px] text-muted-foreground">Sell at</Label>
            <Input
              type="number"
              min={0}
              step={0.01}
              // Empty until priced, so a just-added sell doesn't show a misleading 0.
              value={item.takeProfit ? item.takeProfit : ''}
              onChange={(e) => onUpdate(item.id, { takeProfit: parseFloat(e.target.value) || 0 })}
              autoFocus={item.takeProfit === 0}
              aria-label={`${item.symbol} sell price`}
              className="h-8 text-xs tabular-nums"
            />
          </div>
        )}
      </div>
    </div>
  )
}

/** A strategy `cancel` leg: cancels an open broker order; nothing to edit. */
function CancelCard({
  item,
  onRemove,
}: {
  item: OrderRecommendation
  onRemove: (id: string) => void
}) {
  return (
    <div data-testid="cancel-card" className="rounded-lg border p-3 space-y-2">
      <div className="flex items-center justify-between">
        <div className="flex items-center gap-2">
          <span className="text-sm font-semibold">{item.symbol}</span>
          <Badge variant="outline" className="text-[10px]">
            Cancel order
          </Badge>
        </div>
        <Button
          variant="ghost"
          size="sm"
          className="h-6 w-6 p-0 text-muted-foreground hover:text-destructive"
          onClick={() => onRemove(item.id)}
        >
          <X className="h-3.5 w-3.5" />
        </Button>
      </div>

      {item.rationale && (
        <p className="text-xs text-muted-foreground leading-relaxed">{item.rationale}</p>
      )}
    </div>
  )
}

export interface ActionReviewModalProps {
  /**
   * Optional override for the Apply action. When provided, the modal calls this
   * instead of submitting a live basket order. Receives the current items array
   * and (if cloneNameRequired is true) the user-typed clone name.
   */
  onApply?: (items: OrderRecommendation[], cloneName?: string) => Promise<void>
  /** When true, renders a required "Name this strategy clone" input above the list. */
  cloneNameRequired?: boolean
  /** Overrides the Apply button label. Defaults to "Place N Order(s)". */
  applyButtonLabel?: string
}

export function ActionReviewModal({
  onApply,
  cloneNameRequired = false,
  applyButtonLabel,
}: ActionReviewModalProps = {}) {
  const {
    items,
    isReviewOpen,
    isSubmitting,
    lastResults,
    fundsNotice,
    updateItem,
    removeItem,
    replaceItems,
    close,
  } = useActionQueueStore()
  const setSubmitting = useActionQueueStore((s) => s.setSubmitting)
  const setResults = useActionQueueStore((s) => s.setResults)
  const [showResults, setShowResults] = useState(false)
  // Strategy leg results carry meaningful text on success ("remainder confirmed
  // cancelled"); ordinary basket results always say "Order placed successfully",
  // so those keep showing the order ID.
  const [resultsFromStrategy, setResultsFromStrategy] = useState(false)
  const [cloneName, setCloneName] = useState('')
  // Gate B (pre-execution acknowledgment) — required before any LIVE order.
  const [acknowledged, setAcknowledged] = useState(false)
  // Execution mode read from the SAME authority the order routes on
  // (get_analyze_mode). null = not yet read → treated as LIVE (fail safe).
  const [liveMode, setLiveMode] = useState<boolean | null>(null)
  // Settled, spendable balance shown next to the basket cost so the user always
  // knows what they can actually spend. null = couldn't read (line is hidden).
  const [availableCash, setAvailableCash] = useState<number | null>(null)
  // Live quotes (by upper-cased symbol) for MARKET liquidating sells, read once on
  // open so the Gate B line can state the expected sell proceeds.
  const [sellQuotes, setSellQuotes] = useState<Record<string, number>>({})
  // Latest trades for the sell stops' stocks, read when the order-placing modal
  // opens and again at Place: a sell stop at or above the price is refused by
  // the broker. null = still reading; 'failed' = couldn't read.
  const [stopTrades, setStopTrades] = useState<Record<string, LastTrade> | 'failed' | null>(null)
  // Scenario mode: live quotes (by upper-cased symbol) for trades with no price of
  // their own, so a sandbox trade is never recorded at $0. null = still loading.
  const [scenarioQuotes, setScenarioQuotes] = useState<Record<string, number> | null>(null)

  const isLivePath = !onApply
  const brokerCapabilities = capabilitiesFor(useAuthStore((s) => s.user?.brokerId))
  // What happens to a buy's attached stop. Mode unread counts as LIVE (fail safe);
  // the sandbox places only the buy.
  const stopSupport: StopSupport =
    liveMode === false ? 'paper' : brokerCapabilities.attachedStop ? 'sent' : 'unsupported'
  // Rotation legs (cancel / fund / buy) only make sense while the market is open.
  const needsMarketGate =
    isLivePath && items.some((i) => i.role === 'cancel' || i.role === 'fund' || i.role === 'buy')
  // Any grouped leg routes the whole batch through the sequenced strategy basket.
  const useStrategyPath = isLivePath && items.some((i) => !!i.group)
  const { marketClock, recheck: recheckMarketClock } = useMarketGate(
    isReviewOpen && needsMarketGate && !showResults
  )

  // Read the authoritative mode when the modal opens on the live path. We do NOT
  // trust any cached/themeStore value — only get_analyze_mode, the same flag the
  // order router checks at place time. Failure to read => assume LIVE.
  useEffect(() => {
    if (!isReviewOpen || onApply) return
    let cancelled = false
    settingsCommands
      .getAnalyzeMode()
      .then((s) => {
        if (!cancelled) setLiveMode(!s.analyze_mode)
      })
      .catch(() => {
        if (!cancelled) setLiveMode(true)
      })
    return () => {
      cancelled = true
    }
  }, [isReviewOpen, onApply])

  // Any change in the authoritative mode invalidates a prior acknowledgment.
  useEffect(() => {
    setAcknowledged(false)
  }, [liveMode])

  // Read the spendable balance when the order-placing modal opens (routes to
  // sandbox funds in analyze mode — same source the orders execute against).
  useEffect(() => {
    if (!isReviewOpen || onApply) return
    let cancelled = false
    fundsCommands
      .getFunds()
      .then((f) => {
        if (!cancelled) setAvailableCash(f.available_cash)
      })
      .catch(() => {
        if (!cancelled) setAvailableCash(null)
      })
    return () => {
      cancelled = true
    }
  }, [isReviewOpen, onApply])

  // Quote the MARKET liquidating sells once when the order-placing modal opens.
  // On failure those sells contribute nothing to the stated proceeds.
  useEffect(() => {
    if (!isReviewOpen || onApply) return
    setSellQuotes({}) // never carry quotes over from a previous review
    const marketSells = useActionQueueStore
      .getState()
      .items.filter((i) => isLiquidatingSell(i) && i.orderType === 'MARKET')
    if (marketSells.length === 0) return
    let cancelled = false
    quoteCommands
      .getQuote(marketSells.map((i) => ({ exchange: i.exchange, symbol: i.symbol })))
      .then((quotes) => {
        if (!cancelled) {
          setSellQuotes(Object.fromEntries(quotes.map((q) => [q.symbol.toUpperCase(), q.ltp])))
        }
      })
      .catch(() => {
        if (!cancelled) setSellQuotes({})
      })
    return () => {
      cancelled = true
    }
  }, [isReviewOpen, onApply])

  // Read the sell stops' prices when the order-placing modal opens, and again
  // when the set of sell-stop stocks changes (a card switched to a stop).
  const sellStopKey = [...new Set(items.filter(isSellStop).map((i) => i.symbol.toUpperCase()))]
    .sort()
    .join(',')
  useEffect(() => {
    if (!isReviewOpen || onApply) return
    setStopTrades(null) // never carry prices over from a previous review
    let cancelled = false
    readSellStopTrades(useActionQueueStore.getState().items)
      .then((trades) => {
        if (!cancelled) setStopTrades(trades)
      })
      .catch(() => {
        if (!cancelled) setStopTrades('failed')
      })
    return () => {
      cancelled = true
    }
  }, [isReviewOpen, onApply, sellStopKey])

  // Scenario mode: quote every $0 trade once when the modal opens, from the same
  // source the Scenario page prices positions with. On failure those trades stay
  // unpriced and are blocked at apply.
  useEffect(() => {
    if (!isReviewOpen || !onApply) return
    setScenarioQuotes(null)
    const symbols = [
      ...new Set(
        useActionQueueStore
          .getState()
          .items.filter(needsLivePrice)
          .map((i) => i.symbol.toUpperCase())
      ),
    ]
    if (symbols.length === 0) {
      setScenarioQuotes({})
      return
    }
    let cancelled = false
    providerCommands
      .getGenericQuote(symbols)
      .then((quotes) => {
        if (!cancelled) {
          setScenarioQuotes(Object.fromEntries(quotes.map((q) => [q.symbol.toUpperCase(), q.price])))
        }
      })
      .catch(() => {
        if (!cancelled) setScenarioQuotes({})
      })
    return () => {
      cancelled = true
    }
  }, [isReviewOpen, onApply])

  const showPlacementResults = (results: BasketOrderResult[], fromStrategy: boolean) => {
    const successCount = results.filter((r) => r.success).length
    const failCount = results.length - successCount

    setResultsFromStrategy(fromStrategy)
    setResults(results)
    setShowResults(true)

    // Emit basket event for auto-refresh (distinct from order_event to avoid single-order toast)
    emit('basket_order_event', { count: successCount })

    // A strategy result is one leg (a cancel places nothing), so it counts legs.
    if (fromStrategy) {
      if (failCount === 0) {
        toast.success(`All ${successCount} legs completed`)
      } else {
        toast.warning(`${successCount} completed, ${failCount} failed`)
      }
    } else if (failCount === 0) {
      toast.success(`All ${successCount} orders placed successfully`)
    } else {
      toast.warning(`${successCount} placed, ${failCount} failed`)
    }
  }

  const handlePlaceAll = async () => {
    if (items.length === 0) return

    // Scenario-mode path: caller-provided onApply handler.
    if (onApply) {
      const { priced, blocked } = priceScenarioItems(items, scenarioQuotes ?? {})
      if (priced.length === 0) {
        toast.error('No trade has a live price, so nothing was applied.')
        return
      }
      if (blocked.length > 0) {
        toast.warning(
          `Not applied (no live price): ${blocked.map((i) => i.symbol).join(', ')}`,
          { duration: 8000 }
        )
      }
      setSubmitting(true)
      try {
        await onApply(priced, cloneNameRequired ? cloneName.trim() : undefined)
        // onApply owns post-apply UX (toasts + navigation). Close the modal.
        setCloneName('')
        close()
      } catch (err) {
        toast.error(err instanceof Error ? err.message : 'Failed to apply recommendations')
        setSubmitting(false)
      }
      return
    }

    // Default path: live basket order.
    setSubmitting(true)

    // Gate B single-source-of-truth check: re-read the SAME authority the order
    // routes on (get_analyze_mode), at submit time. If it disagrees with what the
    // user saw and acknowledged, abort and force re-confirmation — so a LIVE order
    // can never execute under a "paper" acknowledgment, and vice versa.
    let freshLive = true
    try {
      const status = await settingsCommands.getAnalyzeMode()
      freshLive = !status.analyze_mode
    } catch {
      freshLive = true // cannot confirm => assume LIVE (fail safe)
    }
    if (freshLive !== liveMode) {
      setLiveMode(freshLive) // resets the acknowledgment via effect
      setSubmitting(false)
      toast.warning(
        freshLive
          ? 'Mode changed to LIVE (real money) — review and re-confirm before placing.'
          : 'Mode changed to paper (sandbox) — review and re-confirm.'
      )
      return
    }
    if (freshLive && !acknowledged) {
      setSubmitting(false)
      return
    }

    // Market-hours gate: rotation legs are refused while the market is closed.
    // The footer line explains why; no toast.
    if (needsMarketGate && !(await recheckMarketClock())) {
      setSubmitting(false)
      return
    }

    // Funds re-check at SUBMIT time — the deterministic backstop. Quantities can
    // be edited upward in this modal, and cash/prices move while it sits open, so
    // re-reconcile against the broker NOW. If anything no longer fits, adjust the
    // list and force a re-review instead of letting the broker reject mid-basket
    // (which would fill the early orders and bounce the rest).
    try {
      const { items: revalidated, notice } = await reconcileRecommendationsWithAccount(items)
      const changed =
        revalidated.length !== items.length ||
        revalidated.some((r, i) => r.id !== items[i].id || r.quantity !== items[i].quantity)
      if (changed) {
        replaceItems(revalidated, notice)
        setSubmitting(false)
        toast.warning(
          'Your spendable funds changed — quantities were adjusted to what the account can afford. Review and place again.'
        )
        return
      }
    } catch {
      // Best-effort: if the re-check itself fails, proceed — the broker is the
      // final authority and will reject anything unaffordable.
    }

    // Sell stops at SUBMIT time: prices move while the modal sits open, and the
    // broker refuses a sell stop at or above the current price. Stop here and
    // show it on the card instead of sending an order that can't be placed.
    if (items.some(isSellStop)) {
      try {
        const fresh = await readSellStopTrades(items)
        setStopTrades(fresh)
        const refused = [
          ...new Set(
            items
              .filter((i) => !(isOcoSell(i) && !sendsOcoStop(i, stopSupport)))
              .filter((i) => sellStopPriceError(i, fresh[i.symbol.toUpperCase()]) !== null)
              .map((i) => i.symbol.toUpperCase())
          ),
        ]
        if (refused.length > 0) {
          setSubmitting(false)
          const one = refused.length === 1
          toast.warning(
            `${refused.join(', ')} ${one ? 'is' : 'are'} now at or below ${one ? 'its' : 'their'} stop. Review the stop and place again.`
          )
          return
        }
      } catch {
        // Best-effort, like the funds check: the broker has the final say.
      }
    }

    try {
      if (useStrategyPath) {
        // Sequenced on the backend: cancel → fund (waits for fills) → buy → protect.
        // Same acknowledged-mode contract as the basket path below.
        const legResults = await orderCommands.placeStrategyBasket(
          buildStrategyLegs(items, stopSupport),
          !freshLive
        )
        showPlacementResults(legResultsToBasketResults(legResults, items), true)
        return
      }

      const response = await tradingApi.placeBasketOrder(
        items.map((item) => toBasketRequest(item, stopSupport)),
        // Pass the acknowledged analyze-mode to the backend. It re-reads the same
        // authority at routing time and rejects if it no longer matches — so no
        // background mode flip between this confirmation and execution can route a
        // LIVE order under a paper acknowledgment (or vice versa). freshLive is the
        // mode just confirmed, so the acknowledged analyze_mode is its inverse.
        !freshLive
      )

      if (response.status === 'success' && response.data) {
        showPlacementResults(response.data, false)
      } else {
        toast.error(response.message || 'Failed to place basket order')
        setSubmitting(false)
      }
    } catch (err) {
      // Rejected invokes usually carry the backend's wording as a plain string.
      toast.error(
        typeof err === 'string'
          ? err
          : err instanceof Error
            ? err.message
            : 'Failed to place orders'
      )
      setSubmitting(false)
    }
  }

  const handleClose = () => {
    setShowResults(false)
    setResultsFromStrategy(false)
    setCloneName('')
    setAcknowledged(false)
    close()
  }

  const handleCopyCsv = async () => {
    try {
      const csv = formatRecommendationsAsCsv(items)
      await navigator.clipboard.writeText(csv)
      toast.success(`Copied ${items.length} trade${items.length !== 1 ? 's' : ''} to clipboard`)
    } catch (err) {
      toast.error(err instanceof Error ? err.message : 'Failed to copy')
    }
  }

  const defaultApplyLabel = onApply
    ? cloneNameRequired
      ? 'Create Clone & Apply'
      : 'Apply to Scenario'
    : `Place ${items.length} Order${items.length !== 1 ? 's' : ''}`
  const resolvedApplyLabel = applyButtonLabel ?? defaultApplyLabel

  // Gate B figures (live path only). Real-money downside restated in the
  // user's own dollars per the trading-advice spec (C5).
  const buyCost = items
    .filter((i) => i.side === 'BUY' && i.price > 0)
    .reduce((sum, i) => sum + i.quantity * i.price, 0)
  // A cancel leg places nothing, so it is not a market-priced order.
  const marketLegs = items.filter((i) => i.role !== 'cancel' && i.price === 0).length
  // Expected cash from liquidating sells: limit price, else the live quote.
  const sellProceeds = items.filter(isLiquidatingSell).reduce((sum, i) => {
    const unitPrice =
      i.orderType === 'LIMIT' && i.price > 0 ? i.price : (sellQuotes[i.symbol.toUpperCase()] ?? 0)
    return sum + i.quantity * unitPrice
  }, 0)
  const realisticDownside = buyCost * 0.25
  // Buys at the market price have no price to add into buyCost.
  const unpricedBuys = items.filter(
    (i) => i.side === 'BUY' && i.role !== 'cancel' && !(i.price > 0)
  ).length
  const cashLeft =
    availableCash !== null
      ? cashLeftSentence(availableCash, buyCost, sellProceeds, unpricedBuys)
      : null
  const usd = (n: number) =>
    n.toLocaleString('en-US', { style: 'currency', currency: 'USD', maximumFractionDigits: 0 })
  const showGateB = isLivePath && !showResults && items.length > 0
  // A sell stop's latest trade: undefined while reading (and for other orders),
  // null when it couldn't be read.
  const lastTradeFor = (item: OrderRecommendation): LastTrade | null | undefined => {
    if (!isSellStop(item) || stopTrades === null) return undefined
    // A sell's paired stop that won't reach the broker (paper mode) isn't checked.
    if (isOcoSell(item) && !sendsOcoStop(item, stopSupport)) return undefined
    if (stopTrades === 'failed') return null
    return stopTrades[item.symbol.toUpperCase()] ?? null
  }
  // A stop that would go to the broker with an unusable price blocks Place.
  const hasStopProblem =
    isLivePath &&
    items.some(
      (i) =>
        (sendsAttachedStop(i, stopSupport) && attachedStopError(i) !== null) ||
        (sendsAttachedTarget(i, stopSupport) && attachedTargetError(i) !== null) ||
        (sendsOcoStop(i, stopSupport) && ocoStopError(i) !== null) ||
        sellStopPriceError(i, lastTradeFor(i)) !== null
    )
  const liveCardFor = (item: OrderRecommendation): LiveCardContext | undefined =>
    isLivePath
      ? {
          stopSupport,
          gtcAllowed: brokerCapabilities.validity.includes('GTC'),
          groupProtected:
            !!item.group &&
            items.some(
              (o) => o.group === item.group && o.role === 'protect' && o.symbol === item.symbol
            ),
          lastTrade: lastTradeFor(item),
        }
      : undefined
  const showMarketClosed =
    needsMarketGate && !showResults && marketClock !== null && !marketClock.isOpen

  const scenarioPriceFor = (item: OrderRecommendation): ScenarioPrice | undefined => {
    if (!onApply || !needsLivePrice(item)) return undefined
    if (scenarioQuotes === null) return 'loading'
    const quote = scenarioQuotes[item.symbol.toUpperCase()]
    return quote !== undefined && quote > 0 ? quote : null
  }

  // Strategy groups in first-appearance order; ungrouped items render after them.
  const groupOrder = [...new Set(items.flatMap((item) => (item.group ? [item.group] : [])))]
  const renderCard = (item: OrderRecommendation) =>
    item.role === 'cancel' ? (
      <CancelCard key={item.id} item={item} onRemove={removeItem} />
    ) : (
      <RecommendationCard
        key={item.id}
        item={item}
        onUpdate={updateItem}
        onRemove={removeItem}
        scenarioPrice={scenarioPriceFor(item)}
        live={liveCardFor(item)}
      />
    )
  // null (unread) or true => treat as LIVE; only an authoritative `false` is paper.
  const isLive = liveMode !== false
  // While a live placement runs (a strategy basket can take minutes), no close path
  // works: closing would drop the results and let the same orders be placed again.
  const closeLocked = isLivePath && isSubmitting
  const preventWhileLocked = (event: Event) => {
    if (closeLocked) event.preventDefault()
  }

  return (
    <Dialog
      open={isReviewOpen}
      onOpenChange={(open) => {
        if (!open && !closeLocked) handleClose()
      }}
    >
      <DialogContent
        className={cn(
          'sm:max-w-2xl h-[75vh] flex flex-col',
          closeLocked && '[&>[data-slot=dialog-close]]:pointer-events-none'
        )}
        onEscapeKeyDown={preventWhileLocked}
        onPointerDownOutside={preventWhileLocked}
        onInteractOutside={preventWhileLocked}
      >
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <ShoppingCart className="h-5 w-5" />
            Review Recommendations
            {items.length > 0 && (
              <Badge variant="secondary" className="ml-1 text-xs">
                {items.length} order{items.length !== 1 ? 's' : ''}
              </Badge>
            )}
            {!showResults && items.length > 0 && (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={handleCopyCsv}
                title="Copy as CSV"
                aria-label="Copy as CSV"
                className="ml-auto h-8 w-8 p-0 text-muted-foreground hover:text-foreground"
              >
                <Copy className="h-4 w-4" />
              </Button>
            )}
          </DialogTitle>
          <DialogDescription>
            Review AI-recommended trades before placing. Edit quantities, prices, or remove any
            you don't want.
          </DialogDescription>
        </DialogHeader>

        {!showResults && cloneNameRequired && items.length > 0 && (
          <div className="px-1 pb-2 space-y-1.5 shrink-0">
            <Label htmlFor="scenario-clone-name" className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">
              Name this strategy clone
            </Label>
            <Input
              id="scenario-clone-name"
              value={cloneName}
              onChange={(e) => setCloneName(e.target.value)}
              placeholder="e.g. Aggressive Growth, Dividend Tilt"
              className="h-10"
              autoFocus
              disabled={isSubmitting}
            />
            <p className="text-[11px] text-muted-foreground">
              Baseline scenarios are never modified. A new clone will be created with this name.
            </p>
          </div>
        )}

        <div className="flex-1 overflow-y-auto space-y-3 py-2">
          {showResults && lastResults ? (
            // Results summary view
            lastResults.map((result, i) => (
              <div
                key={i}
                className={cn(
                  'rounded-lg border p-3 flex items-center justify-between',
                  result.success ? 'border-green-500/30 bg-green-500/5' : 'border-red-500/30 bg-red-500/5'
                )}
              >
                <div className="flex items-center gap-2">
                  {result.success ? (
                    <Check className="h-4 w-4 text-green-500" />
                  ) : (
                    <X className="h-4 w-4 text-red-500" />
                  )}
                  <span className="text-sm font-semibold">{result.symbol}</span>
                </div>
                <span className="text-xs text-muted-foreground">
                  {resultsFromStrategy && result.message
                    ? result.message
                    : result.success
                      ? `Order ID: ${result.orderId || 'N/A'}`
                      : result.message || 'Failed'}
                </span>
              </div>
            ))
          ) : items.length === 0 ? (
            <div className="flex flex-col items-center justify-center h-full text-muted-foreground">
              <ShoppingCart className="h-12 w-12 mb-3 opacity-30" />
              <p className="text-sm">No recommendations to review</p>
            </div>
          ) : (
            <>
              {groupOrder.map((group) => {
                const header = groupHeader(items, group)
                return (
                  <Fragment key={group}>
                    {header && (
                      <p className="text-xs font-semibold uppercase tracking-wider leading-[1.4] text-muted-foreground">
                        {header}
                      </p>
                    )}
                    {items.filter((item) => item.group === group).map(renderCard)}
                  </Fragment>
                )
              })}
              {items.filter((item) => !item.group).map(renderCard)}
            </>
          )}
        </div>

        {!showResults && fundsNotice && (
          <div className="shrink-0 rounded-lg border border-amber-500/40 bg-amber-500/5 p-3">
            <p className="text-xs leading-relaxed text-amber-700 dark:text-amber-400">
              {fundsNotice}
            </p>
          </div>
        )}

        {showGateB && isLive && (
          <div className="shrink-0 rounded-lg border border-red-500/40 bg-red-500/5 p-3 space-y-2">
            <p className="text-sm font-semibold text-red-600 dark:text-red-400">
              LIVE — real money. Confirm before placing.
            </p>
            <p className="text-xs text-muted-foreground leading-relaxed">
              These place <strong>real orders</strong> on your live account
              {buyCost > 0 && (
                <>
                  {' '}totaling about <strong>{usd(buyCost)}</strong>
                </>
              )}
              {marketLegs > 0 && (
                <>
                  {' '}(plus {marketLegs} market-priced order{marketLegs !== 1 ? 's' : ''} filled at the
                  live price)
                </>
              )}
              .{' '}
              {sellProceeds > 0 && (
                <>
                  Sell proceeds about <strong>{usd(sellProceeds)}</strong>.{' '}
                </>
              )}
              {buyCost > 0 && (
                <>
                  A realistic drawdown of ~25% would be about <strong>{usd(realisticDownside)}</strong> of
                  real money — and losses can be larger.{' '}
                </>
              )}
              AI recommendations can be confidently wrong and don't know your full finances.
            </p>
            {availableCash !== null && (
              <p className="text-xs text-muted-foreground">
                Available to spend (settled): <strong className="text-foreground">{usd(availableCash)}</strong>
                {buyCost > availableCash + sellProceeds ? (
                  <span className="text-red-600 dark:text-red-400">
                    {' '}— this basket's buys exceed it and will be reduced at placement.
                  </span>
                ) : (
                  cashLeft && <>. {cashLeft}</>
                )}
              </p>
            )}
            <label className="flex items-start gap-2 text-xs cursor-pointer select-none">
              <input
                type="checkbox"
                checked={acknowledged}
                onChange={(e) => setAcknowledged(e.target.checked)}
                className="mt-0.5 h-4 w-4"
              />
              <span>I understand these are real, live orders and I accept the risk.</span>
            </label>
          </div>
        )}
        {showGateB && !isLive && (
          <div className="shrink-0 rounded-lg border border-border bg-muted/40 p-3">
            <p className="text-xs text-muted-foreground leading-relaxed">
              <strong className="text-foreground">Paper (sandbox) mode.</strong> These are simulated orders
              with virtual money — no real funds are used. Switch to Live mode to trade for real.
              {availableCash !== null && (
                <>
                  {' '}Sandbox cash available: <strong className="text-foreground">{usd(availableCash)}</strong>.
                </>
              )}
            </p>
          </div>
        )}

        {showMarketClosed && (
          <p className="text-xs font-semibold leading-[1.4] text-muted-foreground">
            Market opens at 9:30 AM ET. Place this then.
            {marketClock?.readFailed && ' (could not read the market clock)'}
          </p>
        )}
        <DialogFooter className="gap-2">
          {showResults ? (
            <Button onClick={handleClose}>Done</Button>
          ) : (
            <>
              <Button variant="outline" onClick={handleClose} disabled={closeLocked}>
                Cancel
              </Button>
              <Button
                onClick={handlePlaceAll}
                disabled={
                  isSubmitting ||
                  items.length === 0 ||
                  (cloneNameRequired && cloneName.trim().length === 0) ||
                  (!!onApply && scenarioQuotes === null) ||
                  (showGateB && isLive && !acknowledged) ||
                  hasStopProblem ||
                  (needsMarketGate && (marketClock === null || !marketClock.isOpen))
                }
                className="bg-primary"
              >
                {isSubmitting ? (
                  <Loader2 className="h-4 w-4 mr-2 animate-spin" />
                ) : null}
                {resolvedApplyLabel}
              </Button>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
