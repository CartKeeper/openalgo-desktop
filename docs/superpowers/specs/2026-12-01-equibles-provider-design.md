# Equibles as the primary data provider — design

Date: 2026-12-01 · Status: built 2026-12-02, all four phases (commits 65b62820, 1007239a, b0ed45ed, 5ce1c99a, 9eb721c0). Approved 2026-12-01 — FMP first for the three multi-year statements (Equibles their backup); both tables approved.

## Decisions (Jason, 2026-12-01)

- Equibles fills the four gap families: short selling, ownership depth, earnings & filings intelligence, corporate events.
- Where Equibles covers what FMP does, Equibles is primary and **FMP is the backup** (Jason pays for FMP and wants to replace it where he can).
- The data goes to **every AI feature in the app**. No new screens for the gap data.
- Equibles **Free plan** (100 requests/day, resets 00:00 UTC = 7 PM ET). No upgrade; going over falls back to FMP, and Jason decides later.
- Results are **cached in the app's database**.

## Facts checked

- Key works: `X-RateLimit-Limit: 100`. REST and MCP share the count; 400/403/404 answers count too, 5xx do not.
- Base `https://api.equibles.com/v1`, `Authorization: Bearer eq_…`.
- Paid-only on REST (403 on Free): live/intraday quotes, option chains, supply chains, bulk endpoints. The newest daily bar arrives 4 hours after the close on Free.
- The FMP key stored in Sidekick (`FMP_API_KEY`) is rejected by FMP ("Invalid API KEY", every endpoint). The app's own encrypted copy is untested; Jason is checking FMP screens in the app.
- The key is in Sidekick as `EQUIBLES_API_KEY` (OpenAlgo Desktop / Dev) for testing. The app reads its own encrypted provider store (Data Providers page), not env vars.

## FMP → Equibles

| FMP data the app uses | Equibles | Notes |
|---|---|---|
| Company profile | `GET /stocks/{t}` | |
| Income, balance, cash flow | `GET /stocks/{t}/financial-statements/{income\|balance\|cashflow}` | **One period per request** (FMP: 5 in one). See budget. |
| Key metrics, ratios | `valuation-multiples`, `valuation-multiples/history`, `kpis` | Field mapping needed |
| Analyst estimates | `GET /stocks/{t}/analyst-estimates` | |
| Daily closes | `GET /stocks/{t}/prices` | |
| Economic calendar | `GET /fred/calendar` | US and Canada releases |
| Senate / House trades, by name | `GET /congress/trades`, `/congress/members` | |
| Earnings-call transcript | `GET /stocks/{t}/earnings-calls/{FY}/{FQ}` | |
| Insider trades | `GET /stocks/{t}/insider-transactions` | |
| Institutional holders | `GET /stocks/{t}/institutional-holders` | |
| Earnings / IPO calendar | `GET /investor-events/upcoming`, `GET /ipos` | |
| ETF info / holdings | `GET /etfs/{t}`, `/etfs/{t}/holdings` | |
| Index constituents | `GET /indexes/{index}` | |
| Screener | `GET /screener/stocks` | Filter names differ |

**Stays FMP-only (no Equibles equivalent):** general stock news (Equibles has company press releases only), analyst price targets (Yahoo mean target is the existing fallback), market-wide dividend and split calendars, sector performance, market movers, ESG, batch quotes (paid on Equibles). Cancelling FMP would lose these.

## Gap data for the AI

| Family | Endpoints |
|---|---|
| Short selling | `stocks/{t}/short-interest`, `short-volume`, `fails-to-deliver`, `off-exchange-volume`, `short-squeeze-scores` |
| Ownership depth | `stocks/{t}/institutional-ownership`, `institutional-activity`, `beneficial-ownership` (13D/13G), `insider-sentiment-scores`, `stocks/{t}/proposed-sales` (Form 144), `congress/members/{id}/net-worth` |
| Earnings & filings intel | `stocks/{t}/earnings-briefs`, `call-insights`, `guidance`, `filings/search`, `filings/{id}/lines` |
| Corporate events | `stocks/{t}/buyback-programs`, `atm-programs`, `executive-changes`, `executive-compensation`, `government-contracts`, `debt-profile`, `fda/catalysts` |

## How each AI feature gets it

| AI feature | Today | Change |
|---|---|---|
| 1 AI Research · 2 Briefing · 4 Analyze-with-Claude chat (copilot tool loop) | 21 tools, most FMP | Existing tools read Equibles first. Four new tools, one per gap family, each taking a `dataset` choice so a call costs one request. System prompt lists them. |
| 3 Fundamentals "AI Analysis & Strategy" | Yahoo + TA-Lib only | Prompt gains a short Equibles block for the symbol: latest short interest, insider sentiment, latest earnings brief, active buyback. |
| 5 Run full analysis (staged, top 20 holdings) | FMP profile, ratios, targets, news, closes | Profile, ratios, closes Equibles-first; gap block (short interest, insider sentiment) for the **top 5 holdings**, the rest only if already cached. |
| 6 Goldman Sax & Violins briefs | Yahoo + SQLite | Gap block for the top 5 holdings (cached-first). |
| 7 Scenario Comparison Report | FMP closes, profile, ETF info | Those Equibles-first; gap block for the top 5 holdings. |

