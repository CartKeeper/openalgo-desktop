// @vitest-environment jsdom
import '@/test/setup'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { LadderSuggestion } from '@/api/tauri-client'
import { LadderWatchCard } from './LadderWatchCard'

const mocks = vi.hoisted(() => {
  const series = { setData: vi.fn(), createPriceLine: vi.fn() }
  const chart = {
    addSeries: vi.fn(() => series),
    timeScale: vi.fn(() => ({ fitContent: vi.fn() })),
    applyOptions: vi.fn(),
    remove: vi.fn(),
  }
  return {
    series,
    chart,
    createChart: vi.fn(() => chart),
    getOrders: vi.fn(),
    getYahooHistorical: vi.fn(),
    getLadderSuggestion: vi.fn(),
    getSymbols: vi.fn(),
    add: vi.fn(),
    remove: vi.fn(),
    getFunds: vi.fn(),
    openReview: vi.fn(),
  }
})

vi.mock('lightweight-charts', () => ({
  createChart: mocks.createChart,
  ColorType: { Solid: 'solid' },
  LineSeries: 'Line',
  LineStyle: { Dotted: 1, Dashed: 2 },
}))
vi.mock('@/api/trading', () => ({ tradingApi: { getOrders: mocks.getOrders } }))
vi.mock('@/api/tauri-client', () => ({
  providerCommands: {
    getYahooHistorical: mocks.getYahooHistorical,
    getLadderSuggestion: mocks.getLadderSuggestion,
  },
  ladderWatchCommands: { getSymbols: mocks.getSymbols, add: mocks.add, remove: mocks.remove },
  fundsCommands: { getFunds: mocks.getFunds },
}))
vi.mock('@/stores/actionQueueStore', () => ({
  useActionQueueStore: { getState: () => ({ setItemsAndOpenWithFundsCheck: mocks.openReview }) },
}))

// The shared setup's ResizeObserver stub can't be built with `new`; the card's chart needs one.
class FakeResizeObserver {
  observe = vi.fn()
  unobserve = vi.fn()
  disconnect = vi.fn()
}
window.ResizeObserver = FakeResizeObserver as unknown as typeof ResizeObserver

const order = (o: Record<string, unknown>) => ({
  pricetype: 'LIMIT',
  price: 0,
  trigger_price: 0,
  order_status: 'open',
  ...o,
})

// The CMI ladder bracket (sell and stop held until the buy fills) and an NVDA buy.
const book = [
  order({ symbol: 'CMI', action: 'BUY', price: 450.69 }),
  order({ symbol: 'CMI', action: 'SELL', price: 727.59, order_status: 'held' }),
  order({ symbol: 'CMI', action: 'SELL', pricetype: 'SL-M', trigger_price: 420.94, order_status: 'held' }),
  order({ symbol: 'NVDA', action: 'BUY', price: 150.5 }),
]

const bars = [
  ['2026-12-02 19:30:00', 0, 0, 0, 452.1, 0],
  ['2026-12-02 19:35:00', 0, 0, 0, 453.31, 0],
]

/** NVDA as read live on 2026-12-04: stop $121.47, sell at the Oct 6 high. */
const suggestion = (symbol: string, o: Partial<LadderSuggestion> = {}): LadderSuggestion => ({
  symbol,
  price: 139.46,
  price_is_live: true,
  old_high: 239.24,
  old_high_date: '2026-10-06',
  fell_pct: 41.7,
  below_old_high_pct: 41.7,
  rise_to_old_high_pct: 71.5,
  back_above_20d_on: null,
  sell_at: 239.24,
  stop_price: 121.47,
  stop_pct: 12.9,
  stop_reason: '2× its usual daily move of 6.5%',
  fell_enough: true,
  room_left: true,
  turned_up: false,
  sizing: null,
  exchange: 'NASDAQ',
  price_at: '2026-12-04T14:23:05.123456789Z',
  ...o,
})

