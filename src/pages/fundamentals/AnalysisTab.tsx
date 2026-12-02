import { invoke } from '@tauri-apps/api/core'
import {
  ColorType,
  CrosshairMode,
  createChart,
  createSeriesMarkers,
  type LineData,
  LineSeries,
  type SeriesMarker,
  type Time,
} from 'lightweight-charts'
import {
  Activity,
  AlertTriangle,
  ArrowDownRight,
  ArrowRight,
  ArrowUpRight,
  Bot,
  ChartLine,
  Loader2,
  RefreshCw,
  Send,
  ShoppingCart,
  TrendingDown,
  TrendingUp,
  Wrench,
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  type IndicatorRequest,
  type IndicatorResult,
  type IndicatorSpec,
  indicatorsApi,
  type ParamSpec,
} from '@/api/indicators'
import { type EquiblesContext, providerCommands } from '@/api/tauri-client'
import { IndicatorSelect } from '@/components/fundamentals/IndicatorSelect'
import { HelpButton } from '@/components/HelpButton'
import { ActionReviewModal } from '@/components/trading/ActionReviewModal'
import { PlaceOrderDialog } from '@/components/trading/PlaceOrderDialog'
import { parseActionsFromMarkdown } from '@/lib/parseActions'
import { useAffordableActions } from '@/hooks/useAffordableActions'
import { useActionQueueStore } from '@/stores/actionQueueStore'
import { useThemeStore } from '@/stores/themeStore'
import type { OrderRecommendation } from '@/types/actionQueue'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Card, CardContent } from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Skeleton } from '@/components/ui/skeleton'
import { cn } from '@/lib/utils'

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

interface TechnicalSignals {
  sma20: number | null
  sma50: number | null
  sma200: number | null
  rsi: number | null
  macdLine: number | null
  macdSignal: number | null
  macdHistogram: number | null
  currentPrice: number
  // Derived signals
  sma20Signal: 'bullish' | 'bearish' | 'neutral'
  sma50Signal: 'bullish' | 'bearish' | 'neutral'
  sma200Signal: 'bullish' | 'bearish' | 'neutral'
  goldenCross: boolean
  deathCross: boolean
  rsiSignal: 'oversold' | 'overbought' | 'neutral'
  macdSignalType: 'bullish' | 'bearish' | 'neutral'
  overallSentiment: 'strong_buy' | 'buy' | 'neutral' | 'sell' | 'strong_sell'
}

interface TrendData {
  dailyRate: number
  projections: { label: string; days: number; price: number; changePct: number }[]
  r2: number
}

interface CopilotResponse {
  response_text: string
  tool_calls_made: { tool_name: string; summary: string }[]
}

interface ChatMessage {
  id: string
  role: 'user' | 'assistant'
  content: string
  /** First entry is the technical-data prompt — kept for AI context, never rendered. */
  hidden?: boolean
  toolCalls?: { tool_name: string; summary: string }[]
}

