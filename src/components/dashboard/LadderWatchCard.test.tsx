// @vitest-environment jsdom
import '@/test/setup'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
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
    invoke: vi.fn(),
    getOrders: vi.fn(),
    getYahooHistorical: vi.fn(),
  }
})

vi.mock('lightweight-charts', () => ({
  createChart: mocks.createChart,
  ColorType: { Solid: 'solid' },
  LineSeries: 'Line',
  LineStyle: { Dashed: 2 },
}))
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }))
vi.mock('@/api/trading', () => ({ tradingApi: { getOrders: mocks.getOrders } }))
vi.mock('@/api/tauri-client', () => ({
  providerCommands: { getYahooHistorical: mocks.getYahooHistorical },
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

const priceLines = () => mocks.series.createPriceLine.mock.calls.map(([l]) => [l.title, l.price])

describe('LadderWatchCard', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    mocks.getOrders.mockResolvedValue({ status: 'success', data: { orders: book } })
    mocks.invoke.mockResolvedValue([{ symbol: 'AAPL' }, { symbol: 'NVDA' }])
    mocks.getYahooHistorical.mockResolvedValue(bars)
  })

  it("lists stocks with open orders, then the watchlist, and charts the first with its bracket's lines", async () => {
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

  it('says a watchlist stock has no lines', async () => {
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

  it('says there is nothing to watch with no open orders and an empty watchlist', async () => {
    mocks.getOrders.mockResolvedValue({ status: 'success', data: { orders: [] } })
    mocks.invoke.mockResolvedValue([])
    render(<LadderWatchCard positions={[]} />)

    expect(
      await screen.findByText('Nothing to watch yet. Stocks with open orders and your watchlist show up here.')
    ).toBeInTheDocument()
    expect(mocks.getYahooHistorical).not.toHaveBeenCalled()
  })
})