const priceLines = () => mocks.series.createPriceLine.mock.calls.map(([l]) => [l.title, l.price])
const dottedLines = () =>
  mocks.series.createPriceLine.mock.calls.filter(([l]) => l.lineStyle === 1).map(([l]) => [l.title, l.price])

const watchList = (...symbols: string[]) =>
  mocks.getSymbols.mockResolvedValue(symbols.map((symbol, id) => ({ id, symbol, added_at: '' })))

describe('LadderWatchCard', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mocks.getOrders.mockResolvedValue({ status: 'success', data: { orders: book } })
    watchList('AAPL', 'NVDA')
    mocks.getYahooHistorical.mockResolvedValue(bars)
    mocks.getFunds.mockResolvedValue({ available_cash: 633.12 })
    mocks.getLadderSuggestion.mockImplementation((symbol: string) => Promise.resolve(suggestion(symbol)))
    mocks.openReview.mockResolvedValue(undefined)
  })

  it("lists stocks with open orders, then Ladder Watch's list, and charts the first with its bracket's lines", async () => {
    render(<LadderWatchCard positions={[]} />)

    // The first stock with open orders is picked, and today's range.
    await screen.findByRole('button', { name: 'CMI', pressed: true })
    expect(screen.getAllByRole('button', { pressed: true }).map((b) => b.textContent)).toEqual(['CMI', '1D'])
    expect(screen.getByRole('button', { name: 'NVDA' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'AAPL' })).toBeInTheDocument()

    await waitFor(() => expect(mocks.series.setData).toHaveBeenCalled())
    expect(mocks.getYahooHistorical).toHaveBeenCalledWith('CMI', '5m', '1d')
    expect(priceLines()).toEqual([
      ['Sell', 727.59],
      ['Buy', 450.69],
      ['Stop', 420.94],
    ])
    expect(screen.getByText('$453.31')).toBeInTheDocument()
    expect(screen.getByTestId('ladder-watch-lines')).toHaveTextContent('Sell$727.59Buy$450.69Stop$420.94')
    // A buy is already working on CMI, so there's nothing to suggest.
    expect(await screen.findByText('You already have a buy order working on CMI.')).toBeInTheDocument()
  })

  it('switches to another stock, with what was paid for shares already held', async () => {
    const user = userEvent.setup()
    render(<LadderWatchCard positions={[{ symbol: 'NVDA', quantity: 6, average_price: 144.2 }]} />)

    await user.click(await screen.findByRole('button', { name: 'NVDA' }))
    await waitFor(() => expect(mocks.getYahooHistorical).toHaveBeenCalledWith('NVDA', '5m', '1d'))
    await waitFor(() =>
      expect(screen.getByTestId('ladder-watch-lines')).toHaveTextContent('Buy$150.50Paid$144.20')
    )
  })

  it('reloads the prices for a longer range', async () => {
    const user = userEvent.setup()
    render(<LadderWatchCard positions={[]} />)

    await user.click(await screen.findByRole('button', { name: '1M' }))
    await waitFor(() => expect(mocks.getYahooHistorical).toHaveBeenCalledWith('CMI', '1d', '1mo'))
  })

  it('says a Ladder Watch stock has no order lines', async () => {
    const user = userEvent.setup()
    render(<LadderWatchCard positions={[]} />)

    await user.click(await screen.findByRole('button', { name: 'AAPL' }))
    expect(await screen.findByText('No open orders or shares in AAPL.')).toBeInTheDocument()
  })

  it('shows a retry when the prices fail to load', async () => {
    mocks.getYahooHistorical.mockRejectedValueOnce(new Error('offline'))
    const user = userEvent.setup()
    render(<LadderWatchCard positions={[]} />)

    expect(await screen.findByText("Couldn't load CMI's prices.")).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Retry' }))
    await waitFor(() => expect(mocks.series.setData).toHaveBeenCalled())
  })

  it('says there is nothing to watch with no open orders and an empty list', async () => {
    mocks.getOrders.mockResolvedValue({ status: 'success', data: { orders: [] } })
    watchList()
    render(<LadderWatchCard positions={[]} />)

    expect(
      await screen.findByText(
        'Nothing to watch yet. Use Add to put a stock here; stocks with open orders show up on their own.'
      )
    ).toBeInTheDocument()
    expect(mocks.getYahooHistorical).not.toHaveBeenCalled()
    expect(mocks.getLadderSuggestion).not.toHaveBeenCalled()
  })
})