function genId(): string {
  return `${Date.now()}-${Math.random().toString(36).slice(2, 9)}`
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function formatPrice(val: number | null | undefined): string {
  if (val == null) return '--'
  return val.toLocaleString('en-US', { style: 'currency', currency: 'USD' })
}

function lastValue(result: IndicatorResult | undefined): number | null {
  if (!result || result.values.length === 0) return null
  return result.values[result.values.length - 1].value
}

function lastSecondary(result: IndicatorResult | undefined): number | null {
  if (!result || result.values.length === 0) return null
  return result.values[result.values.length - 1].secondary_value ?? null
}

function lastTertiary(result: IndicatorResult | undefined): number | null {
  if (!result || result.values.length === 0) return null
  return result.values[result.values.length - 1].tertiary_value ?? null
}

function computeSignals(
  indicators: IndicatorResult[],
  currentPrice: number
): TechnicalSignals {
  const sma20Result = indicators.find((i) => i.name === 'SMA_20')
  const sma50Result = indicators.find((i) => i.name === 'SMA_50')
  const sma200Result = indicators.find((i) => i.name === 'SMA_200')
  const rsiResult = indicators.find((i) => i.name === 'RSI_14')
  const macdResult = indicators.find((i) => i.name === 'MACD_12_26')

  const sma20 = lastValue(sma20Result)
  const sma50 = lastValue(sma50Result)
  const sma200 = lastValue(sma200Result)
  const rsi = lastValue(rsiResult)
  const macdLine = lastValue(macdResult)
  const macdSignal = lastSecondary(macdResult)
  const macdHistogram = lastTertiary(macdResult)

  // Price vs SMA signals
  const sma20Signal = sma20 != null ? (currentPrice > sma20 ? 'bullish' : 'bearish') : 'neutral'
  const sma50Signal = sma50 != null ? (currentPrice > sma50 ? 'bullish' : 'bearish') : 'neutral'
  const sma200Signal = sma200 != null ? (currentPrice > sma200 ? 'bullish' : 'bearish') : 'neutral'

  // Golden/Death cross (50 vs 200)
  const goldenCross = sma50 != null && sma200 != null && sma50 > sma200
  const deathCross = sma50 != null && sma200 != null && sma50 < sma200

  // RSI signal
  const rsiSignal = rsi != null ? (rsi < 30 ? 'oversold' : rsi > 70 ? 'overbought' : 'neutral') : 'neutral'

  // MACD signal
  const macdSignalType =
    macdLine != null && macdSignal != null
      ? macdLine > macdSignal ? 'bullish' : 'bearish'
      : 'neutral'

  // Overall sentiment scoring
  let score = 0
  if (sma20Signal === 'bullish') score++; else if (sma20Signal === 'bearish') score--
  if (sma50Signal === 'bullish') score++; else if (sma50Signal === 'bearish') score--
  if (sma200Signal === 'bullish') score++; else if (sma200Signal === 'bearish') score--
  if (goldenCross) score++; if (deathCross) score--
  if (rsiSignal === 'oversold') score++; else if (rsiSignal === 'overbought') score--
  if (macdSignalType === 'bullish') score++; else if (macdSignalType === 'bearish') score--

  let overallSentiment: TechnicalSignals['overallSentiment']
  if (score >= 4) overallSentiment = 'strong_buy'
  else if (score >= 2) overallSentiment = 'buy'
  else if (score <= -4) overallSentiment = 'strong_sell'
  else if (score <= -2) overallSentiment = 'sell'
  else overallSentiment = 'neutral'

  return {
    sma20, sma50, sma200, rsi,
    macdLine, macdSignal, macdHistogram,
    currentPrice,
    sma20Signal, sma50Signal, sma200Signal,
    goldenCross, deathCross,
    rsiSignal, macdSignalType,
    overallSentiment,
  }
}

function computeTrend(
  historicalData: [string, number, number, number, number, number][],
  currentPrice: number
): TrendData | null {
  if (historicalData.length < 20) return null
  const closes = historicalData.map((d) => d[4])
  const n = closes.length

  let sumX = 0, sumY = 0, sumXY = 0, sumX2 = 0, sumY2 = 0
  for (let i = 0; i < n; i++) {
    sumX += i; sumY += closes[i]; sumXY += i * closes[i]; sumX2 += i * i; sumY2 += closes[i] * closes[i]
  }
  const slope = (n * sumXY - sumX * sumY) / (n * sumX2 - sumX * sumX)
  const meanY = sumY / n
  let ssTot = 0, ssRes = 0
  const intercept = (sumY - slope * sumX) / n
  for (let i = 0; i < n; i++) {
    ssTot += (closes[i] - meanY) ** 2
    ssRes += (closes[i] - (slope * i + intercept)) ** 2
  }
  const r2 = ssTot > 0 ? 1 - ssRes / ssTot : 0

  const horizons = [
    { label: '1 Month', days: 21 },
    { label: '3 Months', days: 63 },
    { label: '6 Months', days: 126 },
  ]
  const projections = horizons.map((h) => {
    const projected = currentPrice + slope * h.days
    const changePct = currentPrice > 0 ? ((projected - currentPrice) / currentPrice) * 100 : 0
    return { ...h, price: Math.max(0, projected), changePct }
  })

  return { dailyRate: slope, projections, r2 }
}

const sentimentConfig = {
  strong_buy: { label: 'Strong Buy', color: 'text-green-400', bg: 'bg-green-500/10 border-green-500/30', icon: ArrowUpRight },
  buy: { label: 'Buy', color: 'text-green-500', bg: 'bg-green-500/10 border-green-500/20', icon: TrendingUp },
  neutral: { label: 'Neutral', color: 'text-yellow-500', bg: 'bg-yellow-500/10 border-yellow-500/20', icon: ArrowRight },
  sell: { label: 'Sell', color: 'text-red-500', bg: 'bg-red-500/10 border-red-500/20', icon: TrendingDown },
  strong_sell: { label: 'Strong Sell', color: 'text-red-400', bg: 'bg-red-500/10 border-red-500/30', icon: ArrowDownRight },
}

const ANALYSIS_HELP = [
  {
    title: 'Technical Signals',
    description:
      "Price against the 20-, 50- and 200-day SMAs, RSI (14) and MACD (12, 26, 9), computed server-side with TA-Lib on daily bars. A value shows -- until the series is long enough for the indicator's lookback.",
  },
  {
    title: 'Technical Sentiment',
    description:
      'A tally of the signals: each bullish reading adds one, each bearish reading subtracts one. Four or more is Strong Buy / Strong Sell, two or three is Buy / Sell, anything else is Neutral.',
  },
  {
    title: 'Trend Projection',
    description:
      'A straight-line fit of the closes over the chosen range, projected 1, 3 and 6 months ahead. R² says how well the line fits the data. Speculative, not financial advice.',
  },
  {
    title: 'Indicators',
    description:
      'Pick any TA-Lib indicator or candlestick pattern. The list is grouped as Overlap, Momentum, Volatility, Volume, Cycle, Statistics and Patterns. Overlap indicators are drawn over the close; the others get their own scale.',
  },
  {
    title: 'Parameters',
    description:
      "The inputs beside the picker start at TA-Lib's defaults. Change one and press Enter or leave the field to recompute. A value outside the allowed range is refused and the range is shown.",
  },
  {
    title: 'Patterns',
    description:
      'A candlestick pattern draws the close with a marker only on the bars where it fires: an up arrow below the bar for a bullish signal (+100), a down arrow above it for a bearish one (−100).',
  },
  {
    title: 'AI Analysis & Strategy',
    description:
      'Sends the technical data above to Claude for a read on the setup, then lets you chat back. Suggested trades can be built in one click; you confirm size and dollar risk before anything is placed.',
  },
]

// ---------------------------------------------------------------------------
// Sub-components
// ---------------------------------------------------------------------------

function SignalRow({
  label,
  value,
  signal,
}: {
  label: string
  value: string
  signal: 'bullish' | 'bearish' | 'neutral'
}) {
  return (
    <div className="flex items-center justify-between py-1.5">
      <span className="text-xs text-muted-foreground">{label}</span>
      <div className="flex items-center gap-2">
        <span className="text-xs font-medium tabular-nums">{value}</span>
        <Badge
          variant="outline"
          className={cn(
            'text-[10px] px-1.5 py-0',
            signal === 'bullish' && 'text-green-500 border-green-500/30',
            signal === 'bearish' && 'text-red-500 border-red-500/30',
            signal === 'neutral' && 'text-yellow-500 border-yellow-500/30'
          )}
        >
          {signal === 'bullish' ? 'Bullish' : signal === 'bearish' ? 'Bearish' : 'Neutral'}
        </Badge>
      </div>
    </div>
  )
}

// ---------------------------------------------------------------------------
// Main component
// ---------------------------------------------------------------------------

type TrendRange = '6mo' | '1y' | '5y'

const rangeLabels: Record<TrendRange, string> = {
  '6mo': '6 Months',
  '1y': '1 Year',
  '5y': '5 Years',
}

export function AnalysisTab({ symbol }: { symbol: string }) {
  const [signals, setSignals] = useState<TechnicalSignals | null>(null)
  const [trend, setTrend] = useState<TrendData | null>(null)
  const [trendRange, setTrendRange] = useState<TrendRange>('6mo')
  // The AI section is an open conversation: the first turn is the auto-generated
  // analysis, after which the user can chat back to refine it.
  const [messages, setMessages] = useState<ChatMessage[]>([])
  const [chatInput, setChatInput] = useState('')
  const [isLoadingSignals, setIsLoadingSignals] = useState(false)
  const [isLoadingTrend, setIsLoadingTrend] = useState(false)
  const [isLoadingAi, setIsLoadingAi] = useState(false)
  const [aiError, setAiError] = useState<string | null>(null)

  const chatScrollRef = useRef<HTMLDivElement>(null)
  const chatInputRef = useRef<HTMLInputElement>(null)

  // Turn the AI's structured ACTIONS_JSON into buildable trades (same flow as the
  // main Copilot): the "Build trade" button loads them into the review queue and
  // opens ActionReviewModal, which carries the Gate B dollar-downside safeguard.
  const reviewWithFundsCheck = useActionQueueStore((s) => s.setItemsAndOpenWithFundsCheck)

  const visibleMessages = messages.filter((m) => !m.hidden)

  const fetchTechnicals = useCallback(async () => {
    setIsLoadingSignals(true)
    try {
      // Fetch indicators and historical data in parallel
      const [indicatorResults, historicalData] = await Promise.all([
        indicatorsApi.compute(symbol, 'US', '1d', [
          { name: 'SMA', params: { period: 20 } },
          { name: 'SMA', params: { period: 50 } },
          { name: 'SMA', params: { period: 200 } },
          { name: 'RSI', params: { period: 14 } },
          { name: 'MACD', params: { fast: 12, slow: 26, signal: 9 } },
        ]),
        providerCommands.getYahooHistorical(symbol, '1d', '6mo'),
      ])

      // Get current price from historical data
      const latestClose = historicalData.length > 0 ? historicalData[historicalData.length - 1][4] : 0

      const computed = computeSignals(indicatorResults, latestClose)
      setSignals(computed)

      // Also compute initial trend from the same 6mo data
      const trendData = computeTrend(historicalData, latestClose)
      setTrend(trendData)
    } catch (err) {
      console.error('Failed to fetch technicals:', err)
    } finally {
      setIsLoadingSignals(false)
    }
  }, [symbol])

  const fetchTrend = useCallback(async (range: TrendRange) => {
    setIsLoadingTrend(true)
    try {
      const historicalData = await providerCommands.getYahooHistorical(symbol, '1d', range)
      const latestClose = historicalData.length > 0 ? historicalData[historicalData.length - 1][4] : 0
      const trendData = computeTrend(historicalData, latestClose)
      setTrend(trendData)
    } catch (err) {
      console.error('Failed to fetch trend:', err)
    } finally {
      setIsLoadingTrend(false)
    }
  }, [symbol])

  const toAiError = (err: unknown) => {
    const msg = err instanceof Error ? err.message : String(err)
    if (msg.includes('not configured') || msg.includes('API key')) {
      return 'Anthropic API key not configured. Add it in Data Providers settings.'
    }
    return 'Failed to reach the AI. Try again.'
  }

  // Initial analysis (and "Refresh" — starts a fresh conversation). The technical
  // data prompt is stored as a hidden first message so follow-ups keep that context.
  const fetchAiAnalysis = useCallback(async () => {
    if (!signals) return

    setIsLoadingAi(true)
    setAiError(null)
    // Equibles facts are optional: no key or no data leaves the prompt as it was.
    const equibles = await providerCommands.getEquiblesContext(symbol).catch(() => null)
    const prompt = buildAnalysisPrompt(symbol, signals, trend, equibles)
    const promptMsg: ChatMessage = { id: genId(), role: 'user', content: prompt, hidden: true }
    setMessages([promptMsg])
    setChatInput('')

    try {
      const response = await invoke<CopilotResponse>('copilot_send_message', {
        message: prompt,
        conversationHistoryJson: '[]',
      })
      setMessages([
        promptMsg,
        {
          id: genId(),
          role: 'assistant',
          content: response.response_text,
          toolCalls: response.tool_calls_made,
        },
      ])
    } catch (err) {
      setAiError(toAiError(err))
      console.error('AI analysis failed:', err)
    } finally {
      setIsLoadingAi(false)
    }
  }, [symbol, signals, trend])

  // Follow-up turn — passes the full conversation (including the hidden context
  // prompt and every prior turn) so the AI answers in context.
  const sendFollowUp = useCallback(
    async (e: React.FormEvent) => {
      e.preventDefault()
      const text = chatInput.trim()
      if (!text || isLoadingAi) return

      const history = messages.map((m) => ({ role: m.role, content: m.content }))
      setMessages((prev) => [...prev, { id: genId(), role: 'user', content: text }])
      setChatInput('')
      setIsLoadingAi(true)
      setAiError(null)

      try {
        const response = await invoke<CopilotResponse>('copilot_send_message', {
          message: text,
          conversationHistoryJson: JSON.stringify(history),
        })
        setMessages((prev) => [
          ...prev,
          {
            id: genId(),
            role: 'assistant',
            content: response.response_text,
            toolCalls: response.tool_calls_made,
          },
        ])
      } catch (err) {
        setAiError(toAiError(err))
        console.error('AI follow-up failed:', err)
      } finally {
        setIsLoadingAi(false)
        chatInputRef.current?.focus()
      }
    },
    [chatInput, isLoadingAi, messages]
  )

  // Keep the conversation pinned to the latest message.
  useEffect(() => {
    const el = chatScrollRef.current
    if (el) el.scrollTop = el.scrollHeight
  }, [messages, isLoadingAi])

  // Fetch technicals when symbol changes
  useEffect(() => {
    setTrendRange('6mo') // Reset range on symbol change
    fetchTechnicals()
  }, [fetchTechnicals])

  // Refetch trend when range changes (skip initial '6mo' since fetchTechnicals handles it)
  const handleRangeChange = useCallback((range: TrendRange) => {
    setTrendRange(range)
    fetchTrend(range)
  }, [fetchTrend])

  // AI analysis is triggered manually via the Analyze button

  if (isLoadingSignals) {
    return (
      <div className="space-y-4 mt-4">
        <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
          <Card><CardContent className="p-4 space-y-3">
            <Skeleton className="h-4 w-32" />
            <Skeleton className="h-3 w-full" />
            <Skeleton className="h-3 w-full" />
            <Skeleton className="h-3 w-3/4" />
          </CardContent></Card>
          <Card><CardContent className="p-4 space-y-3">
            <Skeleton className="h-4 w-32" />
            <Skeleton className="h-8 w-24" />
            <Skeleton className="h-3 w-full" />
          </CardContent></Card>
        </div>
        <Card><CardContent className="p-4 space-y-3">
          <Skeleton className="h-4 w-48" />
          <Skeleton className="h-3 w-full" />
          <Skeleton className="h-3 w-full" />
          <Skeleton className="h-3 w-2/3" />
        </CardContent></Card>
      </div>
    )
  }

  if (!signals) {
    return (
      <div className="text-center py-12 text-muted-foreground mt-4">
        <AlertTriangle className="h-8 w-8 mx-auto mb-2 opacity-40" />
        <p className="text-sm">Unable to load technical data for {symbol}</p>
        <Button variant="ghost" size="sm" className="mt-2" onClick={fetchTechnicals}>
          <RefreshCw className="h-3 w-3 mr-1" /> Retry
        </Button>
      </div>
    )
  }

  const sentiment = sentimentConfig[signals.overallSentiment]
  const SentimentIcon = sentiment.icon

  return (
    <div className="space-y-4 mt-4">
      {/* Top row: Sentiment + Trade action */}
      <div className="flex items-center justify-between">
        <div className={cn('flex items-center gap-2 rounded-lg border px-4 py-2', sentiment.bg)}>
          <SentimentIcon className={cn('h-5 w-5', sentiment.color)} />
          <div>
            <div className={cn('text-sm font-semibold', sentiment.color)}>{sentiment.label}</div>
            <div className="text-[10px] text-muted-foreground">Technical Sentiment</div>
          </div>
        </div>
        <PlaceOrderDialog
          defaultSymbol={symbol}
          trigger={
            <Button size="sm" className="bg-green-500 hover:bg-green-600 text-white">
              <ShoppingCart className="h-4 w-4 mr-2" />
              Trade {symbol}
            </Button>
          }
        />
      </div>

      {/* Technical signals + Trend projection */}
      <div className="grid grid-cols-1 md:grid-cols-2 gap-4">
        {/* Technical Signals */}
        <Card>
          <CardContent className="p-4">
            <div className="flex items-center gap-1.5 mb-3">
              <Activity className="h-4 w-4 text-muted-foreground" />
              <h4 className="text-sm font-semibold">Technical Signals</h4>
            </div>
            <div className="divide-y divide-border">
              <SignalRow
                label="Price vs SMA 20"
                value={formatPrice(signals.sma20)}
                signal={signals.sma20Signal}
              />
              <SignalRow
                label="Price vs SMA 50"
                value={formatPrice(signals.sma50)}
                signal={signals.sma50Signal}
              />
              <SignalRow
                label="Price vs SMA 200"
                value={formatPrice(signals.sma200)}
                signal={signals.sma200Signal}
              />
              <SignalRow
                label="RSI (14)"
                value={signals.rsi != null ? signals.rsi.toFixed(1) : '--'}
                signal={signals.rsiSignal === 'oversold' ? 'bullish' : signals.rsiSignal === 'overbought' ? 'bearish' : 'neutral'}
              />
              <SignalRow
                label="MACD"
                value={signals.macdLine != null ? signals.macdLine.toFixed(2) : '--'}
                signal={signals.macdSignalType}
              />
              {(signals.goldenCross || signals.deathCross) && (
                <div className="flex items-center justify-between py-1.5">
                  <span className="text-xs text-muted-foreground">SMA Crossover</span>
                  <Badge
                    variant="outline"
                    className={cn(
                      'text-[10px] px-1.5 py-0',
                      signals.goldenCross ? 'text-green-500 border-green-500/30' : 'text-red-500 border-red-500/30'
                    )}
                  >
                    {signals.goldenCross ? 'Golden Cross' : 'Death Cross'}
                  </Badge>
                </div>
              )}
            </div>
          </CardContent>
        </Card>

        {/* Trend Projection */}
        <Card>
          <CardContent className="p-4">
            <div className="flex items-center justify-between mb-3">
              <div className="flex items-center gap-1.5">
                {trend && trend.dailyRate >= 0 ? (
                  <TrendingUp className="h-4 w-4 text-green-500" />
                ) : (
                  <TrendingDown className="h-4 w-4 text-red-500" />
                )}
                <h4 className="text-sm font-semibold">Trend Projection</h4>
                {isLoadingTrend && <Loader2 className="h-3 w-3 animate-spin text-muted-foreground" />}
              </div>
              <div className="flex items-center gap-2">
                {/* Range toggle */}
                <div className="flex rounded-md border overflow-hidden">
                  {(['6mo', '1y', '5y'] as TrendRange[]).map((range) => (
                    <button
                      key={range}
                      onClick={() => handleRangeChange(range)}
                      disabled={isLoadingTrend}
                      className={cn(
                        'px-2 py-0.5 text-[10px] font-medium transition-colors',
                        trendRange === range
                          ? 'bg-primary text-primary-foreground'
                          : 'hover:bg-muted text-muted-foreground'
                      )}
                    >
                      {rangeLabels[range]}
                    </button>
                  ))}
                </div>
                {trend && (
                  <span className="text-[10px] text-muted-foreground">
                    R² {(trend.r2 * 100).toFixed(0)}%
                  </span>
                )}
              </div>
            </div>
            {trend ? (
              <>
                <div className="grid grid-cols-3 gap-2">
                  {trend.projections.map((p) => (
                    <div key={p.label} className="text-center rounded-lg bg-muted/50 border px-2 py-2">
                      <div className="text-[10px] text-muted-foreground font-medium">{p.label}</div>
                      <div className="text-sm font-semibold tabular-nums mt-0.5">{formatPrice(p.price)}</div>
                      <div
                        className={cn(
                          'text-[10px] font-medium tabular-nums',
                          p.changePct >= 0 ? 'text-green-500' : 'text-red-500'
                        )}
                      >
                        {p.changePct >= 0 ? '+' : ''}{p.changePct.toFixed(1)}%
                      </div>
                    </div>
                  ))}
                </div>
                <div className="mt-3 text-center">
                  <div className="text-xs text-muted-foreground">
                    Daily trend: <span className={cn('font-medium tabular-nums', trend.dailyRate >= 0 ? 'text-green-500' : 'text-red-500')}>
                      {trend.dailyRate >= 0 ? '+' : ''}{formatPrice(trend.dailyRate)}/day
                    </span>
                  </div>
                </div>
                <p className="text-[10px] text-muted-foreground text-center mt-2">
                  Linear trend from {rangeLabels[trendRange].toLowerCase()} of data · Speculative, not financial advice
                </p>
              </>
            ) : (
              <div className="text-sm text-muted-foreground text-center py-4">
                Insufficient data for projection
              </div>
            )}
          </CardContent>
        </Card>
      </div>

      {/* Any catalog indicator, with its parameters, plotted */}
      <IndicatorCard symbol={symbol} />

      {/* AI Analysis & Strategy — open conversation */}
      <Card>
        <CardContent className="flex flex-col p-4">
          <div className="mb-3 flex items-center justify-between">
            <div className="flex items-center gap-1.5">
              <Bot className="h-4 w-4 text-primary" />
              <h4 className="text-sm font-semibold">AI Analysis & Strategy</h4>
            </div>
            {visibleMessages.length > 0 && (
              <Button
                variant="ghost"
                size="sm"
                className="h-7 text-xs"
                onClick={fetchAiAnalysis}
                disabled={isLoadingAi}
                title="Start a fresh analysis"
              >
                {isLoadingAi ? (
                  <Loader2 className="h-3 w-3 mr-1 animate-spin" />
                ) : (
                  <RefreshCw className="h-3 w-3 mr-1" />
                )}
                Restart
              </Button>
            )}
          </div>

          {visibleMessages.length === 0 && !isLoadingAi ? (
            aiError ? (
              <div className="py-6 text-center text-sm text-muted-foreground">
                <AlertTriangle className="mx-auto mb-1 h-5 w-5 text-yellow-500" />
                {aiError}
                <div>
                  <Button variant="ghost" size="sm" className="mt-2" onClick={fetchAiAnalysis}>
                    <RefreshCw className="mr-1 h-3 w-3" /> Try again
                  </Button>
                </div>
              </div>
            ) : (
              <div className="py-6 text-center">
                <p className="mb-3 text-sm text-muted-foreground">
                  Get an AI read on {symbol}'s setup, then chat back to refine the strategy.
                </p>
                <Button size="sm" onClick={fetchAiAnalysis} disabled={!signals}>
                  <Bot className="mr-1.5 h-4 w-4" />
                  Analyze {symbol}
                </Button>
              </div>
            )
          ) : (
            <>
              {/* Conversation window */}
              <div ref={chatScrollRef} className="max-h-115 space-y-4 overflow-y-auto pr-1">
                {visibleMessages.map((m) =>
                  m.role === 'user' ? (
                    <div key={m.id} className="flex justify-end">
                      <div className="max-w-[85%] whitespace-pre-wrap rounded-2xl bg-primary px-3 py-2 text-sm text-primary-foreground">
                        {m.content}
                      </div>
                    </div>
                  ) : (
                    <AssistantMessage key={m.id} message={m} onBuild={reviewWithFundsCheck} />
                  )
                )}
                {isLoadingAi && (
                  <div className="flex items-center gap-2 text-sm text-muted-foreground">
                    <Loader2 className="h-4 w-4 animate-spin" />
                    Thinking…
                  </div>
                )}
                {aiError && visibleMessages.length > 0 && (
                  <div className="flex items-center gap-1.5 text-xs text-yellow-500">
                    <AlertTriangle className="h-3.5 w-3.5 shrink-0" /> {aiError}
                  </div>
                )}
              </div>

              {/* Follow-up input */}
              <form onSubmit={sendFollowUp} className="mt-3 flex items-center gap-2">
                <Input
                  ref={chatInputRef}
                  value={chatInput}
                  onChange={(e) => setChatInput(e.target.value)}
                  placeholder={`Ask a follow-up about ${symbol}…`}
                  disabled={isLoadingAi}
                  className="h-9 text-sm"
                />
                <Button
                  type="submit"
                  size="sm"
                  className="h-9 w-9 shrink-0 p-0"
                  disabled={isLoadingAi || !chatInput.trim()}
                >
                  <Send className="h-4 w-4" />
                </Button>
              </form>
            </>
          )}
        </CardContent>
      </Card>

      <ActionReviewModal />
      <HelpButton pageTitle="Analysis" items={ANALYSIS_HELP} />
    </div>
  )
}

// Simple inline bold renderer for **text**
function renderInlineBold(text: string) {
  const parts = text.split(/(\*\*[^*]+\*\*)/)
  return parts.map((part, i) => {
    if (part.startsWith('**') && part.endsWith('**')) {
      return <strong key={i}>{part.slice(2, -2)}</strong>
    }
    return <span key={i}>{part}</span>
  })
}

// Lightweight line-by-line renderer for the AI's markdown (the ACTIONS_JSON
// comment block is stripped first so it never shows in the conversation).
function renderAnalysisMarkdown(text: string) {
  const display = text.replace(/<!--\s*ACTIONS_JSON[\s\S]*?-->/g, '').trim()
  return display.split('\n').map((line, i) => {
    if (!line.trim()) return <br key={i} />
    if (line.startsWith('### '))
      return <h3 key={i} className="mt-3 mb-1 text-sm font-semibold">{line.replace('### ', '')}</h3>
    if (line.startsWith('## '))
      return <h2 key={i} className="mt-4 mb-1 text-base font-semibold">{line.replace('## ', '')}</h2>
    if (line.startsWith('**') && line.endsWith('**'))
      return <p key={i} className="mt-2 font-semibold">{line.replace(/\*\*/g, '')}</p>
    if (line.startsWith('- '))
      return <li key={i} className="ml-4 list-disc text-sm">{renderInlineBold(line.slice(2))}</li>
    return <p key={i} className="text-sm">{renderInlineBold(line)}</p>
  })
}

const formatTool = (name: string) =>
  name.replace(/_/g, ' ').replace(/\b\w/g, (c) => c.toUpperCase())

// One assistant turn: rendered analysis + any tools it used + a one-click
// "Build trade" for the concrete order(s) embedded in its ACTIONS_JSON.
function AssistantMessage({
  message,
  onBuild,
}: {
  message: ChatMessage
  onBuild: (items: OrderRecommendation[]) => void
}) {
  const rawActions = useMemo(
    () => parseActionsFromMarkdown(message.content, 'copilot'),
    [message.content]
  )
  const { actions, notice: fundsNotice } = useAffordableActions(rawActions)
  return (
    <div className="space-y-2">
      <div className="prose prose-sm dark:prose-invert max-w-none text-sm leading-relaxed">
        {renderAnalysisMarkdown(message.content)}
      </div>
      {message.toolCalls && message.toolCalls.length > 0 && (
        <div className="flex flex-wrap items-center gap-1.5">
          <Wrench className="h-3 w-3 shrink-0 text-muted-foreground" />
          {message.toolCalls.map((tc, i) => (
            <Badge key={i} variant="secondary" className="px-2 py-0 text-[10px] font-semibold">
              {formatTool(tc.tool_name)}
            </Badge>
          ))}
        </div>
      )}
      {(actions.length > 0 || fundsNotice) && (
        <div className="space-y-2 border-t border-border pt-2">
          {fundsNotice && <p className="text-xs text-muted-foreground">{fundsNotice}</p>}
          {actions.length > 0 && (
            <div className="flex items-center justify-between gap-3">
              <p className="text-xs text-muted-foreground">
                {actions.length} suggested trade{actions.length !== 1 ? 's' : ''}. You confirm size
                and the dollar risk before anything is placed.
              </p>
              <Button size="sm" className="h-9 shrink-0" onClick={() => onBuild(actions)}>
                <ShoppingCart className="mr-1.5 h-4 w-4" />
                Build {actions.length} trade{actions.length !== 1 ? 's' : ''}
              </Button>
            </div>
          )}
        </div>
      )}
    </div>
  )
}

// ---------------------------------------------------------------------------
// Indicator card: any catalog indicator, with its parameters, plotted
// ---------------------------------------------------------------------------

/** SMA(1) is the close series itself: the price line under overlays and pattern markers. */
const PRICE_LINE_REQUEST: IndicatorRequest = { name: 'SMA', params: { period: 1 } }

function humanizeParam(name: string): string {
  const words = name.replace(/_/g, ' ')
  return words.charAt(0).toUpperCase() + words.slice(1)
}

function paramLabel(p: ParamSpec): string {
  return p.kind === 'matype' ? `${humanizeParam(p.name)} (0 SMA … 8 T3)` : humanizeParam(p.name)
}

/** Bars are labelled by their calendar date; intraday stamps display in Eastern time. */
function formatBarTime(ts: string): string {
  if (ts.length <= 10) return ts
  const d = new Date(ts)
  if (Number.isNaN(d.getTime())) return ts
  return `${new Intl.DateTimeFormat('en-US', {
    timeZone: 'America/New_York',
    month: 'short',
    day: 'numeric',
    year: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
    hour12: true,
  }).format(d)} ET`
}

function formatIndicatorValue(v: number | null): string {
  if (v == null || !Number.isFinite(v)) return '--'
  return Math.abs(v) >= 1000
    ? v.toLocaleString('en-US', { maximumFractionDigits: 0 })
    : v.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 })
}

