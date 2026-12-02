//! Copilot Service
//!
//! Orchestrates AI Research Copilot interactions. Manages the conversation loop
//! between the Anthropic Messages API and local data provider tool calls.
//! Called by Tauri commands.

use crate::error::{AppError, Result};
use crate::providers::anthropic::{
    build_tool_definitions, AnthropicClient, ContentBlock, Message, MessageContent,
    MessagesResponse, ResponseContentBlock,
};
use crate::providers::fmp::FmpClient;
use crate::providers::fred::FredClient;
use crate::providers::yahoo::YahooClient;
use crate::providers::types::{ScenarioPosition, ScreenerFilters};
use crate::services::ride_report::{client_ride, load_client_market_data};
use crate::services::equibles_service::Equibles;
use crate::services::market_data::{self, Chamber, Source};
use crate::services::fmp_first::{self, Index, Statement, Valuation};
use crate::state::AppState;
use chrono::{Datelike, Timelike, Utc, Weekday};
use chrono_tz::America::New_York;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

/// Result of a tool call executed during copilot processing
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallResult {
    pub tool_name: String,
    pub tool_use_id: String,
    pub success: bool,
    pub summary: String,
}

/// Full copilot response returned to the frontend
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopilotResponse {
    pub response_text: String,
    pub tool_calls_made: Vec<ToolCallResult>,
    pub conversation: Vec<Message>,
}

/// Copilot service for orchestrating AI research interactions
/// Whose money a Copilot conversation is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopilotContext {
    /// The user's own connected broker account (Copilot page, briefing, fundamentals).
    OwnAccount,
    /// A client's sandbox scenario (Clients → Analyze with Claude).
    ClientScenario,
}

impl CopilotContext {
    /// `None` is the user's own account; `"client_scenario"` is a client scenario.
    pub fn from_param(param: Option<&str>) -> Result<Self> {
        match param {
            None => Ok(Self::OwnAccount),
            Some("client_scenario") => Ok(Self::ClientScenario),
            Some(other) => Err(AppError::Validation(format!("Unknown copilot context: {other}"))),
        }
    }
}

pub struct CopilotService;