describe('LadderWatchCard suggestions', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mocks.getOrders.mockResolvedValue({ status: 'success', data: { orders: [] } })
    watchList('NVDA')
    mocks.getYahooHistorical.mockResolvedValue(bars)
    mocks.getFunds.mockResolvedValue({ available_cash: 633.12 })
    mocks.getLadderSuggestion.mockImplementation((symbol: string) => Promise.resolve(suggestion(symbol)))
    mocks.openReview.mockResolvedValue(undefined)
  })

  const nvdaShares = [{ symbol: 'NVDA', exchange: 'NASDAQ', quantity: 7, average_price: 150 }]

  it('suggests a stop and a sell for shares with neither, and queues them as one order', async () => {
    const user = userEvent.setup()
    render(<LadderWatchCard positions={nvdaShares} />)

    const panel = await screen.findByTestId('ladder-suggestion')
    await waitFor(() => expect(panel).toHaveTextContent('Sell at$239.24'))
    expect(panel).toHaveTextContent(/Set from the latest trade, \$139\.46 \((Dec 4, )?9:23 AM ET\)\./)
    expect(panel).toHaveTextContent('its 6-month high from Oct 6, 71.5% above $139.46.')
    expect(panel).toHaveTextContent(
      'Stop at$121.47The stop is 12.9% below the latest trade: 2× its usual daily move of 6.5%.'
    )
    expect(panel).toHaveTextContent('Your 7 shares: $1,674.68 if it sells, $850.29 if the stop sells.')
    expect(mocks.getLadderSuggestion).toHaveBeenCalledWith('NVDA', 633.12)

    // Drawn dotted, apart from the dashed lines of working orders.
    await waitFor(() =>
      expect(dottedLines()).toEqual([
        ['Suggested sell', 239.24],
        ['Suggested stop', 121.47],
      ])
    )
    expect(screen.getByTestId('ladder-watch-lines')).toHaveTextContent(
      'Paid$150.00Suggested sell$239.24Suggested stop$121.47'
    )

    await user.click(screen.getByRole('button', { name: 'Review stop and sell' }))
    expect(mocks.openReview).toHaveBeenCalledTimes(1)
    const [[queued]] = mocks.openReview.mock.calls
    expect(queued).toEqual([
      expect.objectContaining({
        symbol: 'NVDA',
        exchange: 'NASDAQ',
        side: 'SELL',
        quantity: 7,
        orderType: 'LIMIT',
        price: 239.24,
        stopLoss: 121.47,
        validity: 'GTC',
        source: 'ladder-watch',
      }),
    ])
    expect(queued[0].takeProfit).toBeUndefined()
  })

  it('suggests a stop alone at or above the old high', async () => {
    mocks.getLadderSuggestion.mockResolvedValue(suggestion('NVDA', { sell_at: null }))
    const user = userEvent.setup()
    render(<LadderWatchCard positions={nvdaShares} />)

    const panel = await screen.findByTestId('ladder-suggestion')
    await waitFor(() => expect(panel).toHaveTextContent("It's at or above its 6-month high of $239.24"))
    expect(panel).not.toHaveTextContent('Sell at')
    await user.click(screen.getByRole('button', { name: 'Review stop' }))
    expect(mocks.openReview.mock.calls[0][0]).toEqual([
      expect.objectContaining({ side: 'SELL', orderType: 'SL-M', triggerPrice: 121.47, quantity: 7 }),
    ])
  })

  it('shows only the missing line, with no button, when a stop is already working', async () => {
    mocks.getOrders.mockResolvedValue({
      status: 'success',
      data: { orders: [order({ symbol: 'NVDA', action: 'SELL', pricetype: 'SL-M', trigger_price: 130 })] },
    })
    render(<LadderWatchCard positions={nvdaShares} />)

    const panel = await screen.findByTestId('ladder-suggestion')
    await waitFor(() => expect(panel).toHaveTextContent('Sell at$239.24'))
    expect(panel).not.toHaveTextContent('Stop at')
    expect(panel).toHaveTextContent(
      "No button: NVDA already has a working stop, and the broker won't take a second sell order on the same shares."
    )
    expect(screen.queryByRole('button', { name: /^Review/ })).not.toBeInTheDocument()
    await waitFor(() => expect(dottedLines()).toEqual([['Suggested sell', 239.24]]))
  })

  it('suggests a ladder buy for a stock not owned, sized to the available cash', async () => {
    mocks.getLadderSuggestion.mockResolvedValue(
      suggestion('NVDA', { sizing: { shares: 4, cost: 557.84, gain_at_sell: 399.12, loss_at_stop: 71.96 } })
    )
    const user = userEvent.setup()
    render(<LadderWatchCard positions={[]} />)

    const panel = await screen.findByTestId('ladder-suggestion')
    await waitFor(() => expect(panel).toHaveTextContent('Buy$139.464 shares, $557.84 of your $633.12 available cash.'))
    expect(panel).toHaveTextContent('Gain: $399.12.')
    expect(panel).toHaveTextContent('Loss: $71.96.')
    expect(panel).toHaveTextContent(
      "Doesn't meet your ladder rules: it hasn't climbed back above its 20-day average in the last 2 weeks."
    )
    await waitFor(() =>
      expect(dottedLines()).toEqual([
        ['Suggested sell', 239.24],
        ['Suggested buy', 139.46],
        ['Suggested stop', 121.47],
      ])
    )

    await user.click(screen.getByRole('button', { name: 'Review ladder buy' }))
    expect(mocks.openReview.mock.calls[0][0]).toEqual([
      expect.objectContaining({
        symbol: 'NVDA',
        exchange: 'NASDAQ',
        side: 'BUY',
        quantity: 4,
        orderType: 'LIMIT',
        price: 139.46,
        stopLoss: 121.47,
        takeProfit: 239.24,
        validity: 'GTC',
      }),
    ])
  })

  it("can't queue a ladder buy the cash doesn't cover", async () => {
    mocks.getFunds.mockResolvedValue({ available_cash: 50 })
    mocks.getLadderSuggestion.mockResolvedValue(
      suggestion('NVDA', { sizing: { shares: 0, cost: 0, gain_at_sell: 0, loss_at_stop: 0 } })
    )
    render(<LadderWatchCard positions={[]} />)

    expect(
      await screen.findByText("Your available cash, $50.00, doesn't buy one share at $139.46.")
    ).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Review ladder buy' })).toBeDisabled()
  })

  it('sends a stock missing from the symbol list as "US", like the AI\'s orders', async () => {
    mocks.getLadderSuggestion.mockResolvedValue(suggestion('NVDA', { exchange: null }))
    const user = userEvent.setup()
    render(<LadderWatchCard positions={[{ symbol: 'NVDA', quantity: 7, average_price: 150 }]} />)

    await user.click(await screen.findByRole('button', { name: 'Review stop and sell' }))
    expect(mocks.openReview.mock.calls[0][0]).toEqual([expect.objectContaining({ symbol: 'NVDA', exchange: 'US' })])
  })

  it("can't size a ladder buy when the available cash can't be read", async () => {
    mocks.getFunds.mockRejectedValue(new Error('signed out'))
    render(<LadderWatchCard positions={[]} />)

    expect(
      await screen.findByText("Couldn't read your available cash, so the buy can't be sized.")
    ).toBeInTheDocument()
    expect(mocks.getLadderSuggestion).toHaveBeenCalledWith('NVDA', null)
    expect(screen.getByRole('button', { name: 'Review ladder buy' })).toBeDisabled()
  })

  it('says when the suggestion is set from the last close', async () => {
    mocks.getLadderSuggestion.mockResolvedValue(suggestion('NVDA', { price_is_live: false, price_at: null }))
    render(<LadderWatchCard positions={nvdaShares} />)

    expect(await screen.findByText('Set from the last close, $139.46.')).toBeInTheDocument()
  })

  it('shows the reason and a retry when the suggestion fails', async () => {
    mocks.getLadderSuggestion.mockRejectedValueOnce(
      new Error('Internal error: Provider error: API error: No recent prices for NVDA.')
    )
    const user = userEvent.setup()
    render(<LadderWatchCard positions={nvdaShares} />)

    expect(
      await screen.findByText("Couldn't work out a suggestion for NVDA: No recent prices for NVDA.")
    ).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Retry' }))
    await waitFor(() => expect(screen.getByTestId('ladder-suggestion')).toHaveTextContent('Sell at$239.24'))
  })
})