function lastDefined(values: (number | null)[]): number | null {
  for (let i = values.length - 1; i >= 0; i--) {
    const v = values[i]
    if (v != null && Number.isFinite(v)) return v
  }
  return null
}

/** Tauri rejects with the serialized AppError ({ code, message }); keep the human part. */
function indicatorErrorMessage(err: unknown): string {
  const raw =
    typeof err === 'string'
      ? err
      : err && typeof err === 'object' && typeof (err as { message?: unknown }).message === 'string'
        ? (err as { message: string }).message
        : ''
  const message = raw.replace(/^(Internal error: )?(Validation error: )?/, '').trim()
  return message || 'The indicator could not be computed.'
}

interface ChartPalette {
  text: string
  grid: string
  price: string
  lines: string[]
  bullish: string
  bearish: string
}

/**
 * Resolve a CSS color token to a canvas-safe rgb() string: lightweight-charts
 * draws on canvas, which cannot read CSS variables, and its own color parser
 * does not know oklch(). Falls back when the token is missing or unparsable.
 */
function cssColor(variable: string, fallback: string): string {
  if (typeof document === 'undefined') return fallback
  const raw = getComputedStyle(document.documentElement).getPropertyValue(variable).trim()
  if (!raw) return fallback
  // The older tokens are bare HSL triplets ("240 10% 3.9%").
  const value = /^[\d.]+\s+[\d.]+%\s+[\d.]+%$/.test(raw) ? `hsl(${raw})` : raw
  const canvas = document.createElement('canvas')
  canvas.width = 1
  canvas.height = 1
  const ctx = canvas.getContext('2d')
  if (!ctx) return fallback
  ctx.fillStyle = '#010203'
  ctx.fillStyle = value
  if (ctx.fillStyle === '#010203') return fallback
  ctx.clearRect(0, 0, 1, 1)
  ctx.fillRect(0, 0, 1, 1)
  const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data
  return a === 255 ? `rgb(${r}, ${g}, ${b})` : `rgba(${r}, ${g}, ${b}, ${(a / 255).toFixed(3)})`
}