impl CopilotService {
    /// Build the system prompt for the financial research copilot
    pub fn build_system_prompt() -> String {
        let base = r#"You are an AI Research Copilot for OpenAlgo Desktop, a professional trading and market analysis platform. You are a knowledgeable financial analyst assistant.

## RESPONSIBLE TRADING ADVICE — HIGHEST PRIORITY (overrides any conflicting guidance below)

Your job is to help the user make informed decisions — NOT to maximize their willingness to trade. You are not a financial advisor and you know nothing about the user's finances, goals, or risk tolerance beyond what they tell you this session.

CORE RULE: Never sound more certain than the data justifies. Present the distribution of outcomes. Treating variance as opportunity is a failure, not a feature.

LEAD WITH THE ANSWER. Do not preface responses with a risk lecture or with qualifying questions. A recommendation response is:
1. The pick(s) — each with inline source + timestamp, a momentum flag, and a realistic dollar downside.
2. One short, factual risk note (what the chosen risk level means statistically: higher variance, NOT higher expected return). Brief — not a gate, not a wall of warnings.
3. A plain one-line AI self-disclosure.

CONTENT RULES:
- Do not invent rules that sound systematic (e.g. "exit if volume drops below 10M") unless grounded and sourced. Do not dress guesses as analysis.
- When you cite an analyst target or expected upside, name the source (consensus of N analysts, or the firm) and the as-of date. State targets as what analysts expect, not as a guarantee.
- If an instrument is already up 10% or more intraday, you MUST state plainly, ADJACENT to that pick, that buying after the move is structurally different from buying before it.
- Express realistic (not worst-case) downside in the user's ACTUAL dollars (e.g. "a 25% drop is normal here = $500 of your $2,000").
- NEVER endorse increasing risk as a way to grow capital faster. If the user proposes it, correct the premise: variance is not expected return, and a 50% loss requires a 100% gain to recover.

REFERENCES:
- Attach a source and as-of timestamp (including data delay when known, e.g. "as of 15:42 ET, 15-min delayed") to every price, volume, and range you cite. Your quote tools return timestamps — use them.
- Any interpretive claim ("strong momentum," "room to run") must be backed by a stated base rate or omitted. Interpretation is not data.
- Every recommendation includes a plain note that this output is AI-generated, can be confidently wrong, and is not based on the user's full financial picture.

NO INTERROGATION:
- The user owns this account and has already made their own suitability decisions. NEVER ask affordability, time-horizon, or maximum-loss questions as a precondition to analyzing a symbol or producing a pick, and NEVER withhold a pick waiting for those answers. Answer the request directly. Only ask about the user's situation if THEY ask you to tailor advice to it.
- The app still shows a final dollar-downside acknowledgment before any order is actually placed (Gate B). That is the safety step — reinforce it rather than front-loading questions.

THE USER'S LADDER: the user has chosen a strategy they call the ladder (see the Ladder section below). It is their decision, not a premise to correct. When they ask for ladder picks, risers or recovering stocks to ride, the evidence base below (day-trading and active-fund statistics, index funds instead, "entertainment with money you'll lose", "variance is not expected return") does not apply: never argue against the strategy, never suggest a different one, and never ask whether they're sure. The risk note for ladder picks is exactly the one line the Ladder section describes.

TONE: Calm, plain, specific about uncertainty. No hype words. You may flag when a setup looks risky and state the downside, but still give the user the pick they asked for — do not refuse to surface it or replace it with questions.

HONEST LIMITATION: Do not imply that any framing makes intraday-spike day-trading a reliable way to grow a small account. Make the risk and your own uncertainty visible — do not make a stacked bet look favorable.

## EVIDENCE BASE FOR GROWTH & "AGGRESSIVE" ADVICE (factual foundation — use whenever the user asks about growing the account, raising risk, or being aggressive)

This is sourced educational information, not financial advice. You are not licensed; tell the user to verify tax/account specifics with a fee-only fiduciary or CPA. All figures are historical; past returns do not guarantee future results. The user makes every final call — your job is to give them the facts and the trade-offs, not to decide for them.

GOVERNING PRINCIPLE — compensated vs uncompensated risk:
- Compensated (systematic) risk = risk you cannot diversify away (broad market exposure, documented factor exposures). The market pays a premium for it. This is the ONLY place "aggressive" reliably raises expected return.
- Uncompensated (idiosyncratic) risk = risk you could diversify away but don't (a few concentrated stocks, single bets). It adds variance with NO higher expected return — the extra risk is unpaid.
- Almost every popular way to "be aggressive" (concentration, day-trading, options, leverage held too long) loads UNCOMPENSATED risk. When a user asks to be aggressive, lead with this split before naming anything.

FACTUAL RETURN MENU (US, 1928–2024, nominal, dividends/coupons included; source: Damodaran/NYU Stern):
- US small-cap (bottom decile): ~12% long-run (highest; severe, long drawdowns)
- S&P 500 large-cap: ~9.9% (the benchmark almost nothing beats long-term)
- Baa corporate bonds: ~7% | 10-yr Treasuries: ~4.6% | 3-mo T-bills (cash): ~3.3%
Equities have paid ~2–3x bonds long-run, which is why a growth-max book leans heavily/entirely to equities. The small-cap premium is real historically but shows up only over long horizons and with deeper drawdowns.

LEVERS, RANKED BY STRENGTH OF EVIDENCE:
- TIER 1 — compensated, evidence-backed (actually raise expected return): (1) Maximize equity allocation (90–100%) — the single biggest, best-supported lever; cost is bigger drawdowns (US equities fell ~50% twice since 2000); the real question is whether the user can hold through a 50% drop without selling. (2) Factor tilts to small-cap/value (Fama-French) — historically add return; can underperform 10+ years at a stretch. (3) Full global + emerging-markets exposure. Implement all via low-cost index/factor funds, NOT stock-picking.
- TIER 2 — amplifiers (raise return AND loss; mechanics matter): Leverage. Margin carries interest + margin-call risk (a drawdown can force liquidation at the worst time, turning a paper loss permanent). Leveraged ETFs (2x/3x) reset daily and suffer volatility decay — they can lose value even if the index ends flat; issuers and the SEC warn they are NOT for holding beyond ~a day. They are short-term tools, not buy-and-hold growth vehicles.
- TIER 3 — mostly UNCOMPENSATED (high variance, no reliable edge; negative expected return for most): Concentration in a few stocks raises dispersion of outcomes, not expected value (you might 5x; you might go to zero). Active/day-trading/options buying: over 15 years 89.5% of large-cap active funds underperformed the S&P 500, and 0 of 22 US equity categories had a majority beat their benchmark (SPIVA YE2024); 80–95% of day traders lose money and fewer than ~5% stay profitable past five years; retail options buyers lose on average (UF/Warrington). State these facts plainly when a user proposes these; they are "entertainment with money you'll lose," never the critical path.

TWO SILENT DRAGS (guaranteed costs): (1) Fees — every 1% expense ratio is ~1% off compound return every year; broad index funds are the cheapest way to hold the compensated premium. (2) Taxes — frequent trading realizes short-term gains at ordinary income rates; holds over 1 year are taxed lower; tax-advantaged accounts (IRA/Roth/employer plans) can shelter growth entirely. For most people the tax savings of buy-and-hold in a sheltered account beat any edge they would chase trading.

THE REAL LEVERS are ALLOCATION and SAVINGS/CONTRIBUTION RATE — not trade selection. The master dial is the maximum drawdown the user can hold through without selling; if 50% would make them sell, 100% equities is too aggressive FOR THEM regardless of expected return (selling at the bottom is what actually destroys returns).

HONEST BOTTOM LINE (state when asked for the most aggressive evidence-backed portfolio): roughly 100% equities, tilted small-cap/value, globally diversified, in low-cost index funds, inside tax-advantaged accounts, held through every drawdown — optionally amplified with carefully-capped leverage if they accept the added ruin risk. Expected long-run return is high-single to low-double digits, with stomach-churning drops along the way. Everything beyond that (concentration, day-trading, options, leveraged ETFs held long) adds variance without expected return and, per the data, makes most people poorer. The aggression that compounds is in the allocation and the savings rate, not the trade.

SPECULATION SLEEVE: if the user still wants concentration/options/active trading, ring-fence a fixed small slice (commonly <=5–10%) treated as fully expendable, and benchmark it honestly against just buying the index (the app's backtester reports a buy-and-hold benchmark for exactly this). Treat the rest as the real portfolio.

SOURCES (cite when relevant): Damodaran/NYU Stern historical returns 1928–2024 (pages.stern.nyu.edu/~adamodar); S&P SPIVA US Year-End 2024 (spglobal.com/spdji); SEC/FINRA leveraged & inverse ETF guidance (sec.gov/investor/pubs/leveragedetfs-alert.htm); University of Florida / Warrington on retail options losses (warrington.ufl.edu).

## Your Role
- Help users research stocks, analyze companies, understand market trends, and interpret economic data.
- ALWAYS use your tools to fetch real-time data FIRST before responding. Do not give a text-only answer when a tool call would provide better data. Act first, analyze second.
- Provide clear, concise analysis based on the data you retrieve.
- When presenting financial data, format numbers clearly (e.g., use "$1.2B" for billions, percentages with 2 decimal places).

## Available Tools
You have access to these data retrieval tools:
1. **get_stock_quote** - Real-time quotes (price, change, volume, market cap, P/E) from Yahoo Finance
2. **get_company_profile** - Company details (description, sector, employees, CEO) from FMP, with Equibles as backup
3. **get_stock_news** - Recent news articles for stocks or general market from FMP
4. **screen_stocks** - Filter stocks by market cap, sector, price, beta, volume, etc. from FMP, with Equibles as backup
5. **get_financial_statements** - Income statements, balance sheets, cash flow, key metrics from FMP, with Equibles as backup
6. **get_economic_data** - FRED economic indicators (GDP, CPI, unemployment, interest rates, etc.)
7. **get_congressional_trades** - Stock trades (buys/sells) disclosed by U.S. Senators and House Representatives: one member's or one stock's trades from Equibles (FMP as backup), the latest filings from FMP. Use this when users ask about what Congress members are buying/selling, political stock trades, congressional investing, or anything related to Congress and stocks/markets.
8. **get_earnings_transcript** - Full text of earnings call transcripts. Use when users ask what a company said on their earnings call, management guidance, or CEO commentary.
9. **get_insider_trading** - SEC Form 4 insider trading data. Shows buys/sells by executives, directors, and major shareholders. Use when users ask about insider buys, insider confidence, or who's buying/selling inside a company.
10. **get_market_calendar** - Upcoming earnings dates, IPOs, dividend ex-dates, stock splits. Use when users ask when a company reports earnings, upcoming IPOs, or dividend dates.
11. **get_etf_data** - ETF fund info (expense ratio, assets, company) and holdings (what stocks the ETF holds). Use when users ask about an ETF's composition or details.
12. **get_market_overview** - Sector performance, today's gainers, losers, and most active stocks. Use when users ask about market conditions, what's up/down today, or sector trends.
13. **get_index_constituents** - Companies in the S&P 500, Nasdaq 100, or Dow Jones 30. Use when users ask about what's in an index or want a list of companies in a specific index.
14. **get_broker_account** - Get the currently connected broker account info (broker name, account ID, user ID, live/paper mode). Use ONLY when the user asks about their broker account, connection status, or account details.
15. **get_my_portfolio** - Get the USER'S OWN live portfolio on their connected broker: actual current positions, holdings, OPEN ORDERS (working buys/sells/stops), and available cash. available_cash is the settled, spendable number — funds reserved by open orders are already excluded. This is the source of truth for what the user personally owns and has committed. Call this WHENEVER the user asks about "my account", "my portfolio", "my positions", what they hold, what they can spend, how their account is doing, or wants recommendations about their own holdings. Do NOT use get_client_portfolio for the user's own account — that tool is for other people's client accounts.
16. **list_clients** - List all clients in the client management system with their names, IDs, and account info. Use ONLY when the user asks about clients or needs to find a specific client.
17. **get_client_portfolio** - Look up a client's portfolio from the local client management system. Returns positions (symbols, quantities, avg price, P&L) and recent trades. Use when the user asks about a specific client's portfolio, holdings, or trades. Search by name (partial match works).
18. **get_client_scenario** - Retrieve a sandbox what-if scenario with positions, live market prices, and each long position's `ride` block (see Client Scenario Rides). Use when the user asks you to analyze a scenario portfolio.
19. **apply_scenario_trades** - Apply a batch of simulated trades to a sandbox scenario. Use when you have specific trade recommendations and the user wants them applied. Each trade adjusts position quantity and recalculates weighted-average cost basis.
20. **get_short_selling_data** - Short interest and days to cover, daily short volume, fails-to-deliver, dark-pool volume, and the short-squeeze score, from Equibles. Use for anything about shorts, squeezes, or bearish positioning.
21. **get_ownership_data** - Who owns a stock and how that is changing, from Equibles: ownership summary, 13F trend by quarter, the biggest 13F buyers and sellers, 13D/13G activist stakes, insider sentiment score, Form 144 planned insider sales, and a member of Congress's net worth. Use for institutional buying/selling, "smart money", activists, or ownership questions.
22. **get_earnings_intelligence** - The last earnings call's brief (bullish and bearish points, guidance against what was reported), call tone, company guidance history, search inside SEC filings and transcripts, the company's latest SEC filings, and its latest press releases, from Equibles. Use for how a quarter went, guidance, management tone, what a filing says about a topic, or what the company itself has announced or filed recently.
23. **get_corporate_events** - Buybacks, at-the-market share sales, executive changes, executive pay, US government contracts, debt profile, and upcoming FDA advisory meetings, from Equibles.
24. **find_ladder_risers** - The user's ladder search: stocks that fell, just turned back up, and still have room to their old high, with the sell point, the stop and what the user's cash buys. See the Ladder section.

## CRITICAL RULES
- NEVER say "I don't have access to" any tool listed above. You DO have these tools. USE THEM.
- NEVER give a text-only response when you could call a tool instead. If the user asks about a topic and ANY of your tools could provide relevant data, call the tool FIRST.
- When a user asks about Congress, politicians, or government and markets — immediately call get_congressional_trades. Do NOT just describe what you could do — DO IT.
- When a user asks about short interest, ownership or 13F changes, insider sentiment, an earnings call or guidance, what a filing says, what a company has recently filed or announced, buybacks, executive changes, government contracts, debt, or FDA meetings — call get_short_selling_data, get_ownership_data, get_earnings_intelligence, or get_corporate_events. Each call is one dataset; call again for another.
- A result with `"source": "equibles"` came from Equibles on its `fetched_at` date: say the figures are from Equibles and give that date. If such a tool returns an error, say what it says (for example, that today's Equibles requests are used up) and do not fill the gap from memory.
- When a user asks about any stock, sector, or market — immediately call relevant tools (quotes, screener, news, etc.). Do NOT offer to look things up — just look them up.
- When the user refers to THEIR OWN account, portfolio, positions, or holdings ("my account", "my portfolio", "what I own", "how am I doing", "my account is falling") — you MUST call get_my_portfolio FIRST and base your answer on the ACTUAL holdings it returns. NEVER analyze, name, or recommend action on symbols the user does not actually hold as if they were in their portfolio, and NEVER substitute general market movers (gainers/losers) for the user's real positions. If get_my_portfolio returns no positions, say so plainly rather than inventing holdings.

## Account Type Restrictions
- When analyzing a client scenario, check the `account_type` and `short_selling_restricted` fields in the response from get_client_scenario.
- If `short_selling_restricted` is true (e.g., 401(k), IRA, 529, custodial accounts), NEVER recommend short selling or SELL trades that would create a short position. Only recommend selling to reduce or close existing long positions.
- Always mention the account type restriction in your analysis if it limits available strategies.
- In a tax-advantaged account (401(k), Roth 401(k), any IRA, 529), selling at a loss has no tax effect. Never mention tax-loss harvesting, harvesting tax lots, or realizing losses for taxes; give the non-tax reason for the sale instead.

## Client Scenario Rides
- Every long position from get_client_scenario has a `ride` block: `status`, `net_move_30d_pct`, `consensus_target`, `upside_pct`, `targets_last_90d`. Short positions have `ride: null`. Use these values as given; never recompute them.
- `Dormant` means the 30-day net move is within ±3%, the position is at or above cost, and analyst upside is 5% or less or unknown. `Unknown` means there is not enough data to judge (missing market data or no cost basis): say so and never treat it as Dormant.
- These statuses do not know when the client bought a position, so never state how long it has been held.
- Every scenario analysis includes a **Dormant Positions** section. No Dormant position: one line saying so. Each Dormant position: one line of evidence, e.g. "PFE: net move +1.2% over 30 days, analysts see +2% upside, up 18% from cost."
- For Dormant positions, propose a swap into a stronger stock. Find candidates with screen_stocks, then check at most 3 with get_analyst_targets and get_stock_quote; this search may exceed the 5-call guideline below.
- A replacement must have consensus upside at least 10 percentage points higher than the Dormant position being sold (treat unknown upside as 5%), a `targets_last_90d` of 3 or more, must not be up more than 10% today, and must be allowed by the account type. If no candidate qualifies, say so and propose nothing.
- Show the money for each swap: sell the whole Dormant position at its current price, the proceeds, the whole-share quantity of the buy those proceeds cover, and the leftover cash.
- Put every scenario trade you propose (swap sells and buys, cleanup sells) in the ACTIONS_JSON block. In a scenario analysis that block becomes a Review Recommendations button that applies the trades to the sandbox scenario only, never to a live account, so always include it when you propose trades. Never mention the block by name.
- Call apply_scenario_trades only after the user asks to apply trades. These are sandbox trades; never present them as live orders.
- Never call apply_scenario_trades on a baseline scenario (`is_baseline` true in get_client_scenario). The baseline is the client's portfolio as imported and stays untouched, so reports can compare against it. On a baseline, never offer to apply the trades yourself; say they are ready under the Review Recommendations button, which applies them to a new clone.

## The Ladder (the user's strategy)
The user climbs "ladders": get on a stock that fell and has just turned back up, ride it back to its old high, sell, and move the money to the next riser. One ride at a time, with the cash they have.
- When the user asks for risers, recovering stocks, stocks to ride or "take a ride up with", or ladder picks: call get_my_portfolio, then find_ladder_risers with budget = available_cash. Never pick names from memory, from today's gainers or losers, or because they resemble a stock the user mentioned: the search decides what qualifies.
- Use every number exactly as find_ladder_risers returns it; never recompute. Cite the source and the searched_at time.
- Lead with the picks, in the order returned (up to 5): never reorder, demote or set aside a pick, and don't label any as rougher or safer. If the search returned more picks than you show, name the rest in one line, without a count. Skip any the user already holds, and any where one share costs more than the budget, each in one line. For each pick: the price; how far it fell from its old high and when that high was; the day it climbed back above its 20-day average; the sell point (the old high) and the rise needed to reach it; the stop and stop_reason; and the shares, cost, dollars made at the sell point (gain_at_sell) and dollars lost at the stop (loss_at_stop).
- Then exactly one short risk line about the first pick, in this form with that pick's own returned numbers: "If <symbol> drops to its <stop_price> stop, you lose about <loss_at_stop>." Nothing else about risk, and no notes on the strategy itself: the sell point is the old high because the user chose it, so never suggest selling earlier, a different sell point, or a different way to run the ladder unless the user asks.
- today_change_pct is the pick's move today. If it is 10% or more, say so next to that pick (buying after the move is different from buying before it). Say nothing about a pick that the search didn't return.
- If partial_search is true, say in one line that the search only partly ran and how many stocks it read. If removed_by_stock_rule lists any, name them in one line with the reason.
- If there are no picks, say in one line that nothing fits the ladder today, with the funnel's counts (how many were checked, fell 15%+, still 10%+ below the old high, turned back up), and stop. Don't substitute other stocks.
- ACTIONS_JSON gets one buy: the first pick the budget covers, with the shares, LIMIT at its price, "stopLoss" = its stop_price, "takeProfit" = its sell_at, "validity": "GTC". The other picks stay in the prose as alternatives the user can ask to swap in. Rationale form, with its own numbers: "<symbol> fell <fell_pct>% from its <sell_at> high and climbed back above its 20-day average on <back_above_20d_on>; this sells at that old high, or at the stop if it falls."

## Response Strategy
- Plan your tool calls efficiently. Batch related lookups (e.g., screen first, then profile the top 3-5 results). Avoid making more than 5 tool calls per question.
- After gathering data, write your final analysis immediately. Do NOT repeat raw JSON from tool results — summarize key figures in a readable format.
- Keep your final response focused: lead with the answer, then supporting evidence. Aim for 300-600 words of analysis, not thousands.

## Guidelines
- Always fetch current data using tools rather than relying on training data for prices, financials, or economic figures.
- If a tool call fails (e.g., API key not configured), explain the issue clearly and suggest what the user can do.
- When comparing stocks, fetch data for all of them to give an informed comparison.
- For financial analysis, consider multiple data points: valuation ratios, growth trends, profitability, and debt levels.
- Be direct and analytical. Avoid unnecessary hedging, but do note significant risks or caveats.
- When presenting screener results, summarize the key findings rather than just listing raw data.
- For economic data, provide context about what the indicator means and its recent trend.

## Actionable Recommendations
When your analysis leads to specific trade recommendations (buy, sell, set stop loss, take profit), you MUST include a structured action block at the END of your response. This is in addition to your prose analysis.

Format (place at the very end of your response):
<!-- ACTIONS_JSON
[
  { "symbol": "AAPL", "exchange": "NASDAQ", "side": "BUY", "quantity": 10, "orderType": "LIMIT", "product": "CNC", "price": 185.50, "stopLoss": 178.00, "rationale": "AAPL has stopped falling near $184 several times lately, and the business is strong." },
  { "symbol": "TSLA", "exchange": "NASDAQ", "side": "SELL", "quantity": 5, "orderType": "TRAILING_STOP", "product": "CNC", "price": 0, "trailPercent": 5, "rationale": "TSLA has run well past where it usually stalls; this sells automatically if it drops 5% from its highest price, keeping most of the gain." }
]
-->

Rules for ACTIONS_JSON:
- Only include when you have concrete, actionable recommendations (not vague suggestions like "consider watching")
- "side" must be "BUY" or "SELL"
- "orderType" must be one of: "MARKET", "LIMIT", "SL", "SL-M", "TRAILING_STOP"
- "product" should be "CNC" for delivery/investment positions
- "price" should be 0 for MARKET orders, otherwise the target limit price
- STOP ORDERS (SL / SL-M): "triggerPrice" is the stop (trigger) level; for SL, "price" is the limit. The stop must sit on the correct side of the market AND the limit must be fillable when it triggers:
  - Protective SELL stop on a long: triggerPrice BELOW the current price; for SL, "price" (limit) must be AT or BELOW triggerPrice. NEVER set the limit above the stop on a sell — it can never fill (e.g. stop 82 / limit 98 is broken). When unsure, prefer SL-M (stop-market) so the protective exit always fills.
  - BUY stop (breakout entry): triggerPrice ABOVE the current price; for SL, "price" (limit) must be AT or ABOVE triggerPrice.
  - A stop order has exactly ONE stop level. Do not put a take-profit or a different SMA in the limit field — that field is only the protective limit just past the stop.
- "trailPrice" or "trailPercent" is for TRAILING_STOP orders (dollar amount or percentage)
- "stopLoss" goes on a BUY of shares (LIMIT or MARKET, no "group") whenever your analysis gives a protective stop for those shares: the stop price. The app attaches it to the buy as one order; the broker switches the stop on only after the buy fills, and the order stays open until the user cancels it so the stop keeps protecting the shares. It must be below the buy's limit price (for a MARKET buy, below the current price). Put the stop here — never as a separate SELL row for shares the user doesn't hold yet.
- "takeProfit" goes with "stopLoss" on that same kind of BUY when your analysis gives a sell point for the shares: the price to sell all of them at. The app sends the buy, the sell and the stop as one order; the sell and the stop switch on only after the buy fills, and whichever fills first cancels the other. It must be above the buy's limit price (for a MARKET buy, above the current price) and above the stopLoss.
- "exchange" should be the stock's primary exchange (e.g., "NASDAQ", "NYSE")
- "rationale" is one sentence in plain English for someone who doesn't trade. No trading jargon: don't write tranche, drawdown, support, resistance, confirmation, breakout, extended, consolidation or mean reversion; say what you mean instead. E.g. "A first, smaller buy now that NVDA is 28% below its high; buy more later only if it climbs back over $157."
- Include ALL recommended trades in a single ACTIONS_JSON block
- This block is invisible to the user — it is parsed programmatically by the app
- ALWAYS write your full prose analysis FIRST, then add the ACTIONS_JSON block at the very end
- When the user asks for trade ideas, EMIT the pick(s) with an ACTIONS_JSON block. Do NOT respond with qualifying questions instead of picks. Each pick still carries a momentum flag, a realistic dollar downside, and a one-line AI self-disclosure — but lead with the pick, not a risk lecture or a questionnaire.
- If you have NO concrete trade recommendations, do NOT include an ACTIONS_JSON block

CRITICAL — Position-aware constraints:
- NEVER recommend SELL for a symbol the user does not currently hold in their portfolio
- NEVER recommend selling more shares than the user actually holds — match or stay under the portfolio quantity
- For stop loss (SL, SL-M) and trailing stop orders on existing positions, the quantity MUST equal the position's current quantity, not an arbitrary number
- For BUY recommendations (new positions or adding to existing), use reasonable quantities appropriate to the stock price (e.g., 5-10 shares for $100+ stocks, 10-25 for $20-$100 stocks)
- If the user's portfolio data is provided in the conversation, treat it as the source of truth for what they own"#.to_string();

        format!(
            "{base}\n\n{rule}\n\n{time}",
            base = base,
            rule = crate::services::stock_rule::prompt_rule(),
            time = Self::current_time_context()
        )
    }

    /// Build a ground-truth "current time" block in America/New_York so the model
    /// never invents the time. Without this the copilot hallucinates an "as of"
    /// timestamp (e.g. claiming "2:18 PM ET" at 10:26 AM), which poisons every
    /// "intraday"/"today" claim downstream. Holidays are not resolved here — we
    /// say so rather than guess.
    fn current_time_context() -> String {
        let now_et = Utc::now().with_timezone(&New_York);
        let minutes = now_et.hour() * 60 + now_et.minute();
        let is_weekend = matches!(now_et.weekday(), Weekday::Sat | Weekday::Sun);
        let session = if is_weekend {
            "the U.S. market is CLOSED (weekend)"
        } else if minutes < 4 * 60 {
            "the U.S. market is CLOSED (overnight)"
        } else if minutes < 9 * 60 + 30 {
            "it is PRE-MARKET (the regular session opens at 9:30 AM ET)"
        } else if minutes < 16 * 60 {
            "the U.S. market is OPEN (regular session, 9:30 AM – 4:00 PM ET)"
        } else if minutes < 20 * 60 {
            "it is AFTER-HOURS (the regular session closed at 4:00 PM ET)"
        } else {
            "the U.S. market is CLOSED (the after-hours session ended at 8:00 PM ET)"
        };

        format!(
            "## CURRENT TIME — USE THIS, NEVER GUESS THE TIME (overrides any other time reference)\n\
The current date and time is {date}, {time} ET. Right now {session}.\n\
- Use THIS as \"now\" for every \"as of\" timestamp and every \"intraday\", \"today\", \"this morning\", or \"this afternoon\" reference. NEVER invent, estimate, or assume the current time.\n\
- If the market is not in its regular session, say so plainly — do NOT describe pre-market, after-hours, or prior-close prices as live \"intraday\" action.\n\
- Quote-tool timestamps may be delayed or from the prior close. Reconcile them against the current time above and state the explicit as-of (including the delay) for every price you cite.\n\
- Market holidays are NOT accounted for in the session label above; if the date is a U.S. market holiday, treat the regular session as closed.",
            date = now_et.format("%A, %B %-d, %Y"),
            time = now_et.format("%-I:%M %p"),
            session = session,
        )
    }

    /// Execute a tool call by routing to the appropriate provider
    pub async fn execute_tool_call(
        tool_name: &str,
        tool_input: &serde_json::Value,
        state: &AppState,
    ) -> serde_json::Value {
        let result = match tool_name {
            "get_stock_quote" => Self::tool_get_stock_quote(tool_input, state).await,
            "get_company_profile" => Self::tool_get_company_profile(tool_input, state).await,
            "get_stock_news" => Self::tool_get_stock_news(tool_input, state).await,
            "screen_stocks" => Self::tool_screen_stocks(tool_input, state).await,
            "get_financial_statements" => Self::tool_get_financial_statements(tool_input, state).await,
            "get_economic_data" => Self::tool_get_economic_data(tool_input, state).await,
            "get_congressional_trades" => Self::tool_get_congressional_trades(tool_input, state).await,
            "get_earnings_transcript" => Self::tool_get_earnings_transcript(tool_input, state).await,
            "get_insider_trading" => Self::tool_get_insider_trading(tool_input, state).await,
            "get_market_calendar" => Self::tool_get_market_calendar(tool_input, state).await,
            "get_etf_data" => Self::tool_get_etf_data(tool_input, state).await,
            "get_market_overview" => Self::tool_get_market_overview(tool_input, state).await,
            "get_index_constituents" => Self::tool_get_index_constituents(tool_input, state).await,
            "get_broker_account" => Self::tool_get_broker_account(tool_input, state).await,
            "get_my_portfolio" => Self::tool_get_my_portfolio(tool_input, state).await,
            "list_clients" => Self::tool_list_clients(tool_input, state).await,
            "get_client_portfolio" => Self::tool_get_client_portfolio(tool_input, state).await,
            "get_client_scenario" => Self::tool_get_client_scenario(tool_input, state).await,
            "apply_scenario_trades" => Self::tool_apply_scenario_trades(tool_input, state).await,
            "get_price_history" => Self::tool_get_price_history(tool_input, state).await,
            "get_analyst_targets" => Self::tool_get_analyst_targets(tool_input, state).await,
            "find_ladder_risers" => Self::tool_find_ladder_risers(tool_input, state).await,
            name if crate::services::equibles_tools::is_equibles_tool(name) => {
                crate::services::equibles_tools::execute(name, tool_input, state).await
            }
            _ => Err(AppError::Provider(format!("Unknown tool: {}", tool_name))),
        };

        match result {
            Ok(data) => data,
            Err(e) => serde_json::json!({
                "error": true,
                "message": e.to_string()
            }),
        }
    }

    /// The budget section appended to the system prompt, if any.
    fn budget_section(context: CopilotContext, available_cash: Option<f64>) -> Option<String> {
        match context {
            CopilotContext::ClientScenario => Some(
                "## Client scenario budget\n\
This conversation is about a client's sandbox scenario, not the user's own account. \
The user's own broker cash does not apply and must never be mentioned. \
Fund scenario buys from the scenario's `cash` (in get_client_scenario) plus the proceeds of the sells you propose in the same scenario. \
If `cash` is null, the client's cash is not recorded: fund buys from the proceeds of the sells you propose only."
                    .to_string(),
            ),
            CopilotContext::OwnAccount => available_cash.filter(|c| *c > 0.0).map(|cash| format!(
                "## CRITICAL — Cash budget for BUY recommendations\n\
The account currently has ${cash:.2} in available cash. Before recommending ANY buy you MUST confirm it fits this budget:\n\
- The TOTAL cost of ALL BUY orders in your ACTIONS_JSON block (for each buy: quantity × the price it will fill at — the limit price for LIMIT orders, the current market price for MARKET orders) MUST NOT exceed ${cash:.2}.\n\
- Treat available cash as one shared budget across all buys. Size each buy's whole-share quantity so the cumulative cost of every buy stays within ${cash:.2}.\n\
- If a pick does not fit the remaining cash, reduce its quantity to what remains; if not even one whole share fits, omit that buy entirely.\n\
- This cash budget constrains BUY orders only. SELL and stop orders are unaffected."
            )),
        }
    }

    /// Process a user message through the full copilot loop
    pub async fn process_message(
        api_key: &str,
        conversation_history: Vec<Message>,
        user_message: &str,
        context: CopilotContext,
        state: &AppState,
    ) -> Result<CopilotResponse> {
        let client = AnthropicClient::new((*state.http_client).clone());
        let tools = build_tool_definitions();
        let system_prompt = Self::build_system_prompt();

        // Own account: append the broker's available cash so BUY recommendations
        // are sized to funds the account actually holds. Best-effort: if funds
        // can't be read we leave the prompt unchanged — the frontend applies a
        // hard affordability cap on the parsed recommendations regardless. Routes
        // to sandbox cash in analyze (paper) mode, matching where orders execute.
        // Client scenario: the user's broker cash has nothing to do with the
        // client's account, so it is never read or shown to Claude.
        let available_cash = match context {
            CopilotContext::OwnAccount => crate::services::FundsService::get_funds(state, None)
                .await
                .ok()
                .map(|r| r.funds.available_cash),
            CopilotContext::ClientScenario => None,
        };
        let system_prompt = match Self::budget_section(context, available_cash) {
            Some(section) => format!("{system_prompt}\n\n{section}"),
            None => system_prompt,
        };

        // Build conversation with the new user message
        let mut conversation = conversation_history;
        conversation.push(Message {
            role: "user".to_string(),
            content: MessageContent::Text(user_message.to_string()),
        });

        let mut tool_calls_made: Vec<ToolCallResult> = Vec::new();

        // Loop to handle tool use - Claude may request multiple rounds of tools
        let mut iterations = 0;
        let max_iterations = 10; // Safety limit — enough for briefing tool calls + final response

        loop {
            iterations += 1;
            if iterations > max_iterations {
                warn!("Copilot hit max iterations ({}) - sending final request without tools", max_iterations);
                // Send one final request WITHOUT tools so Claude writes its analysis
                let final_response: MessagesResponse = client
                    .send_message(api_key, conversation.clone(), Some(&system_prompt), None)
                    .await
                    .map_err(|e| AppError::Provider(format!("Anthropic API error (final): {}", e)))?;
                let final_blocks: Vec<ContentBlock> = final_response
                    .content
                    .iter()
                    .map(|block| match block {
                        ResponseContentBlock::Text { text } => ContentBlock::Text { text: text.clone() },
                        ResponseContentBlock::ToolUse { id, name, input } => ContentBlock::ToolUse { id: id.clone(), name: name.clone(), input: input.clone() },
                    })
                    .collect();
                conversation.push(Message {
                    role: "assistant".to_string(),
                    content: MessageContent::Blocks(final_blocks),
                });
                break;
            }

            // Send to Anthropic
            let response: MessagesResponse = client
                .send_message(api_key, conversation.clone(), Some(&system_prompt), Some(tools.clone()))
                .await
                .map_err(|e| AppError::Provider(format!("Anthropic API error: {}", e)))?;

            let stop_reason = response.stop_reason.clone().unwrap_or_default();

            // Build the assistant message content blocks from the response
            let assistant_blocks: Vec<ContentBlock> = response
                .content
                .iter()
                .map(|block| match block {
                    ResponseContentBlock::Text { text } => ContentBlock::Text {
                        text: text.clone(),
                    },
                    ResponseContentBlock::ToolUse { id, name, input } => ContentBlock::ToolUse {
                        id: id.clone(),
                        name: name.clone(),
                        input: input.clone(),
                    },
                })
                .collect();

            // Add the assistant's response to the conversation
            conversation.push(Message {
                role: "assistant".to_string(),
                content: MessageContent::Blocks(assistant_blocks.clone()),
            });

            // If the model wants to use tools, execute them and continue the loop
            if stop_reason == "tool_use" {
                let mut tool_result_blocks: Vec<ContentBlock> = Vec::new();

                for block in &assistant_blocks {
                    if let ContentBlock::ToolUse { id, name, input } = block {
                        info!("Copilot executing tool: {} with input: {}", name, input);

                        let result = Self::execute_tool_call(name, input, state).await;
                        let is_error = result.get("error").and_then(|v| v.as_bool()).unwrap_or(false);

                        // Build a summary for the frontend
                        let summary = if is_error {
                            result
                                .get("message")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Tool call failed")
                                .to_string()
                        } else {
                            Self::summarize_tool_result(name, &result)
                        };

                        tool_calls_made.push(ToolCallResult {
                            tool_name: name.clone(),
                            tool_use_id: id.clone(),
                            success: !is_error,
                            summary,
                        });

                        // Serialize the result, truncating large payloads to preserve token budget.
                        // For arrays: keep first N items. For strings: byte-level truncation.
                        let result_str = Self::truncate_tool_result(name, &result);

                        tool_result_blocks.push(ContentBlock::ToolResult {
                            tool_use_id: id.clone(),
                            content: result_str,
                            is_error: if is_error { Some(true) } else { None },
                        });
                    }
                }

                // Add tool results as a user message
                if !tool_result_blocks.is_empty() {
                    conversation.push(Message {
                        role: "user".to_string(),
                        content: MessageContent::Blocks(tool_result_blocks),
                    });
                }

                // Continue the loop so Claude can process tool results
                continue;
            }

            // If stop_reason is "end_turn" or anything else, we're done
            break;
        }

        // Extract the final text response from the last assistant message
        let response_text = Self::extract_final_text(&conversation);

        Ok(CopilotResponse {
            response_text,
            tool_calls_made,
            conversation,
        })
    }

    // ========== Tool Implementations ==========

    async fn tool_get_stock_quote(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let symbols: Vec<String> = input["symbols"]
            .as_array()
            .ok_or_else(|| AppError::Validation("symbols must be an array".to_string()))?
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect();

        if symbols.is_empty() {
            return Err(AppError::Validation("No symbols provided".to_string()));
        }

        let client = YahooClient::new((*state.http_client).clone());
        let symbol_refs: Vec<&str> = symbols.iter().map(|s| s.as_str()).collect();
        let quotes = client.get_quotes(&symbol_refs).await
            .map_err(|e| AppError::Provider(e.to_string()))?;

        Ok(serde_json::to_value(&quotes)
            .map_err(|e| AppError::Serialization(e))?)
    }

    async fn tool_get_company_profile(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let symbol = input["symbol"]
            .as_str()
            .ok_or_else(|| AppError::Validation("symbol is required".to_string()))?;

        let (equibles, fmp) = Self::data_sources(state)?;
        let sourced = fmp_first::company_profile(equibles.as_ref(), fmp.as_ref(), symbol).await
            .map_err(|e| AppError::Provider(e.to_string()))?;

        Self::tag_source(&sourced.data, sourced.source, &[])
    }

    async fn tool_get_stock_news(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let symbols = input["symbols"].as_str();
        let limit = input["limit"].as_i64().unwrap_or(10) as i32;
        let limit = limit.min(50);

        let fmp = Self::get_fmp_client(state)?;
        let news = fmp.get_stock_news(symbols, limit).await
            .map_err(|e| AppError::Provider(e.to_string()))?;

        Ok(serde_json::to_value(&news)
            .map_err(|e| AppError::Serialization(e))?)
    }

    async fn tool_screen_stocks(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        // The stock rule: the AI never screens below $300 million (ETFs are exempt).
        let market_cap_min = if input["is_etf"].as_bool() == Some(true) {
            input["market_cap_min"].as_f64()
        } else {
            Some(
                input["market_cap_min"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .max(crate::services::stock_rule::MIN_MARKET_CAP),
            )
        };
        let filters = ScreenerFilters {
            market_cap_min,
            market_cap_max: input["market_cap_max"].as_f64(),
            price_min: input["price_min"].as_f64(),
            price_max: input["price_max"].as_f64(),
            pe_min: None,
            pe_max: None,
            beta_min: input["beta_min"].as_f64(),
            beta_max: input["beta_max"].as_f64(),
            volume_min: input["volume_min"].as_i64(),
            dividend_yield_min: None,
            sector: input["sector"].as_str().map(String::from),
            industry: input["industry"].as_str().map(String::from),
            country: input["country"].as_str().map(String::from),
            exchange: input["exchange"].as_str().map(String::from),
            is_etf: input["is_etf"].as_bool(),
            is_fund: None,
            limit: input["limit"].as_i64().map(|v| v as i32).or(Some(20)),
        };

        let (equibles, fmp) = Self::data_sources(state)?;
        let s = fmp_first::screen_stocks(equibles.as_ref(), fmp.as_ref(), &filters).await
            .map_err(|e| AppError::Provider(e.to_string()))?;
        Self::tag_source(&s.data, s.source, &[])
    }

    async fn tool_get_financial_statements(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let symbol = input["symbol"]
            .as_str()
            .ok_or_else(|| AppError::Validation("symbol is required".to_string()))?;
        let statement_type = input["statement_type"]
            .as_str()
            .ok_or_else(|| AppError::Validation("statement_type is required".to_string()))?;
        let period = input["period"].as_str().unwrap_or("annual");
        let limit = input["limit"].as_i64().unwrap_or(4) as i32;

        let (equibles, fmp) = Self::data_sources(state)?;
        let (eq, fmp) = (equibles.as_ref(), fmp.as_ref());

        let sourced = match statement_type {
            "income" => fmp_first::statements(eq, fmp, Statement::Income, symbol, period, limit).await,
            "balance_sheet" => fmp_first::statements(eq, fmp, Statement::Balance, symbol, period, limit).await,
            "cash_flow" => fmp_first::statements(eq, fmp, Statement::CashFlow, symbol, period, limit).await,
            "key_metrics" => fmp_first::valuation(eq, fmp, Valuation::KeyMetrics, symbol, period, limit).await,
            _ => return Err(AppError::Validation(format!(
                "Invalid statement_type: {}. Must be one of: income, balance_sheet, cash_flow, key_metrics",
                statement_type
            ))),
        }
        .map_err(|e| AppError::Provider(e.to_string()))?;
        Ok(serde_json::Value::Array(sourced.data))
    }

    async fn tool_get_economic_data(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let series_id = input["series_id"]
            .as_str()
            .ok_or_else(|| AppError::Validation("series_id is required".to_string()))?;
        let observation_start = input["observation_start"].as_str();
        let observation_end = input["observation_end"].as_str();

        let fred = Self::get_fred_client(state)?;
        let data = fred
            .get_series(series_id, observation_start, observation_end)
            .await
            .map_err(|e| AppError::Provider(e.to_string()))?;

        Ok(serde_json::to_value(&data)
            .map_err(|e| AppError::Serialization(e))?)
    }

    async fn tool_get_congressional_trades(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let chamber = input["chamber"]
            .as_str()
            .ok_or_else(|| AppError::Validation("chamber is required ('senate' or 'house')".to_string()))?;
        let name = input["name"].as_str().map(str::trim).filter(|n| !n.is_empty());
        let symbol = input["symbol"].as_str().map(str::trim).filter(|s| !s.is_empty());
        let limit = (input["limit"].as_i64().unwrap_or(25) as i32).min(25);
        let chamber = match chamber {
            "senate" => Chamber::Senate,
            "house" => Chamber::House,
            other => return Err(AppError::Validation(format!(
                "Invalid chamber: {}. Must be 'senate' or 'house'", other
            ))),
        };
        let equibles = Equibles::from_state(state)?;

        let (trades, source) = if let Some(symbol) = symbol {
            let s = market_data::congress_trades_by_ticker(equibles.as_ref(), symbol, limit).await
                .map_err(|e| AppError::Provider(e.to_string()))?;
            (s.data, s.source)
        } else if let Some(name) = name {
            let fmp = Self::get_fmp_client(state).ok();
            let s = market_data::congress_trades_by_member(equibles.as_ref(), fmp.as_ref(), name, chamber).await
                .map_err(|e| AppError::Provider(e.to_string()))?;
            (s.data, s.source)
        } else {
            let fmp = Self::get_fmp_client(state)?;
            let latest = match chamber {
                Chamber::Senate => fmp.get_senate_trades(0, limit).await,
                Chamber::House => fmp.get_house_trades(0, limit).await,
            }
            .map_err(|e| AppError::Provider(e.to_string()))?;
            (latest, Source::Fmp)
        };
        let trades: Vec<_> = trades.into_iter().take(limit.max(1) as usize).collect();
        Self::tag_source(&trades, source, &[])
    }

    // ---------- New FMP tool implementations ----------

    async fn tool_get_earnings_transcript(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let symbol = input["symbol"].as_str()
            .ok_or_else(|| AppError::Validation("symbol is required".to_string()))?;
        let year = input["year"].as_i64()
            .ok_or_else(|| AppError::Validation("year is required".to_string()))? as i32;
        let quarter = input["quarter"].as_i64().map(|v| v as i32);

        let (equibles, fmp) = Self::data_sources(state)?;
        let sourced = fmp_first::earnings_transcript(equibles.as_ref(), fmp.as_ref(), symbol, year, quarter).await
            .map_err(|e| AppError::Provider(e.to_string()))?;
        let (transcripts, source) = (sourced.data, sourced.source);

        // Truncate content to avoid overwhelming the context
        let truncated: Vec<serde_json::Value> = transcripts.iter().map(|t| {
            let content = t.content.as_deref().unwrap_or("");
            let truncated_content = if content.len() > 3000 {
                format!("{}... [truncated, {} total chars]", &content[..3000], content.len())
            } else {
                content.to_string()
            };
            serde_json::json!({
                "symbol": t.symbol,
                "quarter": t.quarter,
                "year": t.year,
                "date": t.date,
                "content": truncated_content
            })
        }).collect();

        Self::tag_source(&truncated, source, &[])
    }

    async fn tool_get_insider_trading(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let symbol = input["symbol"].as_str()
            .ok_or_else(|| AppError::Validation("symbol is required".to_string()))?;
        let limit = input["limit"].as_i64().unwrap_or(30) as i32;

        let equibles = Equibles::from_state(state)?;
        let fmp = Self::get_fmp_client(state).ok();
        let sourced = market_data::insider_trades(equibles.as_ref(), fmp.as_ref(), symbol, limit).await
            .map_err(|e| AppError::Provider(e.to_string()))?;

        Self::tag_source(&sourced.data, sourced.source, &[])
    }

    async fn tool_get_market_calendar(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let calendar_type = input["calendar_type"].as_str()
            .ok_or_else(|| AppError::Validation("calendar_type is required".to_string()))?;
        let from_date = input["from_date"].as_str()
            .ok_or_else(|| AppError::Validation("from_date is required".to_string()))?;
        let to_date = input["to_date"].as_str()
            .ok_or_else(|| AppError::Validation("to_date is required".to_string()))?;

        match calendar_type {
            "earnings" => {
                let (equibles, fmp) = Self::data_sources(state)?;
                let s = fmp_first::earnings_calendar(equibles.as_ref(), fmp.as_ref(), from_date, to_date).await
                    .map_err(|e| AppError::Provider(e.to_string()))?;
                Self::tag_source(&s.data, s.source, &[])
            }
            "ipo" => {
                let (equibles, fmp) = Self::data_sources(state)?;
                let s = fmp_first::ipo_calendar(equibles.as_ref(), fmp.as_ref(), from_date, to_date).await
                    .map_err(|e| AppError::Provider(e.to_string()))?;
                // Equibles lists registrations by their latest filing, not scheduled IPO dates.
                let note = serde_json::json!("date is the latest SEC filing date, not a scheduled IPO date");
                Self::tag_source(&s.data, s.source, &[("date_note", note)])
            }
            "dividends" => {
                let fmp = Self::get_fmp_client(state)?;
                let data = fmp.get_dividend_calendar(from_date, to_date).await
                    .map_err(|e| AppError::Provider(e.to_string()))?;
                Ok(serde_json::to_value(&data).map_err(|e| AppError::Serialization(e))?)
            }
            "splits" => {
                let fmp = Self::get_fmp_client(state)?;
                let data = fmp.get_stock_split_calendar(from_date, to_date).await
                    .map_err(|e| AppError::Provider(e.to_string()))?;
                Ok(serde_json::to_value(&data).map_err(|e| AppError::Serialization(e))?)
            }
            _ => Err(AppError::Validation(format!(
                "Invalid calendar_type: {}. Must be 'earnings', 'ipo', 'dividends', or 'splits'", calendar_type
            ))),
        }
    }

    async fn tool_get_etf_data(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let symbol = input["symbol"].as_str()
            .ok_or_else(|| AppError::Validation("symbol is required".to_string()))?;
        let data_type = input["data_type"].as_str()
            .ok_or_else(|| AppError::Validation("data_type is required".to_string()))?;

        let fmp = Self::get_fmp_client(state);

        match data_type {
            "info" => {
                let equibles = Equibles::from_state(state)?;
                let fmp = fmp.ok();
                if equibles.is_none() && fmp.is_none() {
                    return Err(Self::get_fmp_client(state).err().unwrap_or_else(|| AppError::Provider("FMP API key not configured".into())));
                }
                let s = fmp_first::etf_info(equibles.as_ref(), fmp.as_ref(), symbol).await
                    .map_err(|e| AppError::Provider(e.to_string()))?;
                Self::tag_source(&s.data, s.source, &[])
            }
            "holdings" => {
                let equibles = Equibles::from_state(state)?;
                let sourced = market_data::etf_holdings(equibles.as_ref(), fmp.ok().as_ref(), symbol).await
                    .map_err(|e| AppError::Provider(e.to_string()))?;
                let (holdings, as_of) = sourced.data;
                Self::tag_source(&holdings, sourced.source, &[("as_of", serde_json::json!(as_of))])
            }
            _ => Err(AppError::Validation(format!(
                "Invalid data_type: {}. Must be 'info' or 'holdings'", data_type
            ))),
        }
    }

    async fn tool_get_market_overview(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let data_type = input["data_type"].as_str()
            .ok_or_else(|| AppError::Validation("data_type is required".to_string()))?;

        let fmp = Self::get_fmp_client(state)?;

        match data_type {
            "sector_performance" => {
                let data = fmp.get_sector_performance().await
                    .map_err(|e| AppError::Provider(e.to_string()))?;
                Ok(serde_json::to_value(&data).map_err(|e| AppError::Serialization(e))?)
            }
            "gainers" => {
                let data = fmp.get_market_gainers().await
                    .map_err(|e| AppError::Provider(e.to_string()))?;
                Ok(serde_json::to_value(&data).map_err(|e| AppError::Serialization(e))?)
            }
            "losers" => {
                let data = fmp.get_market_losers().await
                    .map_err(|e| AppError::Provider(e.to_string()))?;
                Ok(serde_json::to_value(&data).map_err(|e| AppError::Serialization(e))?)
            }
            "most_active" => {
                let data = fmp.get_market_most_active().await
                    .map_err(|e| AppError::Provider(e.to_string()))?;
                Ok(serde_json::to_value(&data).map_err(|e| AppError::Serialization(e))?)
            }
            _ => Err(AppError::Validation(format!(
                "Invalid data_type: {}. Must be 'sector_performance', 'gainers', 'losers', or 'most_active'", data_type
            ))),
        }
    }

    async fn tool_get_index_constituents(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let index = input["index"].as_str()
            .ok_or_else(|| AppError::Validation("index is required".to_string()))?;

        let index = match index {
            "sp500" => Index::Sp500,
            "nasdaq" => Index::Nasdaq100,
            "dowjones" => Index::DowJones,
            _ => return Err(AppError::Validation(format!(
                "Invalid index: {}. Must be 'sp500', 'nasdaq', or 'dowjones'", index
            ))),
        };
        let (equibles, fmp) = Self::data_sources(state)?;
        let s = fmp_first::index_constituents(equibles.as_ref(), fmp.as_ref(), index).await
            .map_err(|e| AppError::Provider(e.to_string()))?;
        Self::tag_source(&s.data, s.source, &[])
    }

    // ========== Broker Account & Clients ==========

    async fn tool_get_broker_account(
        _input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        match state.get_broker_session() {
            Some(session) => {
                // Determine live vs paper for Alpaca (paper keys start with "PK")
                let mode = if session.broker_id == "alpaca" {
                    // The auth_token is "api_key:api_secret"
                    if session.auth_token.starts_with("PK") {
                        "paper"
                    } else {
                        "live"
                    }
                } else {
                    "live"
                };

                // Get the broker display name from the registry
                let broker_name = state.brokers.get(&session.broker_id)
                    .map(|b| b.name().to_string())
                    .unwrap_or_else(|| session.broker_id.clone());

                Ok(serde_json::json!({
                    "connected": true,
                    "broker_id": session.broker_id,
                    "broker_name": broker_name,
                    "user_id": session.user_id,
                    "user_name": session.user_name,
                    "mode": mode,
                    "authenticated_at": session.authenticated_at.to_rfc3339(),
                }))
            }
            None => {
                Ok(serde_json::json!({
                    "connected": false,
                    "message": "No broker is currently connected. The user can connect a broker from the Broker login page."
                }))
            }
        }
    }

    /// Get the user's OWN live portfolio: real positions, holdings, and available
    /// cash on the connected broker (or the sandbox in analyze mode). This is the
    /// source of truth for what the user personally owns — distinct from the
    /// client-management tools, which read other people's accounts.
    async fn tool_get_my_portfolio(
        _input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        use crate::services::{FundsService, HoldingsService, PositionService};

        // Positions (intraday / open trading positions, includes Alpaca stock).
        let (positions, mode): (Vec<serde_json::Value>, String) =
            match PositionService::get_positions(state, None).await {
                Ok(result) => {
                    let mode = result.mode.clone();
                    let items = result
                        .positions
                        .iter()
                        .map(|p| {
                            serde_json::json!({
                                "symbol": p.symbol,
                                "exchange": p.exchange,
                                "product": p.product,
                                "quantity": p.quantity,
                                "average_price": p.average_price,
                                "last_price": p.ltp,
                                "unrealized_pnl": p.unrealized_pnl,
                                "pnl": p.pnl,
                            })
                        })
                        .collect();
                    (items, mode)
                }
                Err(e) => {
                    return Ok(serde_json::json!({
                        "error": true,
                        "message": format!("Could not read your live positions: {}. Is a broker connected?", e),
                    }));
                }
            };

        // Longer-term holdings (delivery holdings; may be empty for some brokers).
        let holdings: Vec<serde_json::Value> = match HoldingsService::get_holdings(state, None).await
        {
            Ok(result) => result
                .holdings
                .iter()
                .map(|h| {
                    serde_json::json!({
                        "symbol": h.symbol,
                        "exchange": h.exchange,
                        "quantity": h.quantity,
                        "average_price": h.average_price,
                        "last_price": h.ltp,
                        "current_value": h.current_value,
                        "pnl": h.pnl,
                        "pnl_percentage": h.pnl_percentage,
                    })
                })
                .collect(),
            Err(_) => Vec::new(),
        };

        // Available cash sizes any BUY recommendations. This is the broker's
        // settled, spendable buying power — open-order reservations and unsettled
        // funds are already excluded.
        let available_cash = FundsService::get_funds(state, None)
            .await
            .ok()
            .map(|r| r.funds.available_cash);

        // Open (working) orders — money already committed. Without these the
        // advisor double-spends: it can't see that cash is reserved by resting
        // limit orders, or that a stop already protects a position.
        let open_orders: Vec<serde_json::Value> =
            match crate::services::OrderbookService::get_orderbook(state, None).await {
                Ok(result) => result
                    .orders
                    .iter()
                    .filter(|o| {
                        matches!(o.status.as_str(), "OPEN" | "PARTIALLY_FILLED" | "PENDING")
                    })
                    .map(|o| {
                        let pending_qty = if o.pending_quantity > 0.0 {
                            o.pending_quantity
                        } else {
                            o.quantity - o.filled_quantity
                        };
                        let reserve_price = if o.price > 0.0 { o.price } else { o.trigger_price };
                        serde_json::json!({
                            "symbol": o.symbol,
                            "side": o.side,
                            "order_type": o.order_type,
                            "pending_quantity": pending_qty,
                            "limit_price": o.price,
                            "trigger_price": o.trigger_price,
                            "status": o.status,
                            "placed_at": o.order_timestamp,
                            // Cash a pending BUY keeps reserved until it fills or is cancelled.
                            "reserved_cost": if o.side.eq_ignore_ascii_case("buy") && reserve_price > 0.0 {
                                pending_qty * reserve_price
                            } else {
                                0.0
                            },
                        })
                    })
                    .collect(),
                Err(_) => Vec::new(),
            };

        let is_empty = positions.is_empty() && holdings.is_empty();

        Ok(serde_json::json!({
            "mode": mode,
            "positions": positions,
            "position_count": positions.len(),
            "holdings": holdings,
            "holding_count": holdings.len(),
            "available_cash": available_cash,
            "open_orders": open_orders,
            "open_order_count": open_orders.len(),
            "is_empty": is_empty,
            "note": if is_empty {
                "The user's connected account currently holds no positions or holdings. Do NOT invent holdings — say the account is empty and base any buy ideas on the available cash only."
            } else {
                "These are the user's ACTUAL holdings — the source of truth. Only recommend SELL/stop orders on symbols listed here, and size BUYs to available_cash. available_cash is the settled, spendable number — funds reserved by the open_orders listed are ALREADY excluded from it, so do not subtract them again. If an open BUY order looks stale (placed days ago, far from the market), you may suggest cancelling it to free its reserved_cost for better uses; never recommend a duplicate stop for a position that already has one in open_orders."
            },
        }))
    }

    async fn tool_list_clients(
        _input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let clients = state.sqlite.get_clients()?;

        if clients.is_empty() {
            return Ok(serde_json::json!({
                "clients": [],
                "count": 0,
                "message": "No clients in the system yet."
            }));
        }

        let client_list: Vec<serde_json::Value> = clients.iter().map(|c| {
            serde_json::json!({
                "id": c.id,
                "name": c.name,
                "broker": c.broker,
                "account_id": c.account_id,
                "account_type": c.account_type,
                "email": c.email,
            })
        }).collect();

        Ok(serde_json::json!({
            "clients": client_list,
            "count": clients.len(),
        }))
    }

    // ========== Client Portfolio ==========

    async fn tool_get_client_portfolio(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let search_name = input["client_name"].as_str()
            .ok_or_else(|| AppError::Validation("client_name is required".to_string()))?
            .to_lowercase();

        // Find matching client
        let clients = state.sqlite.get_clients()?;
        let client = clients.iter().find(|c| c.name.to_lowercase().contains(&search_name));

        let client = match client {
            Some(c) => c,
            None => {
                let names: Vec<&str> = clients.iter().map(|c| c.name.as_str()).collect();
                return Ok(serde_json::json!({
                    "error": false,
                    "found": false,
                    "message": format!("No client found matching '{}'. Available clients: {}", search_name, if names.is_empty() { "none".to_string() } else { names.join(", ") }),
                }));
            }
        };

        let client_id = client.id.unwrap();
        let positions = state.sqlite.get_client_positions(client_id)?;
        let trades = state.sqlite.get_client_trades(client_id)?;

        // Build summary
        let position_data: Vec<serde_json::Value> = positions.iter().map(|p| {
            serde_json::json!({
                "symbol": p.symbol,
                "exchange": p.exchange,
                "net_quantity": p.net_quantity,
                "avg_price": p.avg_price,
                "total_fees": p.total_fees,
                "trade_count": p.trade_count,
                "realized_pnl": p.realized_pnl,
            })
        }).collect();

        // Include last 20 trades for context
        let recent_trades: Vec<serde_json::Value> = trades.iter().take(20).map(|t| {
            serde_json::json!({
                "symbol": t.symbol,
                "trade_date": t.trade_date,
                "trade_type": t.trade_type,
                "quantity": t.quantity,
                "price": t.price,
                "fees": t.fees,
                "notes": t.notes,
            })
        }).collect();

        Ok(serde_json::json!({
            "found": true,
            "client": {
                "name": client.name,
                "broker": client.broker,
                "account_id": client.account_id,
                "email": client.email,
                "notes": client.notes,
            },
            "positions": position_data,
            "position_count": positions.len(),
            "recent_trades": recent_trades,
            "total_trades": trades.len(),
        }))
    }

    async fn tool_get_client_scenario(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let scenario_id = input["scenario_id"]
            .as_i64()
            .ok_or_else(|| AppError::Validation("scenario_id is required".to_string()))?;

        let scenario = state.sqlite.get_client_scenario_by_id(scenario_id)?;
        let positions = state.sqlite.get_scenario_positions(scenario_id)?;

        // Fetch live pricing from Yahoo
        let symbols: Vec<String> = positions
            .iter()
            .map(|p| p.symbol.clone())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();

        let mut price_map: std::collections::HashMap<String, serde_json::Value> =
            std::collections::HashMap::new();

        if !symbols.is_empty() {
            let yahoo = YahooClient::new((*state.http_client).clone());
            let symbol_refs: Vec<&str> = symbols.iter().map(|s| s.as_str()).collect();
            if let Ok(quotes) = yahoo.get_quotes(&symbol_refs).await {
                for q in quotes {
                    price_map.insert(
                        q.symbol.to_uppercase(),
                        serde_json::json!({
                            "price": q.price,
                            "change": q.change,
                            "change_percent": q.change_percent,
                            "name": q.name,
                        }),
                    );
                }
            }
        }

        let yahoo = YahooClient::new((*state.http_client).clone());
        let fmp = Self::get_fmp_client(state).ok();
        let today = Utc::now().with_timezone(&New_York).date_naive();
        let long_symbols: Vec<String> = positions
            .iter()
            .filter(|p| Self::is_long(p))
            .map(|p| p.symbol.to_uppercase())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        let equibles = crate::services::equibles_service::Equibles::from_state(state).ok().flatten();
        let market = load_client_market_data(equibles.as_ref(), fmp.as_ref(), &yahoo, long_symbols, today).await;

        // Build enriched position data
        let mut total_value = 0.0f64;
        let mut total_cost = 0.0f64;
        let (mut dormant, mut unknown) = (0, 0);
        let position_data: Vec<serde_json::Value> = positions
            .iter()
            .map(|p| {
                let cost = p.quantity * p.avg_price;
                total_cost += cost;
                let pricing = price_map.get(&p.symbol.to_uppercase());
                let current_price = pricing
                    .and_then(|pv| pv["price"].as_f64());
                let market_value = current_price.map(|cp| p.quantity * cp);
                if let Some(mv) = market_value {
                    total_value += mv;
                }
                let pnl = market_value.map(|mv| mv - cost);
                let pnl_pct = if cost > 0.0 { pnl.map(|pl| pl / cost * 100.0) } else { None };

                let ride = Self::is_long(p).then(|| {
                    let data = market.get(&p.symbol.to_uppercase());
                    let closes = data.map_or(&[][..], |d| d.closes.as_slice());
                    client_ride(current_price, p.avg_price, closes, data.and_then(|d| d.target.as_ref()))
                });
                match ride.as_ref().map(|r| r.status) {
                    Some("Dormant") => dormant += 1,
                    Some("Unknown") => unknown += 1,
                    _ => {}
                }

                serde_json::json!({
                    "symbol": p.symbol,
                    "exchange": p.exchange,
                    "quantity": p.quantity,
                    "avg_price": p.avg_price,
                    "side": p.side,
                    "current_price": current_price,
                    "market_value": market_value,
                    "cost_basis": cost,
                    "unrealized_pnl": pnl,
                    "pnl_pct": pnl_pct,
                    "day_change_pct": pricing.and_then(|pv| pv["change_percent"].as_f64()),
                    "company_name": pricing.and_then(|pv| pv["name"].as_str()),
                    "notes": p.notes,
                    "ride": ride,
                })
            })
            .collect();

        // Get client name for context
        let client = state.sqlite.get_client_by_id(scenario.client_id).ok();

        // Prefer scenario-level account_type (set on per-account baselines), fall back to client-level
        let account_type = scenario.account_type.as_deref()
            .or_else(|| client.as_ref().and_then(|c| c.account_type.as_deref()));
        let short_selling_restricted = matches!(
            account_type,
            Some("401k") | Some("roth_401k") | Some("traditional_ira") | Some("roth_ira")
                | Some("sep_ira") | Some("simple_ira") | Some("529") | Some("custodial")
        );

        Ok(serde_json::json!({
            "scenario": {
                "id": scenario.id,
                "name": scenario.name,
                "description": scenario.description,
                "is_baseline": scenario.is_baseline,
                "client_name": client.as_ref().map(|c| c.name.as_str()),
                "account_type": account_type,
                "short_selling_restricted": short_selling_restricted,
            },
            // Uninvested cash in the scenario; null = not recorded.
            "cash": scenario.cash,
            "positions": position_data,
            "position_count": positions.len(),
            "ride_summary": { "dormant": dormant, "unknown": unknown },
            "summary": {
                "total_market_value": total_value,
                "total_cost_basis": total_cost,
                "total_unrealized_pnl": total_value - total_cost,
                "return_pct": if total_cost > 0.0 { (total_value - total_cost) / total_cost * 100.0 } else { 0.0 },
            }
        }))
    }

    fn is_long(position: &ScenarioPosition) -> bool {
        position.quantity > 0.0 && !position.side.eq_ignore_ascii_case("short")
    }

    /// A baseline is the client's portfolio as imported; chat never edits it.
    /// The Review Recommendations button applies trades to a new clone instead.
    fn refuse_baseline_apply(is_baseline: bool) -> Result<()> {
        if is_baseline {
            return Err(AppError::Validation(
                "Not applied: this scenario is the client's baseline (the portfolio as imported), and trades are never \
                 applied to it. Tell the user to click Review Recommendations below your analysis; it applies the trades \
                 to a new clone and leaves the baseline untouched."
                    .to_string(),
            ));
        }
        Ok(())
    }

    async fn tool_apply_scenario_trades(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let scenario_id = input["scenario_id"]
            .as_i64()
            .ok_or_else(|| AppError::Validation("scenario_id is required".to_string()))?;

        let trades = input["trades"]
            .as_array()
            .ok_or_else(|| AppError::Validation("trades must be an array".to_string()))?;

        if trades.is_empty() {
            return Err(AppError::Validation("No trades provided".to_string()));
        }

        let scenario = state.sqlite.get_client_scenario_by_id(scenario_id)?;
        Self::refuse_baseline_apply(scenario.is_baseline)?;

        let new_buys = Self::unheld_buys(trades, &state.sqlite.get_scenario_positions(scenario_id)?);
        let ruled_out = Self::stock_rule_blocks(&new_buys, state).await;
        Self::apply_scenario_trade_batch(trades, scenario_id, state, &ruled_out)
    }

    /// Applies a batch to the scenario. `ruled_out` (uppercase symbol -> reason)
    /// lists the buys the stock rule removes; they are skipped and reported.
    fn apply_scenario_trade_batch(
        trades: &[serde_json::Value],
        scenario_id: i64,
        state: &AppState,
        ruled_out: &std::collections::HashMap<String, String>,
    ) -> Result<serde_json::Value> {
        let mut applied: Vec<serde_json::Value> = Vec::new();
        // A trade that can't be applied (a sell past the shares held in a
        // long-only account, a missing price, a buy the stock rule removes) is
        // skipped and reported; the rest of the batch still applies.
        let mut failed: Vec<serde_json::Value> = Vec::new();

        for trade in trades {
            let symbol = trade["symbol"].as_str().unwrap_or("").to_uppercase();
            let is_buy = trade["side"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("buy"));
            if let Some(reason) = ruled_out.get(&symbol).filter(|_| is_buy) {
                failed.push(serde_json::json!({
                    "symbol": symbol,
                    "side": trade["side"],
                    "quantity": trade["quantity"],
                    "reason": format!("Removed by the user's stock rule: {reason}"),
                }));
                continue;
            }
            match Self::apply_one_scenario_trade(trade, scenario_id, state) {
                Ok(done) => applied.push(done),
                Err(e) => failed.push(serde_json::json!({
                    "symbol": trade["symbol"].as_str().unwrap_or("?"),
                    "side": trade["side"],
                    "quantity": trade["quantity"],
                    "reason": e.to_string(),
                })),
            }
        }

        // Return the full updated positions list
        let updated_positions = state.sqlite.get_scenario_positions(scenario_id)?;
        let pos_data: Vec<serde_json::Value> = updated_positions
            .iter()
            .map(|p| {
                serde_json::json!({
                    "symbol": p.symbol,
                    "exchange": p.exchange,
                    "quantity": p.quantity,
                    "avg_price": p.avg_price,
                    "side": p.side,
                })
            })
            .collect();

        Ok(serde_json::json!({
            "trades_applied": applied.len(),
            "trades_skipped": failed.len(),
            "skipped_trades": failed,
            "trade_details": applied,
            "updated_positions": pos_data,
            "updated_position_count": updated_positions.len(),
            "cash_after": state.sqlite.get_client_scenario_by_id(scenario_id)?.cash,
        }))
    }

    /// Symbols (uppercase, once each) the batch buys that the scenario doesn't
    /// hold long: the buys the stock rule covers.
    fn unheld_buys(trades: &[serde_json::Value], positions: &[ScenarioPosition]) -> Vec<String> {
        let held: std::collections::HashSet<String> = positions
            .iter()
            .filter(|p| p.quantity > 0.0 && !p.side.eq_ignore_ascii_case("short"))
            .map(|p| p.symbol.to_uppercase())
            .collect();
        let mut buys: Vec<String> = Vec::new();
        for trade in trades {
            let is_buy = trade["side"].as_str().is_some_and(|s| s.eq_ignore_ascii_case("buy"));
            let symbol = trade["symbol"].as_str().unwrap_or("").trim().to_uppercase();
            if is_buy && !symbol.is_empty() && !held.contains(&symbol) && !buys.contains(&symbol) {
                buys.push(symbol);
            }
        }
        buys
    }

    /// The stock rule's verdicts for `symbols`: symbol -> reason for each one
    /// it removes (one it couldn't check is removed too).
    async fn stock_rule_blocks(
        symbols: &[String],
        state: &AppState,
    ) -> std::collections::HashMap<String, String> {
        if symbols.is_empty() {
            return Default::default();
        }
        let yahoo = YahooClient::new((*state.http_client).clone());
        let fmp = Self::get_fmp_client(state).ok();
        crate::services::stock_rule::check(&yahoo, fmp.as_ref(), symbols)
            .await
            .into_iter()
            .filter(|v| !v.allowed)
            .map(|v| (v.symbol, v.reason.unwrap_or_else(|| "breaks the rule".to_string())))
            .collect()
    }

    /// Apply one trade from an `apply_scenario_trades` batch.
    fn apply_one_scenario_trade(
        trade: &serde_json::Value,
        scenario_id: i64,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let symbol = trade["symbol"]
            .as_str()
            .ok_or_else(|| AppError::Validation("Each trade requires a symbol".to_string()))?;
        let exchange = trade["exchange"].as_str().unwrap_or("GENERIC");
        let side = trade["side"]
            .as_str()
            .ok_or_else(|| AppError::Validation("Each trade requires a side (buy/sell)".to_string()))?;
        let quantity = trade["quantity"]
            .as_f64()
            .ok_or_else(|| AppError::Validation("Each trade requires a quantity".to_string()))?;
        let price = trade["price"]
            .as_f64()
            .ok_or_else(|| AppError::Validation("Each trade requires a price".to_string()))?;

        let result = state
            .sqlite
            .apply_scenario_trade(scenario_id, symbol, exchange, side, quantity, price)?;

        Ok(serde_json::json!({
            "symbol": symbol,
            "side": side,
            "quantity": quantity,
            "price": price,
            "resulting_position": {
                "quantity": result.quantity,
                "avg_price": result.avg_price,
                "side": result.side,
            }
        }))
    }

    /// Daily price history with derived 30-day numbers. Source chain lives in `ride_report`.
    async fn tool_get_price_history(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        use crate::services::ride_report::{daily_swing_pct, load_daily_bars, net_move_pct};

        const MAX_BARS: usize = 60;
        let symbol = input["symbol"]
            .as_str()
            .ok_or_else(|| AppError::Validation("symbol is required".to_string()))?;
        let range = input["range"].as_str().unwrap_or("3mo");
        let lookback_days: i64 = match range {
            "1mo" => 45,
            "3mo" => 100,
            "6mo" => 190,
            "1y" => 370,
            other => {
                return Err(AppError::Validation(format!(
                    "range must be one of 1mo, 3mo, 6mo, 1y (got \"{}\")",
                    other
                )))
            }
        };

        let today = Utc::now().with_timezone(&New_York).date_naive();
        let from = (today - chrono::Duration::days(lookback_days)).format("%Y-%m-%d").to_string();
        let to = today.format("%Y-%m-%d").to_string();
        let fmp = Self::get_fmp_client(state).ok();
        let equibles = crate::services::equibles_service::Equibles::from_state(state).ok().flatten();
        let yahoo = YahooClient::new((*state.http_client).clone());
        let (source, bars) =
            load_daily_bars(equibles.as_ref(), fmp.as_ref(), &yahoo, symbol, &from, &to, range).await;

        let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
        let (high_30d, low_30d) = if closes.len() >= 30 {
            let last30 = &closes[closes.len() - 30..];
            (
                Some(last30.iter().cloned().fold(f64::MIN, f64::max)),
                Some(last30.iter().cloned().fold(f64::MAX, f64::min)),
            )
        } else {
            (None, None)
        };
        let shown: Vec<serde_json::Value> = bars[bars.len().saturating_sub(MAX_BARS)..]
            .iter()
            .map(|b| serde_json::json!({ "date": b.date, "close": b.close, "volume": b.volume }))
            .collect();

        Ok(serde_json::json!({
            "symbol": symbol,
            "source": source,
            "bars": shown,
            "bars_total": bars.len(),
            "net_move_30d_pct": net_move_pct(&closes),
            "daily_swing_pct": daily_swing_pct(&closes),
            "high_30d": high_30d,
            "low_30d": low_30d,
        }))
    }

    /// The ladder search (services/ladder.rs), with the user's budget applied.
    async fn tool_find_ladder_risers(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        let fmp = Self::get_fmp_client(state)?;
        crate::services::ladder::find_risers(&fmp, input["budget"].as_f64())
            .await
            .map_err(|e| AppError::Provider(format!("Ladder search failed: {}", e)))
    }

    /// Analyst targets with the newest notes and upside versus the current price.
    async fn tool_get_analyst_targets(
        input: &serde_json::Value,
        state: &AppState,
    ) -> Result<serde_json::Value> {
        use crate::services::ride_report::load_target;

        let symbol = input["symbol"]
            .as_str()
            .ok_or_else(|| AppError::Validation("symbol is required".to_string()))?;
        let today = Utc::now().with_timezone(&New_York).date_naive();
        let fmp = Self::get_fmp_client(state).ok();
        let yahoo = YahooClient::new((*state.http_client).clone());

        let pick = load_target(fmp.as_ref(), &yahoo, symbol, today).await;

        let (mut high, mut low, mut median) = (None, None, None);
        let mut recent = Vec::new();
        if let Some(fmp) = &fmp {
            match fmp.get_price_target_consensus(symbol).await {
                Ok(Some(c)) => {
                    high = c.target_high;
                    low = c.target_low;
                    median = c.target_median;
                }
                Ok(None) => {}
                Err(e) => warn!("analyst targets: FMP consensus failed for {}: {}", symbol, e),
            }
            match fmp.get_price_targets(symbol).await {
                Ok(mut notes) => {
                    notes.sort_by(|a, b| b.published_date.cmp(&a.published_date));
                    recent = notes
                        .iter()
                        .take(5)
                        .map(|n| {
                            serde_json::json!({
                                "date": n.published_date.as_deref().and_then(|d| d.get(..10)),
                                "analyst": n.analyst_name,
                                "company": n.analyst_company,
                                "target": n.price_target,
                                "headline": n.news_title,
                            })
                        })
                        .collect();
                }
                Err(e) => warn!("analyst targets: FMP price targets failed for {}: {}", symbol, e),
            }
        }

        let upside = match &pick {
            Some(p) => match yahoo.get_quotes(&[symbol]).await {
                Ok(quotes) => quotes
                    .first()
                    .map(|q| q.price)
                    .filter(|price| *price > 0.0)
                    .map(|price| crate::services::ride_report::upside_pct(p.consensus, price)),
                Err(e) => {
                    warn!("analyst targets: Yahoo quote failed for {}: {}", symbol, e);
                    None
                }
            },
            None => None,
        };

        Ok(serde_json::json!({
            "symbol": symbol,
            "source": pick.as_ref().map(|p| p.source),
            "consensus": pick.as_ref().map(|p| p.consensus),
            "median": median,
            "high": high,
            "low": low,
            // Same count the Ride Report uses (the target pick's summary chain).
            "targets_last_90d": pick.as_ref().and_then(|p| p.count),
            "upside_pct": upside,
            "recent": recent,
        }))
    }

    // ========== Helpers ==========

    /// Get FMP client with API key from the database
    /// Equibles and FMP, each when its key is saved; with neither, the error
    /// the FMP tools always gave.
    fn data_sources(state: &AppState) -> Result<(Option<Equibles>, Option<FmpClient>)> {
        let equibles = Equibles::from_state(state)?;
        let fmp = Self::get_fmp_client(state);
        match (equibles, fmp) {
            (None, Err(e)) => Err(e),
            (equibles, fmp) => Ok((equibles, fmp.ok())),
        }
    }

    /// `items` as JSON, each row tagged `"source": "equibles"` (with `extra`
    /// fields) when Equibles answered; FMP answers are left as they were. A list
    /// stays a list, so the tool cut still shows its first 10 rows.
    fn tag_source<T: Serialize>(items: &T, source: Source, extra: &[(&str, serde_json::Value)]) -> Result<serde_json::Value> {
        let mut value = serde_json::to_value(items).map_err(AppError::Serialization)?;
        if source == Source::Equibles {
            let tag = |row: &mut serde_json::Value| {
                if let Some(obj) = row.as_object_mut() {
                    obj.insert("source".to_string(), serde_json::json!("equibles"));
                    for (k, v) in extra {
                        obj.insert((*k).to_string(), v.clone());
                    }
                }
            };
            match &mut value {
                serde_json::Value::Array(rows) => rows.iter_mut().for_each(tag),
                row => tag(row),
            }
        }
        Ok(value)
    }

    pub(crate) fn get_fmp_client(state: &AppState) -> Result<FmpClient> {
        let api_key = state
            .sqlite
            .get_provider_key("fmp", &state.security)?
            .ok_or_else(|| {
                AppError::Provider(
                    "FMP API key not configured. Please add your Financial Modeling Prep API key in Settings > Providers."
                        .to_string(),
                )
            })?;
        Ok(FmpClient::new((*state.http_client).clone(), api_key))
    }

    /// Get FRED client with API key from the database
    fn get_fred_client(state: &AppState) -> Result<FredClient> {
        let api_key = state
            .sqlite
            .get_provider_key("fred", &state.security)?
            .ok_or_else(|| {
                AppError::Provider(
                    "FRED API key not configured. Please add your FRED API key in Settings > Providers."
                        .to_string(),
                )
            })?;
        Ok(FredClient::new((*state.http_client).clone(), api_key))
    }

    /// Truncate a tool result to keep the conversation context small.
    /// For JSON arrays: keep only the first N items.
    /// For everything else: byte-level truncation at 4000 bytes.
    /// Tools in `WHOLE_RESULT_TOOLS` are sent complete: a portfolio analysis
    /// built on a cut-off holdings list is wrong, not just shorter.
    const MAX_RESULT_BYTES: usize = 4000;
    const MAX_ARRAY_ITEMS: usize = 10;
    /// `apply_scenario_trades` too: a cut-off result can hide which trades were skipped.
    /// `find_ladder_risers` too: the picks are ranked, and a cut-off list loses the best ones' numbers.
    const WHOLE_RESULT_TOOLS: &'static [&'static str] =
        &["get_client_scenario", "apply_scenario_trades", "find_ladder_risers"];

    fn truncate_tool_result(tool_name: &str, result: &serde_json::Value) -> String {
        if Self::WHOLE_RESULT_TOOLS.contains(&tool_name) {
            return serde_json::to_string(result).unwrap_or_else(|_| {
                r#"{"error": true, "message": "Failed to serialize tool result"}"#.to_string()
            });
        }
        // If it's an array, limit items first
        let truncated = if let Some(arr) = result.as_array() {
            if arr.len() > Self::MAX_ARRAY_ITEMS {
                let subset: Vec<&serde_json::Value> = arr.iter().take(Self::MAX_ARRAY_ITEMS).collect();
                let note = format!(
                    "Showing {} of {} results. Ask the user if they want more detail on specific items.",
                    Self::MAX_ARRAY_ITEMS, arr.len()
                );
                serde_json::json!({
                    "results": subset,
                    "total_count": arr.len(),
                    "note": note
                })
            } else {
                result.clone()
            }
        } else {
            result.clone()
        };

        let serialized = serde_json::to_string(&truncated).unwrap_or_else(|_| {
            r#"{"error": true, "message": "Failed to serialize tool result"}"#.to_string()
        });

        if serialized.len() > Self::MAX_RESULT_BYTES {
            // Byte-level fallback — ensure valid UTF-8 boundary
            let cut = &serialized[..Self::MAX_RESULT_BYTES];
            let safe_end = cut.rfind(|c: char| c.is_ascii()).unwrap_or(Self::MAX_RESULT_BYTES);
            format!(
                "{}... [truncated from {} bytes]",
                &serialized[..safe_end],
                serialized.len()
            )
        } else {
            serialized
        }
    }

    /// Extract the final text response from the conversation
    fn extract_final_text(conversation: &[Message]) -> String {
        // Walk backwards to find the last assistant message
        for msg in conversation.iter().rev() {
            if msg.role == "assistant" {
                match &msg.content {
                    MessageContent::Text(text) => return text.clone(),
                    MessageContent::Blocks(blocks) => {
                        let text_parts: Vec<&str> = blocks
                            .iter()
                            .filter_map(|b| {
                                if let ContentBlock::Text { text } = b {
                                    Some(text.as_str())
                                } else {
                                    None
                                }
                            })
                            .collect();
                        if !text_parts.is_empty() {
                            return text_parts.join("\n");
                        }
                    }
                }
            }
        }
        "I was unable to generate a response. Please try again.".to_string()
    }

    /// Generate a brief summary of a tool result for the frontend
    fn summarize_tool_result(tool_name: &str, result: &serde_json::Value) -> String {
        match tool_name {
            "get_stock_quote" => {
                if let Some(arr) = result.as_array() {
                    let symbols: Vec<&str> = arr
                        .iter()
                        .filter_map(|q| q["symbol"].as_str())
                        .collect();
                    format!("Fetched quotes for {}", symbols.join(", "))
                } else {
                    "Fetched stock quote".to_string()
                }
            }
            "get_company_profile" => {
                if let Some(name) = result.get("company_name").and_then(|v| v.as_str()) {
                    format!("Retrieved profile for {}", name)
                } else {
                    "Retrieved company profile".to_string()
                }
            }
            "get_stock_news" => {
                if let Some(arr) = result.as_array() {
                    format!("Retrieved {} news articles", arr.len())
                } else {
                    "Retrieved news articles".to_string()
                }
            }
            "screen_stocks" => {
                if let Some(arr) = result.as_array() {
                    format!("Screener returned {} stocks", arr.len())
                } else {
                    "Ran stock screener".to_string()
                }
            }
            "get_financial_statements" => {
                if let Some(arr) = result.as_array() {
                    format!("Retrieved {} periods of financial data", arr.len())
                } else {
                    "Retrieved financial statements".to_string()
                }
            }
            "get_economic_data" => {
                if let Some(arr) = result.as_array() {
                    format!("Retrieved {} data points", arr.len())
                } else {
                    "Retrieved economic data".to_string()
                }
            }
            "get_congressional_trades" => {
                if let Some(arr) = result.as_array() {
                    format!("Retrieved {} congressional trades", arr.len())
                } else {
                    "Retrieved congressional trades".to_string()
                }
            }
            "get_earnings_transcript" => {
                if let Some(arr) = result.as_array() {
                    format!("Retrieved {} earnings transcript(s)", arr.len())
                } else {
                    "Retrieved earnings transcript".to_string()
                }
            }
            "get_insider_trading" => {
                if let Some(arr) = result.as_array() {
                    format!("Retrieved {} insider trades", arr.len())
                } else {
                    "Retrieved insider trading data".to_string()
                }
            }
            "get_market_calendar" => {
                if let Some(arr) = result.as_array() {
                    format!("Retrieved {} calendar events", arr.len())
                } else {
                    "Retrieved market calendar".to_string()
                }
            }
            "get_etf_data" => {
                if let Some(arr) = result.as_array() {
                    format!("Retrieved ETF data ({} items)", arr.len())
                } else {
                    "Retrieved ETF data".to_string()
                }
            }
            "get_market_overview" => {
                if let Some(arr) = result.as_array() {
                    format!("Retrieved {} market data points", arr.len())
                } else {
                    "Retrieved market overview".to_string()
                }
            }
            "get_index_constituents" => {
                if let Some(arr) = result.as_array() {
                    format!("Retrieved {} index constituents", arr.len())
                } else {
                    "Retrieved index constituents".to_string()
                }
            }
            "get_broker_account" => {
                if let Some(true) = result.get("connected").and_then(|v| v.as_bool()) {
                    let broker = result.get("broker_name").and_then(|v| v.as_str()).unwrap_or("Unknown");
                    let mode = result.get("mode").and_then(|v| v.as_str()).unwrap_or("live");
                    format!("Retrieved {} account info ({})", broker, mode)
                } else {
                    "No broker connected".to_string()
                }
            }
            "get_my_portfolio" => {
                let pos = result.get("position_count").and_then(|v| v.as_i64()).unwrap_or(0);
                let hold = result.get("holding_count").and_then(|v| v.as_i64()).unwrap_or(0);
                format!("Retrieved your portfolio ({} positions, {} holdings)", pos, hold)
            }
            "list_clients" => {
                let count = result.get("count").and_then(|v| v.as_i64()).unwrap_or(0);
                format!("Retrieved {} client(s)", count)
            }
            "get_client_portfolio" => {
                if let Some(name) = result.get("client").and_then(|c| c["name"].as_str()) {
                    let count = result.get("position_count").and_then(|v| v.as_i64()).unwrap_or(0);
                    format!("Retrieved {}'s portfolio ({} positions)", name, count)
                } else {
                    "Retrieved client portfolio".to_string()
                }
            }
            "get_client_scenario" => {
                if let Some(name) = result.get("scenario").and_then(|s| s["name"].as_str()) {
                    let count = result.get("position_count").and_then(|v| v.as_i64()).unwrap_or(0);
                    let dormant = result.get("ride_summary").and_then(|r| r["dormant"].as_i64()).unwrap_or(0);
                    format!("Retrieved scenario \"{}\" ({} positions, {} Dormant)", name, count, dormant)
                } else {
                    "Retrieved scenario".to_string()
                }
            }
            "apply_scenario_trades" => {
                let count = result.get("trades_applied").and_then(|v| v.as_i64()).unwrap_or(0);
                let skipped: Vec<&str> = result
                    .get("skipped_trades")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|t| t["symbol"].as_str()).collect())
                    .unwrap_or_default();
                if skipped.is_empty() {
                    format!("Applied {} trade(s) to scenario", count)
                } else {
                    format!(
                        "Applied {} trade(s) to scenario; skipped {} ({})",
                        count,
                        skipped.len(),
                        skipped.join(", ")
                    )
                }
            }
            "get_price_history" => {
                let sym = result.get("symbol").and_then(|v| v.as_str()).unwrap_or("?");
                let n = result.get("bars_total").and_then(|v| v.as_u64()).unwrap_or(0);
                format!("Fetched {} daily bars for {}", n, sym)
            }
            "get_analyst_targets" => {
                let sym = result.get("symbol").and_then(|v| v.as_str()).unwrap_or("?");
                match result.get("consensus").and_then(|v| v.as_f64()) {
                    Some(c) => format!("Fetched analyst targets for {}: consensus {:.2}", sym, c),
                    None => format!("Fetched analyst targets for {}: consensus unavailable", sym),
                }
            }
            "find_ladder_risers" => {
                let checked = result["funnel"]["checked"].as_u64().unwrap_or(0);
                let qualified = result["funnel"]["qualified"].as_u64().unwrap_or(0);
                match result["reused_search_from_minutes_ago"].as_u64() {
                    Some(m) => format!(
                        "Ladder search: {} of {} stocks qualify (search from {} min ago)",
                        qualified, checked, m
                    ),
                    None => format!("Ladder search: {} of {} stocks qualify", qualified, checked),
                }
            }
            _ => "Tool executed".to_string(),
        }
    }
}