describe('LadderWatchCard list', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mocks.getOrders.mockResolvedValue({ status: 'success', data: { orders: book } })
    watchList('AAPL')
    mocks.getYahooHistorical.mockResolvedValue(bars)
    mocks.getFunds.mockResolvedValue({ available_cash: 633.12 })
    mocks.getLadderSuggestion.mockImplementation((symbol: string) => Promise.resolve(suggestion(symbol)))
  })

  it('adds a typed stock and charts it', async () => {
    mocks.add.mockResolvedValue({ id: 9, symbol: 'MSFT', added_at: '' })
    const user = userEvent.setup()
    render(<LadderWatchCard positions={[]} />)

    await user.click(await screen.findByRole('button', { name: 'Add' }))
    await user.type(screen.getByRole('textbox', { name: 'Stock symbol to add' }), 'msft{Enter}')

    expect(mocks.add).toHaveBeenCalledWith('MSFT')
    expect(await screen.findByRole('button', { name: 'MSFT', pressed: true })).toBeInTheDocument()
    await waitFor(() => expect(mocks.getYahooHistorical).toHaveBeenCalledWith('MSFT', '5m', '1d'))
  })

  it("won't add something that isn't a stock symbol", async () => {
    const user = userEvent.setup()
    render(<LadderWatchCard positions={[]} />)

    await user.click(await screen.findByRole('button', { name: 'Add' }))
    await user.type(screen.getByRole('textbox', { name: 'Stock symbol to add' }), '12$!{Enter}')

    expect(await screen.findByText('"12$!" isn\'t a stock symbol.')).toBeInTheDocument()
    expect(mocks.add).not.toHaveBeenCalled()
  })

  it('closes the box on Escape without adding', async () => {
    const user = userEvent.setup()
    render(<LadderWatchCard positions={[]} />)

    await user.click(await screen.findByRole('button', { name: 'Add' }))
    await user.type(screen.getByRole('textbox', { name: 'Stock symbol to add' }), 'MSFT{Escape}')

    expect(screen.queryByRole('textbox')).not.toBeInTheDocument()
    expect(mocks.add).not.toHaveBeenCalled()
  })

  it('removes a stock from the list; stocks with working orders have no remove button', async () => {
    mocks.remove.mockResolvedValue(true)
    const user = userEvent.setup()
    render(<LadderWatchCard positions={[]} />)

    await user.click(await screen.findByRole('button', { name: 'Remove AAPL from Ladder Watch' }))
    expect(mocks.remove).toHaveBeenCalledWith('AAPL')
    await waitFor(() => expect(screen.queryByRole('button', { name: 'AAPL' })).not.toBeInTheDocument())
    expect(screen.queryByRole('button', { name: 'Remove CMI from Ladder Watch' })).not.toBeInTheDocument()
  })

  it('says why a remove failed', async () => {
    mocks.remove.mockRejectedValue(new Error('Internal error: Database error: locked'))
    const user = userEvent.setup()
    render(<LadderWatchCard positions={[]} />)

    await user.click(await screen.findByRole('button', { name: 'Remove AAPL from Ladder Watch' }))
    expect(await screen.findByText("Couldn't remove AAPL: locked")).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'AAPL' })).toBeInTheDocument()
  })
})