function chartPalette(isDark: boolean): ChartPalette {
  return {
    text: cssColor('--muted-foreground', isDark ? '#a6adbb' : '#333333'),
    grid: cssColor('--border', isDark ? 'rgba(166, 173, 187, 0.1)' : 'rgba(0, 0, 0, 0.08)'),
    price: cssColor('--muted-foreground', isDark ? '#a6adbb' : '#6b7280'),
    lines: [
      cssColor('--chart-1', '#3b82f6'),
      cssColor('--chart-2', '#f59e0b'),
      cssColor('--chart-3', '#8b5cf6'),
    ],
    bullish: cssColor('--color-green-500', '#22c55e'),
    bearish: cssColor('--color-red-500', '#ef4444'),
  }
}

/** Daily bars: one point per calendar day, ascending; nulls (before the lookback) are skipped. */
function toLineData(timestamps: string[], values: (number | null)[]): LineData<Time>[] {
  const data: LineData<Time>[] = []
  let lastDay = ''
  for (let i = 0; i < timestamps.length; i++) {
    const v = values[i]
    const day = timestamps[i].slice(0, 10)
    if (v == null || !Number.isFinite(v) || day <= lastDay) continue
    lastDay = day
    data.push({ time: day as Time, value: v })
  }
  return data
}