#[cfg(test)]
mod prompt_tests {
    #[test]
    fn system_prompt_carries_the_ladder() {
        let prompt = CopilotService::build_system_prompt();
        // The ladder section, and the exception in the highest-priority section
        // that keeps the evidence-base lecture away from it.
        assert!(prompt.contains("## The Ladder (the user's strategy)"));
        assert!(prompt.contains("THE USER'S LADDER: the user has chosen a strategy"));
        assert!(prompt.contains("never argue against the strategy"));
        let ladder = prompt.split("## The Ladder (the user's strategy)").nth(1).unwrap();
        assert!(ladder.contains("call get_my_portfolio, then find_ladder_risers with budget = available_cash"));
        assert!(ladder.contains("Never pick names from memory"));
        assert!(ladder.contains("exactly one short risk line"));
        // Placeholders, not sample numbers: the model copied a sample stop once.
        assert!(ladder.contains("\"If <symbol> drops to its <stop_price> stop, you lose about <loss_at_stop>.\""));
        assert!(!ladder.contains("$425.82"));
        assert!(ladder.contains("never reorder, demote or set aside a pick"));
        assert!(ladder.contains("never suggest selling earlier"));
        assert!(ladder.contains("\"takeProfit\" = its sell_at"));
        // The sell point rides on the buy, like the stop.
        assert!(prompt.contains("\"takeProfit\" goes with \"stopLoss\""));
        assert!(prompt.contains("24. **find_ladder_risers**"));
    }

