// @vitest-environment jsdom
import '@/test/setup'
import { describe, expect, it } from 'vitest'
import { buildAnalysisPrompt } from './AnalysisTab'

type Signals = Parameters<typeof buildAnalysisPrompt>[1]

const signals: Signals = {
  sma20: 150,
  sma50: 160,
  sma200: 170,
  rsi: 40,
  macdLine: -1,
  macdSignal: -0.5,
  macdHistogram: -0.5,
  currentPrice: 156.67,
  sma20Signal: 'bullish',
  sma50Signal: 'bearish',
  sma200Signal: 'bearish',
  goldenCross: false,
  deathCross: true,
  rsiSignal: 'neutral',
  macdSignalType: 'bearish',
  overallSentiment: 'sell',
}

describe('buildAnalysisPrompt', () => {
  it('adds the Equibles facts, dated, before the no-tools instruction', () => {
    const prompt = buildAnalysisPrompt('NVDA', signals, null, {
      lines: [
        'short interest 143.5M shares (-1.3M vs the prior report), 2.8 days to cover (settled 2026-11-13)',
        'insider sentiment 26/100 (rank 1557 of 2050, last 90 days): 0 insiders bought, 1 sold, net -$535.8M',
      ],
      fetched_at: '2026-12-02T02:00:00Z',
    })
    const section = prompt.indexOf(
      'Equibles data (short interest, insider activity, last earnings call, buybacks, fetched 2026-12-02):'
    )
    expect(section).toBeGreaterThan(prompt.indexOf('- Current Price: $156.67'))
    expect(prompt).toContain('- short interest 143.5M shares')
    expect(prompt).toContain('- insider sentiment 26/100')
    expect(section).toBeLessThan(prompt.indexOf('IMPORTANT: Do NOT use any tools.'))
  })

  it('is unchanged without Equibles data', () => {
    const without = buildAnalysisPrompt('NVDA', signals, null)
    expect(without).not.toContain('Equibles')
    expect(buildAnalysisPrompt('NVDA', signals, null, { lines: [], fetched_at: null })).toBe(without)
  })
})