function IndicatorChart({
  spec,
  result,
  price,
  palette,
}: {
  spec: IndicatorSpec
  result: IndicatorResult
  price: IndicatorResult | null
  palette: ChartPalette
}) {
  const containerRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    const container = containerRef.current
    if (!container) return

    const chart = createChart(container, {
      width: container.offsetWidth || 600,
      height: 260,
      layout: {
        background: { type: ColorType.Solid, color: 'transparent' },
        textColor: palette.text,
      },
      grid: {
        vertLines: { color: palette.grid },
        horzLines: { color: palette.grid },
      },
      rightPriceScale: { borderColor: palette.grid, scaleMargins: { top: 0.1, bottom: 0.1 } },
      timeScale: { borderColor: palette.grid, timeVisible: false, secondsVisible: false },
      crosshair: { mode: CrosshairMode.Normal },
    })

    const timestamps = result.values.map((p) => p.timestamp)
    const isPattern = spec.group === 'Patterns'

    if (price) {
      const closes = price.outputs[0]?.[1] ?? price.values.map((p) => p.value)
      const priceSeries = chart.addSeries(LineSeries, {
        color: palette.price,
        lineWidth: 1,
        title: 'Close',
        priceLineVisible: false,
        lastValueVisible: isPattern,
      })
      priceSeries.setData(
        toLineData(
          price.values.map((p) => p.timestamp),
          closes
        )
      )
      if (isPattern) {
        // Markers only where the pattern fired: +100 bullish, −100 bearish.
        const values = result.outputs[0]?.[1] ?? []
        const markers: SeriesMarker<Time>[] = []
        for (let i = 0; i < timestamps.length; i++) {
          const v = values[i]
          if (!v) continue
          markers.push({
            time: timestamps[i].slice(0, 10) as Time,
            position: v > 0 ? 'belowBar' : 'aboveBar',
            shape: v > 0 ? 'arrowUp' : 'arrowDown',
            color: v > 0 ? palette.bullish : palette.bearish,
          })
        }
        createSeriesMarkers(priceSeries, markers)
      }
    }

    if (!isPattern) {
      result.outputs.slice(0, palette.lines.length).forEach(([name, values], k) => {
        const series = chart.addSeries(LineSeries, {
          color: palette.lines[k],
          lineWidth: 2,
          title: name === 'value' ? spec.name : name,
          priceLineVisible: false,
        })
        series.setData(toLineData(timestamps, values))
      })
    }

    chart.timeScale().fitContent()

    const observer = new ResizeObserver(() => chart.applyOptions({ width: container.offsetWidth }))
    observer.observe(container)

    return () => {
      observer.disconnect()
      chart.remove()
    }
  }, [spec, result, price, palette])

  return <div ref={containerRef} className="w-full" style={{ height: 260 }} />
}