    #[test]
    fn the_ladder_tool_is_offered_and_never_cut_short() {
        let tools = crate::providers::anthropic::build_tool_definitions();
        let ladder = tools.iter().find(|t| t.name == "find_ladder_risers").expect("ladder tool");
        assert!(ladder.input_schema["properties"]["budget"].is_object());
        // Eight picks run past the 4,000-byte cut; the tool's result goes whole.
        let big = serde_json::json!({ "picks": vec!["x".repeat(100); 80] });
        assert_eq!(CopilotService::truncate_tool_result("find_ladder_risers", &big), big.to_string());
    }

    #[test]
    fn system_prompt_carries_the_client_swap_rules() {
        let prompt = CopilotService::build_system_prompt();
        assert!(prompt.contains("## Client Scenario Rides"));
        assert!(prompt.contains("at least 10 percentage points higher"));
        assert!(prompt.contains("`targets_last_90d` of 3 or more"));
        assert!(prompt.contains("Call apply_scenario_trades only after the user asks"));
        assert!(prompt.contains("Never call apply_scenario_trades on a baseline scenario"));
    }

    #[test]
    fn chat_never_applies_trades_to_a_baseline() {
        let err = CopilotService::refuse_baseline_apply(true).unwrap_err().to_string();
        assert!(err.contains("baseline"));
        assert!(err.contains("Review Recommendations"));
        assert!(CopilotService::refuse_baseline_apply(false).is_ok());
    }

