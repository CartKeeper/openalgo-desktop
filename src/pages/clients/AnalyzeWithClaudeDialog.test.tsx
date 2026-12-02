// @vitest-environment jsdom
import '@/test/setup'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { MemoryRouter } from 'react-router-dom'
import { beforeEach, describe, expect, it, vi } from 'vitest'

const mocks = vi.hoisted(() => ({
  invoke: vi.fn(),
  runStagedAnalysis: vi.fn(),
  onStagedProgress: vi.fn(),
}))

vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }))
vi.mock('@/api/stagedAnalysis', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/api/stagedAnalysis')>()),
  runStagedAnalysis: mocks.runStagedAnalysis,
  onStagedProgress: mocks.onStagedProgress,
}))
// The review modal is a heavy component with its own hosts; the dialog only needs it mounted.
vi.mock('@/components/trading/ActionReviewModal', () => ({ ActionReviewModal: () => null }))

import AnalyzeWithClaudeDialog from '@/pages/clients/AnalyzeWithClaudeDialog'
import { useActionQueueStore } from '@/stores/actionQueueStore'

// src/test/setup.ts mocks these with arrow functions, which break under `new`.
class ObserverStub {
  observe() {}
  unobserve() {}
  disconnect() {}
}
window.ResizeObserver = ObserverStub as unknown as typeof ResizeObserver
window.IntersectionObserver = ObserverStub as unknown as typeof IntersectionObserver

function renderDialog(open: boolean) {
  return (
    <MemoryRouter>
      <AnalyzeWithClaudeDialog
        open={open}
        onOpenChange={() => {}}
        clientId={1}
        scenarioId={12}
        scenarioName="Casey baseline"
        isBaseline
        accountType="401k"
      />
    </MemoryRouter>
  )
}

describe('AnalyzeWithClaudeDialog — Run full analysis', () => {
  beforeEach(() => {
    mocks.invoke.mockReset()
    mocks.runStagedAnalysis.mockReset()
    mocks.onStagedProgress.mockReset()
    // copilot_check_configured
    mocks.invoke.mockResolvedValue(true)
    mocks.onStagedProgress.mockResolvedValue(() => {})
    // A run that is still in flight.
    mocks.runStagedAnalysis.mockReturnValue(new Promise(() => {}))
  })

  it('keeps a running analysis on screen when the dialog is closed and reopened', async () => {
    const user = userEvent.setup()
    const view = render(renderDialog(true))

    await user.click(await screen.findByRole('button', { name: 'Run full analysis' }))
    expect(mocks.runStagedAnalysis).toHaveBeenCalledWith(12, undefined)
    expect(await screen.findByRole('list', { name: 'Full analysis progress' })).toBeInTheDocument()
    expect(screen.getByText('Run a full analysis of this scenario.')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Running…' })).toBeDisabled()

    view.rerender(renderDialog(false))
    view.rerender(renderDialog(true))

    expect(await screen.findByRole('list', { name: 'Full analysis progress' })).toBeInTheDocument()
    expect(screen.getByText('Run a full analysis of this scenario.')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Running…' })).toBeDisabled()
  })
})

describe('AnalyzeWithClaudeDialog — the stock rule', () => {
  const answer = [
    'Swap into broad funds.',
    '<!-- ACTIONS_JSON',
    JSON.stringify([
      { symbol: 'F', side: 'BUY', quantity: 10, orderType: 'MARKET', price: 0, rationale: 'Cheap.' },
      { symbol: 'VOO', side: 'BUY', quantity: 1, orderType: 'MARKET', price: 0, rationale: 'Core.' },
    ]),
    '-->',
  ].join('\n')

  beforeEach(() => {
    mocks.invoke.mockReset()
    mocks.onStagedProgress.mockResolvedValue(() => {})
    mocks.invoke.mockImplementation(async (cmd: string) =>
      cmd === 'check_stock_rule'
        ? [
            { symbol: 'F', allowed: false, reason: '$11.79 a share, 200-day average $13.15' },
            { symbol: 'VOO', allowed: true, reason: null },
          ]
        : true
    )
    mocks.runStagedAnalysis.mockResolvedValue({ response_text: answer })
    useActionQueueStore.getState().close()
  })

  it('removes a buy the rule rejects before the review opens, and says why', async () => {
    const user = userEvent.setup()
    render(renderDialog(true))

    await user.click(await screen.findByRole('button', { name: 'Run full analysis' }))
    await user.click(await screen.findByRole('button', { name: 'Review Recommendations' }))

    await waitFor(() => expect(useActionQueueStore.getState().isReviewOpen).toBe(true))
    const state = useActionQueueStore.getState()
    expect(state.items.map((i) => i.symbol)).toEqual(['VOO'])
    expect(state.fundsNotice).toContain('F ($11.79 a share, 200-day average $13.15)')
    expect(mocks.invoke).toHaveBeenCalledWith('check_stock_rule', { symbols: ['F', 'VOO'] })
  })
})