function IndicatorSummary({
  spec,
  result,
  palette,
}: {
  spec: IndicatorSpec
  result: IndicatorResult
  palette: ChartPalette
}) {
  const bars = result.values.length
  const lastBar = bars > 0 ? formatBarTime(result.values[bars - 1].timestamp) : null

  if (spec.group === 'Patterns') {
    const values = result.outputs[0]?.[1] ?? []
    let bullish = 0
    let bearish = 0
    let latestIndex = -1
    for (let i = 0; i < values.length; i++) {
      const v = values[i]
      if (!v) continue
      if (v > 0) bullish++
      else bearish++
      latestIndex = i
    }
    const latest =
      latestIndex >= 0
        ? `latest ${values[latestIndex]! > 0 ? 'bullish' : 'bearish'} on ${formatBarTime(result.values[latestIndex].timestamp)}`
        : null
    return (
      <p className="mt-2 text-[10px] text-muted-foreground tabular-nums">
        {bullish + bearish === 0
          ? `No ${spec.label} in the last ${bars} bars`
          : `${bullish} bullish · ${bearish} bearish in ${bars} bars · ${latest}`}
      </p>
    )
  }

  return (
    <p className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-[10px] text-muted-foreground tabular-nums">
      {result.outputs.slice(0, palette.lines.length).map(([name, values], k) => (
        <span key={name} className="inline-flex items-center gap-1">
          <span
            className="inline-block h-2 w-2 rounded-full"
            style={{ backgroundColor: palette.lines[k] }}
          />
          {name === 'value' ? spec.name : name}: {formatIndicatorValue(lastDefined(values))}
        </span>
      ))}
      {lastBar && <span>as of {lastBar}</span>}
    </p>
  )
}