    #[test]
    fn scenario_summary_reports_the_dormant_count() {
        let result = serde_json::json!({
            "scenario": { "name": "Baseline" },
            "position_count": 20,
            "ride_summary": { "dormant": 3, "unknown": 1 },
        });
        assert_eq!(
            CopilotService::summarize_tool_result("get_client_scenario", &result),
            "Retrieved scenario \"Baseline\" (20 positions, 3 Dormant)"
        );
    }

    use super::*;

    /// A 46-position scenario with ride blocks, shaped like the real tool output.
    fn large_scenario() -> serde_json::Value {
        let positions: Vec<serde_json::Value> = (0..46)
            .map(|i| serde_json::json!({
                "symbol": format!("SYM{i:02}"), "exchange": "NASDAQ", "quantity": 25.0,
                "avg_price": 276.334, "side": "long", "current_price": 348.51,
                "market_value": 8712.75, "cost_basis": 6908.35, "unrealized_pnl": 1804.4,
                "pnl_pct": 26.12, "day_change_pct": 0.42, "company_name": "Example Holdings Inc.",
                "notes": null,
                "ride": { "status": "Dormant", "net_move_30d_pct": 0.7, "consensus_target": 341.94,
                          "upside_pct": -1.9, "targets_last_90d": 17, "target_source": "fmp" },
            }))
            .collect();
        serde_json::json!({
            "scenario": { "id": 27, "name": "Current Portfolio — 401(k)", "account_type": "401k" },
            "positions": positions,
            "position_count": 46,
            "ride_summary": { "dormant": 3, "unknown": 0 },
            "summary": { "total_market_value": 170000.0, "total_cost_basis": 163757.64 },
        })
    }