## Architecture

- `providers/equibles.rs`: `EquiblesClient` (Bearer auth). Reads `X-RateLimit-Remaining`/`Reset` on every answer. Errors: 401 bad key, 403 plan-gated, 404 not covered, 429 out for the day, 5xx retryable.
- After a 429, the app stops calling Equibles until the reset time and goes straight to FMP.
- New SQLite migration with two tables:
  - `provider_cache`: provider, request key, JSON, fetched_at, expires_at. TTL by dataset: prices 1 day, insider/congress 1 day, short interest until the next settlement (twice a month), 13F quarterly, statements until the next filing.
  - `provider_usage`: per UTC day, Equibles requests, last known remaining, lookups served by FMP instead.
- `services/market_data.rs`: one Equibles-first, FMP-backup source returning the types callers already use, so the six places that build an `FmpClient` (`copilot_service.rs:1537`, `dossier.rs:470`, `commands/providers.rs:105`, `portfolio_analytics_service.rs:269`, `alert_monitor.rs:255`, and the paths through them) switch to it.
- Every result carries `source: "equibles" | "fmp"` so AI answers can cite where a number came from. FMP names in tool descriptions and the system prompt become neutral.

## What Jason sees

- **Data Providers page** (Profile menu): an Equibles entry for the key, beside Anthropic, FMP and FRED, plus one line: "Equibles: 37 of 100 used today · resets 7:00 PM ET · 12 lookups served by FMP".
- AI answers cite Equibles or FMP per figure.
- Ask AI Research "What's NVDA's short interest?" or "Who's been buying TSLA, by 13F?" and get an answer, where today it has no such data.

## Request budget (Free, 100/day)

- One symbol's full Fundamentals view ≈ 18 Equibles requests (statements 3 × 5 periods, plus profile and multiples) vs ≈ 5 on FMP. Cached until the next filing, so the cost is once per symbol per quarter. About 5 new symbols a day before FMP takes over.
- A first "Run full analysis" on a 20-holding client ≈ 60–80 requests; repeat runs mostly hit the cache.
- **Decided:** FMP first for the income, balance-sheet and cash-flow statements; Equibles answers them only when FMP fails.

## Phase 3 split by quality (decided 2026-12-02)

Fixtures showed Equibles has fewer fields than FMP for several data types (its profile has no market cap, price, beta, CEO, employees or logo; its economic calendar no actual/estimate/previous; its earnings calendar no EPS; ETF info no expense ratio; transcripts need extra paged requests). Jason chose:

- **Equibles first, FMP backup** (as good or better): daily prices, insider trades, congress trades by stock or member, IPO calendar, ETF holdings.
- **FMP first, Equibles backup** (Equibles has fewer fields): company profile, key metrics and ratios, economic calendar, earnings calendar, earnings transcripts, ETF info, index lists, screener, the three statements, **analyst estimates** (moved here after the full fixture showed Equibles has only the next two fiscal years and two quarters, where the Analyst page asks FMP for 12 annual periods; by the rule Jason chose, fewer periods means FMP first).
- **FMP only:** news, price targets, dividend and split calendars, sector performance, market movers, ESG, the latest-congress-trades feed (Equibles needs a stock or a member).

## Phases

1. Client, key on the Data Providers page, cache and usage tables, usage line. *Visible:* the Equibles entry and its usage line.
2. Four gap tools in the copilot loop (features 1, 2, 4). *Visible:* AI Research answers short-selling, ownership, earnings-intel and corporate-event questions with Equibles cited.
3. Equibles-first, FMP-backup source for the overlapping data; all FMP call sites switched. *Visible:* screens unchanged (or working again if the app's FMP key is dead); the usage line shows Equibles serving them.
4. Gap blocks in the prompt-injected features (3, 5, 6, 7). *Visible:* those reports mention short interest, insider sentiment, buybacks and earnings briefs.

Each phase: real-response fixtures (fetched once, so tests never spend the daily budget), unit tests for mapping and fallback, full test suite, build, app relaunch, commit.

## Found while mapping, not in scope (report only)

- `get_analyst_targets` calls FMP price-target consensus and price targets twice (once through `load_target`).
- `get_price_history` and `get_analyst_targets` are missing from the system prompt's numbered tool list.
- The briefing prompt's `screen_stocks` example uses `market_cap_more_than`, `volume_more_than`, `beta_more_than`; the schema uses `market_cap_min`, `volume_min`, `beta_min`.
- The 4,000-byte tool-result cut drops alphabetically-last keys (`get_price_history` loses `net_move_30d_pct` and `source`; `get_my_portfolio` loses `positions`).
- Fundamentals AI's prompt says "do NOT use any tools" while every tool is still sent.
- `get_insider_trading` defaults to 30 rows while its schema says at most 25.