function IndicatorCard({ symbol }: { symbol: string }) {
  const { mode } = useThemeStore()
  const palette = useMemo(() => chartPalette(mode === 'dark'), [mode])

  const [catalog, setCatalog] = useState<IndicatorSpec[]>([])
  const [catalogError, setCatalogError] = useState<string | null>(null)
  const [selected, setSelected] = useState('SMA')
  // Text in the parameter inputs (uncommitted) and the values last computed with.
  const [draft, setDraft] = useState<Record<string, string>>({})
  const [applied, setApplied] = useState<Record<string, number>>({})
  const [result, setResult] = useState<IndicatorResult | null>(null)
  const [price, setPrice] = useState<IndicatorResult | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [isLoading, setIsLoading] = useState(false)
  const requestId = useRef(0)

  const spec = useMemo(() => catalog.find((s) => s.name === selected) ?? null, [catalog, selected])

  const loadCatalog = useCallback(async () => {
    setCatalogError(null)
    try {
      setCatalog(await indicatorsApi.catalog())
    } catch (err) {
      console.error('Failed to load the indicator catalog:', err)
      setCatalogError(indicatorErrorMessage(err))
    }
  }, [])

  useEffect(() => {
    loadCatalog()
  }, [loadCatalog])

  const compute = useCallback(async () => {
    if (!spec) return
    const id = ++requestId.current
    setIsLoading(true)
    setError(null)
    try {
      const withPrice = spec.group === 'Overlap' || spec.group === 'Patterns'
      const requests: IndicatorRequest[] = [{ name: spec.name, params: applied }]
      if (withPrice) requests.push(PRICE_LINE_REQUEST)
      const results = await indicatorsApi.compute(symbol, 'US', '1d', requests)
      if (id !== requestId.current) return
      setResult(results[0] ?? null)
      setPrice(withPrice ? (results[1] ?? null) : null)
    } catch (err) {
      if (id !== requestId.current) return
      console.error('Failed to compute indicator:', err)
      setResult(null)
      setPrice(null)
      setError(indicatorErrorMessage(err))
    } finally {
      if (id === requestId.current) setIsLoading(false)
    }
  }, [spec, applied, symbol])

  useEffect(() => {
    compute()
  }, [compute])

  const selectIndicator = (name: string) => {
    setSelected(name)
    setDraft({})
    setApplied({})
    setResult(null)
    setPrice(null)
  }

  const commitParam = (p: ParamSpec) => {
    const text = draft[p.name]
    if (text === undefined) return
    const n = Number(text)
    if (text.trim() === '' || Number.isNaN(n)) {
      // Cleared or unparsable: back to the default.
      setDraft(({ [p.name]: _dropped, ...rest }) => rest)
      setApplied(({ [p.name]: _dropped, ...rest }) => rest)
      return
    }
    setApplied((prev) => (prev[p.name] === n ? prev : { ...prev, [p.name]: n }))
  }

  const barCount = result?.values.length ?? 0

  return (
    <Card>
      <CardContent className="p-4">
        <div className="mb-3 flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-1.5">
            <ChartLine className="h-4 w-4 shrink-0 text-muted-foreground" />
            <h4 className="text-sm font-semibold">Indicators</h4>
            {isLoading && <Loader2 className="h-3 w-3 animate-spin text-muted-foreground" />}
          </div>
          {spec && (
            <span className="truncate text-[10px] text-muted-foreground">
              {spec.group} · {spec.label}
            </span>
          )}
        </div>

        {catalogError ? (
          <div className="flex h-65 flex-col items-center justify-center gap-2 rounded-lg border border-destructive/40 px-4 text-center text-sm text-muted-foreground">
            <AlertTriangle className="h-5 w-5 text-destructive" />
            <span>{catalogError}</span>
            <Button variant="ghost" size="sm" onClick={loadCatalog}>
              <RefreshCw className="mr-1 h-3 w-3" /> Retry
            </Button>
          </div>
        ) : (
          <>
            <div className="flex flex-wrap items-end gap-4">
              <div className="flex min-w-60 flex-1 flex-col gap-1.5">
                <Label
                  htmlFor="indicator-select"
                  className="text-xs font-semibold text-muted-foreground"
                >
                  Indicator
                </Label>
                <IndicatorSelect
                  id="indicator-select"
                  value={selected}
                  onChange={selectIndicator}
                  specs={catalog}
                  disabled={catalog.length === 0}
                />
              </div>
              {spec?.params.map((p) => (
                <div key={p.name} className="flex flex-col gap-1.5">
                  <Label
                    htmlFor={`indicator-param-${p.name}`}
                    className="text-xs font-semibold text-muted-foreground"
                  >
                    {paramLabel(p)}
                  </Label>
                  <Input
                    id={`indicator-param-${p.name}`}
                    type="number"
                    inputMode="decimal"
                    className="h-8 w-28 text-xs tabular-nums md:text-xs"
                    min={p.min}
                    max={p.max}
                    step={p.kind === 'float' ? 'any' : 1}
                    value={draft[p.name] ?? String(applied[p.name] ?? p.default)}
                    onChange={(e) => setDraft((d) => ({ ...d, [p.name]: e.target.value }))}
                    onBlur={() => commitParam(p)}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter') {
                        e.preventDefault()
                        commitParam(p)
                      }
                    }}
                  />
                </div>
              ))}
            </div>

            <div className="mt-3">
              {error ? (
                <div className="flex h-65 flex-col items-center justify-center gap-2 rounded-lg border border-destructive/40 px-4 text-center text-sm text-muted-foreground">
                  <AlertTriangle className="h-5 w-5 text-destructive" />
                  <span>{error}</span>
                  <Button variant="ghost" size="sm" onClick={compute}>
                    <RefreshCw className="mr-1 h-3 w-3" /> Retry
                  </Button>
                </div>
              ) : !result || !spec ? (
                <Skeleton className="h-65 w-full" />
              ) : barCount === 0 ? (
                <div className="flex h-65 items-center justify-center text-sm text-muted-foreground">
                  No bars available for {symbol}
                </div>
              ) : (
                <>
                  <IndicatorChart spec={spec} result={result} price={price} palette={palette} />
                  <IndicatorSummary spec={spec} result={result} palette={palette} />
                </>
              )}
            </div>
          </>
        )}
      </CardContent>
    </Card>
  )
}