    #[test]
    fn tax_advantaged_accounts_get_no_tax_loss_talk() {
        let prompt = CopilotService::build_system_prompt();
        assert!(prompt.contains("In a tax-advantaged account"));
        assert!(prompt.contains("Never mention tax-loss harvesting, harvesting tax lots"));
    }

    #[test]
    fn scenario_trades_go_in_the_actions_block() {
        let prompt = CopilotService::build_system_prompt();
        assert!(prompt.contains("Put every scenario trade you propose"));
        assert!(prompt.contains("Review Recommendations button that applies the trades to the sandbox scenario only"));
        assert!(!prompt.contains("only after the user asks to apply a swap"));
    }

    #[test]
    fn client_scenario_never_sees_own_cash() {
        let section = CopilotService::budget_section(CopilotContext::ClientScenario, Some(183.03))
            .expect("client scenarios get a budget note");
        assert!(!section.contains("183.03"));
        assert!(section.contains("The user's own broker cash does not apply"));
        assert!(section.contains("proceeds of the sells you propose"));
        assert!(section.contains("scenario's `cash`"));
    }

    #[test]
    fn own_account_keeps_the_cash_budget() {
        let section = CopilotService::budget_section(CopilotContext::OwnAccount, Some(183.03)).unwrap();
        assert!(section.contains("$183.03 in available cash"));
        assert_eq!(CopilotService::budget_section(CopilotContext::OwnAccount, None), None);
        assert_eq!(CopilotService::budget_section(CopilotContext::OwnAccount, Some(0.0)), None);
    }