// ---------------------------------------------------------------------------
// AI Prompt Builder
// ---------------------------------------------------------------------------

export function buildAnalysisPrompt(
  symbol: string,
  signals: TechnicalSignals,
  trend: TrendData | null,
  equibles: EquiblesContext | null = null
): string {
  const parts: string[] = []

  parts.push(`Analyze ${symbol} and provide actionable trading strategy recommendations.`)
  parts.push('')
  parts.push('Here is the current technical data:')
  parts.push(`- Current Price: $${signals.currentPrice.toFixed(2)}`)
  parts.push(`- SMA 20: ${signals.sma20 != null ? '$' + signals.sma20.toFixed(2) : 'N/A'} (Price ${signals.sma20Signal})`)
  parts.push(`- SMA 50: ${signals.sma50 != null ? '$' + signals.sma50.toFixed(2) : 'N/A'} (Price ${signals.sma50Signal})`)
  parts.push(`- SMA 200: ${signals.sma200 != null ? '$' + signals.sma200.toFixed(2) : 'N/A'} (Price ${signals.sma200Signal})`)
  if (signals.goldenCross) parts.push('- SMA 50/200: GOLDEN CROSS (bullish)')
  if (signals.deathCross) parts.push('- SMA 50/200: DEATH CROSS (bearish)')
  parts.push(`- RSI (14): ${signals.rsi != null ? signals.rsi.toFixed(1) : 'N/A'} (${signals.rsiSignal})`)
  parts.push(`- MACD: ${signals.macdLine != null ? signals.macdLine.toFixed(2) : 'N/A'}, Signal: ${signals.macdSignal != null ? signals.macdSignal.toFixed(2) : 'N/A'} (${signals.macdSignalType})`)
  parts.push(`- Overall Technical Sentiment: ${signals.overallSentiment.replace('_', ' ').toUpperCase()}`)

  if (trend) {
    parts.push('')
    parts.push('6-Month Linear Trend:')
    parts.push(`- Daily rate: $${trend.dailyRate.toFixed(2)}/day`)
    parts.push(`- R² fit: ${(trend.r2 * 100).toFixed(1)}%`)
    for (const p of trend.projections) {
      parts.push(`- ${p.label} projection: $${p.price.toFixed(2)} (${p.changePct >= 0 ? '+' : ''}${p.changePct.toFixed(1)}%)`)
    }
  }

  if (equibles && equibles.lines.length > 0) {
    const fetched = equibles.fetched_at ? `, fetched ${equibles.fetched_at.slice(0, 10)}` : ''
    parts.push('')
    parts.push(`Equibles data (short interest, insider activity, last earnings call, buybacks${fetched}):`)
    for (const line of equibles.lines) parts.push(`- ${line}`)
    parts.push('Where it bears on the strategy, use the Equibles data and say it comes from Equibles.')
  }

  parts.push('')
  parts.push('IMPORTANT: Do NOT use any tools. All the data you need is provided above. Analyze it directly.')
  parts.push('')
  parts.push('Based on the technical data above, provide your analysis in the following format:')
  parts.push('')
  parts.push('## What\'s Driving the Trend')
  parts.push('Based on the technical indicators and price action, explain what the data suggests about current momentum, trend strength, and likely drivers (sector dynamics, technical patterns, mean reversion, etc.).')
  parts.push('')
  parts.push('## Strategy Recommendations')
  parts.push('For each, give a specific price level derived from the technical data and reasoning:')
  parts.push('- **Market Buy**: Should an investor buy at current price? Why or why not based on the indicators?')
  parts.push('- **Limit Buy**: A better entry price to wait for based on support levels (SMAs, trend)')
  parts.push('- **Stop Loss**: Where to place protective stop — use nearest SMA or technical level')
  parts.push('- **Take Profit**: Target price levels based on resistance and projections')
  parts.push('- **Overall Recommendation**: Buy / Hold / Wait / Avoid — with a 1-sentence summary')
  parts.push('')
  parts.push('## Risk Factors')
  parts.push('Key technical and market risks that could invalidate this analysis.')
  parts.push('')
  parts.push('Be specific with dollar amounts. Keep it concise but actionable. Do not call any tools.')
  parts.push('')
  parts.push(
    `After your prose, append the structured ACTIONS_JSON block (exactly as defined in your system instructions) for the concrete ENTRY order your analysis points to, so the user can build it in one click. They confirm size and acknowledge the dollar downside before anything is placed. Rules:`
  )
  parts.push(
    `- If you recommend buying/selling ${symbol} at the current price, emit a MARKET order.`
  )
  parts.push(
    `- If you recommend WAITING for a better entry at a specific price (a limit buy at a support level), emit a LIMIT order at that price. A resting limit order is exactly how the user acts on a "wait for the pullback" thesis — do NOT omit it just because your stance is "wait". If you give a price range, use the price you'd actually want filled.`
  )
  parts.push(
    `- Propose a sensible starter quantity. Set "exchange" to the symbol's US listing (e.g. "NASDAQ" or "NYSE").`
  )
  parts.push(
    `- Only omit the block entirely for a pure "avoid" with no entry price. Do NOT emit SELL or stop orders for ${symbol} unless the user already holds it. Put your Stop Loss price on the entry order as "stopLoss" (it is attached to the buy and switches on once the buy fills); take-profit can be set after the entry fills.`
  )

  return parts.join('\n')
}