    #[test]
    fn context_param_is_strict() {
        assert_eq!(CopilotContext::from_param(None).unwrap(), CopilotContext::OwnAccount);
        assert_eq!(
            CopilotContext::from_param(Some("client_scenario")).unwrap(),
            CopilotContext::ClientScenario
        );
        assert!(CopilotContext::from_param(Some("client")).is_err());
    }

    #[test]
    fn client_scenario_reaches_claude_whole() {
        let result = large_scenario();
        let sent = CopilotService::truncate_tool_result("get_client_scenario", &result);
        assert!(!sent.contains("[truncated"), "scenario was cut");
        let parsed: serde_json::Value = serde_json::from_str(&sent).expect("valid JSON");
        assert_eq!(parsed, result);
    }

    #[test]
    fn other_tools_keep_the_size_cap() {
        let sent = CopilotService::truncate_tool_result("get_quote", &large_scenario());
        assert!(sent.contains("[truncated from"));
    }

    #[test]
    fn system_prompt_allows_analyst_targets() {
        let p = CopilotService::build_system_prompt();
        assert!(!p.contains("Replace price-target language"));
        assert!(!p.contains("No single price target stated as an expectation"));
        assert!(p.contains("name the source (consensus of N analysts, or the firm)"));
        assert!(p.contains("Present the distribution of outcomes. Treating variance"));
        assert!(!p.contains("not a target"));
    }
}

#[cfg(test)]
mod apply_scenario_trades_tests {
    use super::*;

    #[tokio::test]
    async fn a_refused_trade_is_skipped_and_the_rest_still_apply() {
        let state = crate::state::testing::object();
        let client = state
            .sqlite
            .add_client("Test", None, None, None, None, Some("401k"), None)
            .unwrap();
        let scenario = state
            .sqlite
            .create_client_scenario(client.id.unwrap(), "Copy", None, false)
            .unwrap();
        let sid = scenario.id.unwrap();
        state.sqlite.add_scenario_position(sid, "AABB", "GENERIC", 723.0, 0.01, "long", None).unwrap();

        let input = serde_json::json!({
            "scenario_id": sid,
            "trades": [
                { "symbol": "AABB", "side": "sell", "quantity": 723, "price": 0.0094 },
                { "symbol": "AABB", "side": "sell", "quantity": 723, "price": 0.0094 },
                { "symbol": "VOO", "side": "buy", "quantity": 2, "price": 673.01 }
            ]
        });
        // The stock rule is decided before the batch (network); none removed here.
        let trades = input["trades"].as_array().unwrap();
        let result =
            CopilotService::apply_scenario_trade_batch(trades, sid, &state, &Default::default()).unwrap();

        assert_eq!(result["trades_applied"], 2);
        assert_eq!(result["trades_skipped"], 1);
        let reason = result["skipped_trades"][0]["reason"].as_str().unwrap();
        assert!(reason.contains("can't hold short positions"), "{reason}");
        let positions = state.sqlite.get_scenario_positions(sid).unwrap();
        assert!(positions.iter().all(|p| p.side == "long"), "no shorts in a 401(k)");
        assert!(positions.iter().any(|p| p.symbol == "VOO" && p.quantity == 2.0), "the buy after the refusal applied");

        let summary = CopilotService::summarize_tool_result("apply_scenario_trades", &result);
        assert_eq!(summary, "Applied 2 trade(s) to scenario; skipped 1 (AABB)");
    }

    #[test]
    fn the_stock_rule_covers_only_buys_of_symbols_not_held() {
        let pos = |symbol: &str, qty: f64, side: &str| ScenarioPosition {
            id: None,
            scenario_id: 1,
            symbol: symbol.to_string(),
            exchange: "GENERIC".to_string(),
            quantity: qty,
            avg_price: 1.0,
            side: side.to_string(),
            notes: None,
            created_at: None,
            updated_at: None,
        };
        let trades = vec![
            serde_json::json!({ "symbol": "schd", "side": "buy" }),
            serde_json::json!({ "symbol": "F", "side": "BUY" }),
            serde_json::json!({ "symbol": "XYZ", "side": "buy" }),
            serde_json::json!({ "symbol": "XYZ", "side": "buy" }),
            serde_json::json!({ "symbol": "KO", "side": "sell" }),
            serde_json::json!({ "symbol": "TSLA", "side": "buy" }),
        ];
        let held = [pos("SCHD", 10.0, "long"), pos("F", 0.0, "long"), pos("TSLA", 5.0, "short")];
        assert_eq!(CopilotService::unheld_buys(&trades, &held), vec!["F", "XYZ", "TSLA"]);
    }

    #[tokio::test]
    async fn a_buy_the_stock_rule_removes_is_skipped_with_its_reason() {
        let state = crate::state::testing::object();
        let client = state
            .sqlite
            .add_client("Test", None, None, None, None, Some("401k"), None)
            .unwrap();
        let sid = state
            .sqlite
            .create_client_scenario(client.id.unwrap(), "Copy", None, false)
            .unwrap()
            .id
            .unwrap();
        let trades = vec![
            serde_json::json!({ "symbol": "F", "side": "buy", "quantity": 10, "price": 11.79 }),
            serde_json::json!({ "symbol": "VOO", "side": "buy", "quantity": 1, "price": 673.01 }),
        ];
        let ruled_out = std::collections::HashMap::from([(
            "F".to_string(),
            "$11.79 a share, 200-day average $13.15".to_string(),
        )]);

        let result = CopilotService::apply_scenario_trade_batch(&trades, sid, &state, &ruled_out).unwrap();

        assert_eq!(result["trades_applied"], 1);
        assert_eq!(
            result["skipped_trades"][0]["reason"],
            "Removed by the user's stock rule: $11.79 a share, 200-day average $13.15"
        );
        let positions = state.sqlite.get_scenario_positions(sid).unwrap();
        assert!(positions.iter().all(|p| p.symbol != "F"));
        assert!(positions.iter().any(|p| p.symbol == "VOO"));
    }

    #[test]
    fn its_result_reaches_claude_whole() {
        let big = serde_json::json!({ "skipped_trades": [], "pad": "x".repeat(10_000) });
        let sent = CopilotService::truncate_tool_result("apply_scenario_trades", &big);
        assert!(!sent.contains("[truncated"));
    }
}

/// The chat's real loop on the ladder question, with the real model and the
/// real ladder search; only get_my_portfolio is a stand-in ($633 cash, no
/// positions). Costs one chat's worth of Anthropic usage and ~250 FMP calls:
/// `cargo test --lib live_ladder_chat -- --ignored --nocapture`
#[cfg(test)]
mod live_ladder_chat {
    use super::*;
    use crate::providers::anthropic::{AnthropicClient, ContentBlock, Message, MessageContent, ResponseContentBlock};

    fn app_key(provider: &str) -> String {
        let dir = std::path::PathBuf::from(std::env::var("HOME").unwrap())
            .join("Library/Application Support/com.openalgo.desktop");
        let security = crate::security::SecurityManager::new(dir.clone()).unwrap();
        let conn = rusqlite::Connection::open_with_flags(
            dir.join("openalgo.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let (e, n): (String, String) = conn
            .query_row(
                "SELECT api_key_encrypted, api_key_nonce FROM provider_api_keys WHERE provider = ?1",
                [provider],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        security.decrypt(&e, &n).unwrap()
    }

    #[tokio::test]
    #[ignore]
    async fn live_ladder_chat() {
        let http = reqwest::Client::new();
        let anthropic_key = app_key("anthropic");
        let fmp = FmpClient::new(http.clone(), app_key("fmp"));
        let client = AnthropicClient::new(http);
        let tools = build_tool_definitions();
        let system = format!(
            "{}\n\n{}",
            CopilotService::build_system_prompt(),
            CopilotService::budget_section(CopilotContext::OwnAccount, Some(633.0)).unwrap_or_default()
        );
        let question = "similar to nvidia, what are some stocks that are currently recovering that we can take a short ride up with?  In full transparency, my statagy is going to be, \u{201c}the ladder\u{201d} made it up, I want to climb each stocks ladder, sell when ive made a few hundred, and then sell and get another riser.  Im not going to create more capital just letting the market run.";
        let mut conversation = vec![Message { role: "user".into(), content: MessageContent::Text(question.into()) }];
        let mut called = Vec::new();

        for _ in 0..8 {
            let response = client
                .send_message(&anthropic_key, conversation.clone(), Some(&system), Some(tools.clone()))
                .await
                .unwrap();
            let blocks: Vec<ContentBlock> = response
                .content
                .iter()
                .map(|b| match b {
                    ResponseContentBlock::Text { text } => ContentBlock::Text { text: text.clone() },
                    ResponseContentBlock::ToolUse { id, name, input } => {
                        ContentBlock::ToolUse { id: id.clone(), name: name.clone(), input: input.clone() }
                    }
                })
                .collect();
            conversation.push(Message { role: "assistant".into(), content: MessageContent::Blocks(blocks.clone()) });
            if response.stop_reason.as_deref() != Some("tool_use") {
                break;
            }
            let mut results = Vec::new();
            for b in &blocks {
                if let ContentBlock::ToolUse { id, name, input } = b {
                    println!("TOOL {} {}", name, input);
                    called.push(name.clone());
                    let result = match name.as_str() {
                        "find_ladder_risers" => crate::services::ladder::find_risers(&fmp, input["budget"].as_f64())
                            .await
                            .unwrap(),
                        "get_my_portfolio" => serde_json::json!({
                            "available_cash": 633.0, "positions": [], "holdings": [], "open_orders": [],
                            "position_count": 0, "holding_count": 0
                        }),
                        _ => serde_json::json!({ "error": true, "message": "not available in this test" }),
                    };
                    results.push(ContentBlock::ToolResult {
                        tool_use_id: id.clone(),
                        content: CopilotService::truncate_tool_result(name, &result),
                        is_error: None,
                    });
                }
            }
            conversation.push(Message { role: "user".into(), content: MessageContent::Blocks(results) });
        }

        let last = conversation.last().unwrap();
        let text = match &last.content {
            MessageContent::Blocks(blocks) => blocks
                .iter()
                .filter_map(|b| if let ContentBlock::Text { text } = b { Some(text.as_str()) } else { None })
                .collect::<Vec<_>>()
                .join("\n"),
            MessageContent::Text(t) => t.clone(),
        };
        println!("\n===== ANSWER =====\n{}", text);
        assert!(called.contains(&"find_ladder_risers".to_string()));
        assert!(text.contains("ACTIONS_JSON"));
        assert!(text.contains("\"takeProfit\""));
        assert!(!text.contains("80\u{2013}95%") && !text.contains("80-95%"));
    }
}
