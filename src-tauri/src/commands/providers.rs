//! Provider API key management and data fetching commands

use crate::error::AppError;
use crate::providers::fmp::FmpClient;
use crate::providers::fred::FredClient;
use crate::providers::yahoo::YahooClient;
use crate::services::equibles_service::Equibles;
use crate::services::market_data::{self, Chamber};
use crate::services::fmp_first::{self, Statement, Valuation};
use crate::providers::types::*;
use crate::state::AppState;
use tauri::State;

/// Save a provider API key (encrypted)
#[tauri::command]
pub async fn save_provider_api_key(
    state: State<'_, AppState>,
    provider: String,
    api_key: String,
) -> Result<(), AppError> {
    state.sqlite.save_provider_key(&provider, &api_key, &state.security)?;
    Ok(())
}

/// Delete a provider API key
#[tauri::command]
pub async fn delete_provider_api_key(
    state: State<'_, AppState>,
    provider: String,
) -> Result<bool, AppError> {
    state.sqlite.delete_provider_key(&provider)
}

/// Get list of configured provider names
#[tauri::command]
pub async fn get_configured_providers(
    state: State<'_, AppState>,
) -> Result<Vec<String>, AppError> {
    state.sqlite.get_configured_provider_names()
}

/// Today's Equibles usage for the Data Providers page
#[derive(Debug, serde::Serialize)]
pub struct EquiblesUsage {
    /// An Equibles key is saved.
    pub configured: bool,
    /// The UTC day Equibles counts by (`YYYY-MM-DD`).
    pub day: String,
    /// Requests the app sent today that Equibles counted.
    pub requests: i64,
    /// What Equibles last said was left today (it counts requests made
    /// elsewhere with the same account too, such as its MCP server).
    pub remaining: Option<i64>,
    pub daily_limit: Option<i64>,
    /// When the count resets (RFC 3339 UTC).
    pub reset_at: Option<String>,
    /// Equibles said today's requests are used up; FMP answers until the reset.
    pub exhausted: bool,
    /// Lookups FMP answered because Equibles could not.
    pub fallbacks: i64,
    /// Lookups answered from the app's cache at no cost.
    pub cache_hits: i64,
}

#[tauri::command]
pub async fn get_equibles_usage(state: State<'_, AppState>) -> Result<EquiblesUsage, AppError> {
    use crate::services::equibles_service::{usage_today, PROVIDER};
    let configured = state.sqlite.get_provider_key(PROVIDER, &state.security)?.is_some();
    let u = usage_today(&state.sqlite, state.clock.as_ref())?;
    Ok(EquiblesUsage {
        configured,
        day: u.day,
        requests: u.requests,
        remaining: u.remaining,
        daily_limit: u.daily_limit,
        reset_at: u.reset_at,
        exhausted: u.exhausted,
        fallbacks: u.fallbacks,
        cache_hits: u.cache_hits,
    })
}

/// Equibles facts about one symbol for the Fundamentals AI analysis prompt.
#[derive(Debug, serde::Serialize)]
pub struct EquiblesContext {
    /// Short interest, insider sentiment, the last earnings call's brief and
    /// buybacks, one sentence each.
    pub lines: Vec<String>,
    /// The oldest fetch behind the lines (RFC 3339 UTC).
    pub fetched_at: Option<String>,
}

/// `None` without an Equibles key or when Equibles has nothing for the symbol.
/// Up to four Equibles requests the first time, none while cached.
#[tauri::command]
pub async fn get_equibles_context(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<Option<EquiblesContext>, AppError> {
    use crate::services::equibles_context::{symbol_facts, Fetch};
    let Some(equibles) = Equibles::from_state(&state)? else {
        return Ok(None);
    };
    let facts = symbol_facts(&equibles, &symbol, true, Fetch::Network).await;
    Ok((!facts.lines.is_empty()).then_some(EquiblesContext { lines: facts.lines, fetched_at: facts.fetched_at }))
}

/// Check if a specific provider has an API key configured
#[tauri::command]
pub async fn get_provider_key_status(
    state: State<'_, AppState>,
    provider: String,
) -> Result<bool, AppError> {
    let key = state.sqlite.get_provider_key(&provider, &state.security)?;
    Ok(key.is_some())
}

/// Get generic mode status
#[tauri::command]
pub async fn get_generic_mode(
    state: State<'_, AppState>,
) -> Result<bool, AppError> {
    state.sqlite.get_generic_mode()
}

/// Set generic mode
#[tauri::command]
pub async fn set_generic_mode(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<(), AppError> {
    state.sqlite.set_generic_mode(enabled)
}

// ========== Yahoo Finance (no API key needed) ==========

/// Get real-time quotes from Yahoo Finance
#[tauri::command]
pub async fn get_generic_quote(
    state: State<'_, AppState>,
    symbols: Vec<String>,
) -> Result<Vec<GenericQuote>, AppError> {
    let client = YahooClient::new((*state.http_client).clone());
    let symbol_refs: Vec<&str> = symbols.iter().map(|s| s.as_str()).collect();
    Ok(client.get_quotes(&symbol_refs).await?)
}

/// Search symbols via Yahoo Finance
#[tauri::command]
pub async fn search_global_symbols(
    state: State<'_, AppState>,
    query: String,
    limit: Option<i32>,
) -> Result<Vec<SymbolSearchResult>, AppError> {
    let client = YahooClient::new((*state.http_client).clone());
    Ok(client.search_symbols(&query, limit.unwrap_or(10)).await?)
}

/// Get historical OHLCV data from Yahoo Finance
#[tauri::command]
pub async fn get_yahoo_historical(
    state: State<'_, AppState>,
    symbol: String,
    interval: String,
    range: String,
) -> Result<Vec<(String, f64, f64, f64, f64, i64)>, AppError> {
    let client = YahooClient::new((*state.http_client).clone());
    Ok(client.get_historical(&symbol, &interval, &range).await?)
}

/// Jason's stock rule for buys the AI suggested: one verdict per symbol
/// (micro caps, and $50-or-less names whose 200-day average is under $100,
/// are not allowed). See `services::stock_rule`.
#[tauri::command]
pub async fn check_stock_rule(
    state: State<'_, AppState>,
    symbols: Vec<String>,
) -> Result<Vec<crate::services::stock_rule::StockRuleVerdict>, AppError> {
    let yahoo = YahooClient::new((*state.http_client).clone());
    let (_, fmp) = equibles_and_fmp(&state)?;
    let mut unique: Vec<String> = Vec::new();
    for s in symbols {
        let s = s.trim().to_uppercase();
        if !s.is_empty() && !unique.contains(&s) {
            unique.push(s);
        }
    }
    Ok(crate::services::stock_rule::check(&yahoo, fmp.as_ref(), &unique).await)
}

/// The Dashboard Ladder Watch card's suggestion for one stock (decided
/// 2026-12-04): a stop by the ladder's rule and the old high as the sell, set
/// from the broker's latest trade (the last close when that can't be read).
/// `budget` sizes a ladder buy for a stock not owned. See
/// `services::ladder::suggest`.
#[tauri::command]
pub async fn get_ladder_suggestion(
    state: State<'_, AppState>,
    symbol: String,
    budget: Option<f64>,
) -> Result<crate::services::ladder::Suggestion, AppError> {
    let symbol = symbol.trim().to_uppercase();
    // The broker's symbol list, matched exactly: the same list orders resolve against.
    let exchange = state
        .symbol_cache
        .iter()
        .find(|e| e.value().symbol.eq_ignore_ascii_case(&symbol))
        .map(|e| e.value().exchange.clone());
    let trade = latest_trade(&state, &symbol, exchange.as_deref()).await;
    let fmp = get_fmp_client(&state).await?;
    let mut suggestion =
        crate::services::ladder::suggest(&fmp, &symbol, trade.as_ref().map(|t| t.0), budget).await?;
    suggestion.exchange = exchange;
    if suggestion.price_is_live {
        suggestion.price_at = trade.map(|t| t.1).filter(|at| !at.is_empty());
    }
    Ok(suggestion)
}

/// The broker's latest trade for one stock (price, time); None when signed
/// out, the quote fails, or there's no trade.
async fn latest_trade(state: &State<'_, AppState>, symbol: &str, exchange: Option<&str>) -> Option<(f64, String)> {
    let session = state.get_broker_session()?;
    let broker = state.brokers.get(&session.broker_id)?;
    let request = vec![crate::brokers::types::QuoteSymbol {
        exchange: exchange.unwrap_or_default().to_string(),
        symbol: symbol.to_string(),
    }];
    let quotes = broker.get_quote(&session.auth_token, request).await.ok()?;
    quotes
        .into_iter()
        .find(|q| q.symbol.eq_ignore_ascii_case(symbol) && q.ltp > 0.0)
        .map(|q| (q.ltp, q.timestamp))
}

// ========== FMP (requires API key) ==========

/// Helper to get FMP client with API key
async fn get_fmp_client(state: &State<'_, AppState>) -> Result<FmpClient, AppError> {
    let api_key = state
        .sqlite
        .get_provider_key("fmp", &state.security)?
        .ok_or_else(|| AppError::Provider("FMP API key not configured".to_string()))?;
    Ok(FmpClient::new((*state.http_client).clone(), api_key))
}

/// Equibles and FMP, each only when its key is saved, for data read
/// Equibles first with FMP as its backup (`services::market_data`).
fn equibles_and_fmp(state: &State<'_, AppState>) -> Result<(Option<Equibles>, Option<FmpClient>), AppError> {
    let equibles = Equibles::from_state(state)?;
    let fmp = state
        .sqlite
        .get_provider_key("fmp", &state.security)?
        .filter(|k| !k.trim().is_empty())
        .map(|k| FmpClient::new((*state.http_client).clone(), k));
    Ok((equibles, fmp))
}

/// Both providers for data read FMP first with Equibles as its backup
/// (`services::fmp_first`). With neither key saved, the error is the one
/// these commands always gave.
fn any_fundamentals_source(state: &State<'_, AppState>) -> Result<(Option<Equibles>, Option<FmpClient>), AppError> {
    let (equibles, fmp) = equibles_and_fmp(state)?;
    if equibles.is_none() && fmp.is_none() {
        return Err(AppError::Provider("FMP API key not configured".to_string()));
    }
    Ok((equibles, fmp))
}

/// Get company profile from FMP
#[tauri::command]
pub async fn get_company_profile(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<Option<CompanyProfile>, AppError> {
    let (equibles, fmp) = any_fundamentals_source(&state)?;
    Ok(fmp_first::company_profile(equibles.as_ref(), fmp.as_ref(), &symbol).await?.data)
}

/// Get income statements from FMP
#[tauri::command]
pub async fn get_income_statement(
    state: State<'_, AppState>,
    symbol: String,
    period: String,
    limit: Option<i32>,
) -> Result<Vec<serde_json::Value>, AppError> {
    let (equibles, fmp) = any_fundamentals_source(&state)?;
    let rows = fmp_first::statements(equibles.as_ref(), fmp.as_ref(), Statement::Income, &symbol, &period, limit.unwrap_or(4)).await?;
    Ok(rows.data)
}

/// Get balance sheets from FMP
#[tauri::command]
pub async fn get_balance_sheet(
    state: State<'_, AppState>,
    symbol: String,
    period: String,
    limit: Option<i32>,
) -> Result<Vec<serde_json::Value>, AppError> {
    let (equibles, fmp) = any_fundamentals_source(&state)?;
    let rows = fmp_first::statements(equibles.as_ref(), fmp.as_ref(), Statement::Balance, &symbol, &period, limit.unwrap_or(4)).await?;
    Ok(rows.data)
}

/// Get cash flow statements from FMP
#[tauri::command]
pub async fn get_cash_flow(
    state: State<'_, AppState>,
    symbol: String,
    period: String,
    limit: Option<i32>,
) -> Result<Vec<serde_json::Value>, AppError> {
    let (equibles, fmp) = any_fundamentals_source(&state)?;
    let rows = fmp_first::statements(equibles.as_ref(), fmp.as_ref(), Statement::CashFlow, &symbol, &period, limit.unwrap_or(4)).await?;
    Ok(rows.data)
}

/// Get key financial metrics from FMP
#[tauri::command]
pub async fn get_key_metrics(
    state: State<'_, AppState>,
    symbol: String,
    period: String,
    limit: Option<i32>,
) -> Result<Vec<serde_json::Value>, AppError> {
    let (equibles, fmp) = any_fundamentals_source(&state)?;
    let rows = fmp_first::valuation(equibles.as_ref(), fmp.as_ref(), Valuation::KeyMetrics, &symbol, &period, limit.unwrap_or(4)).await?;
    Ok(rows.data)
}

/// Get financial ratios from FMP (P/E, P/B, margins, dividend yield, etc. —
/// FMP's stable API serves these from /ratios, not /key-metrics)
#[tauri::command]
pub async fn get_ratios(
    state: State<'_, AppState>,
    symbol: String,
    period: String,
    limit: Option<i32>,
) -> Result<Vec<serde_json::Value>, AppError> {
    let (equibles, fmp) = any_fundamentals_source(&state)?;
    let rows = fmp_first::valuation(equibles.as_ref(), fmp.as_ref(), Valuation::Ratios, &symbol, &period, limit.unwrap_or(4)).await?;
    Ok(rows.data)
}

/// Get stock news from FMP
#[tauri::command]
pub async fn get_stock_news(
    state: State<'_, AppState>,
    symbols: Option<String>,
    limit: Option<i32>,
) -> Result<Vec<NewsArticle>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_stock_news(symbols.as_deref(), limit.unwrap_or(20)).await?)
}

/// Get analyst estimates from FMP
#[tauri::command]
pub async fn get_analyst_estimates(
    state: State<'_, AppState>,
    symbol: String,
    limit: Option<i32>,
) -> Result<Vec<AnalystEstimate>, AppError> {
    let (equibles, fmp) = any_fundamentals_source(&state)?;
    Ok(fmp_first::analyst_estimates(equibles.as_ref(), fmp.as_ref(), &symbol, limit.unwrap_or(4)).await?.data)
}

/// Get price targets from FMP
#[tauri::command]
pub async fn get_price_targets(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<Vec<PriceTarget>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_price_targets(&symbol).await?)
}

/// Get economic calendar from FMP
#[tauri::command]
pub async fn get_economic_calendar(
    state: State<'_, AppState>,
    from_date: String,
    to_date: String,
) -> Result<Vec<EconomicEvent>, AppError> {
    let (equibles, fmp) = any_fundamentals_source(&state)?;
    Ok(fmp_first::economic_calendar(equibles.as_ref(), fmp.as_ref(), &from_date, &to_date).await?.data)
}

/// Screen stocks via FMP
#[tauri::command]
pub async fn screen_stocks(
    state: State<'_, AppState>,
    filters: ScreenerFilters,
) -> Result<Vec<ScreenerResult>, AppError> {
    let (equibles, fmp) = any_fundamentals_source(&state)?;
    Ok(fmp_first::screen_stocks(equibles.as_ref(), fmp.as_ref(), &filters).await?.data)
}

// ========== FMP Congressional Trading ==========

/// Get latest Senate financial disclosures
#[tauri::command]
pub async fn get_senate_trades(
    state: State<'_, AppState>,
    page: Option<i32>,
    limit: Option<i32>,
) -> Result<Vec<CongressionalTrade>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_senate_trades(page.unwrap_or(0), limit.unwrap_or(25).min(25)).await?)
}

/// Get Senate trades by senator name
#[tauri::command]
pub async fn get_senate_trades_by_name(
    state: State<'_, AppState>,
    name: String,
) -> Result<Vec<CongressionalTrade>, AppError> {
    let (equibles, fmp) = equibles_and_fmp(&state)?;
    let sourced = market_data::congress_trades_by_member(equibles.as_ref(), fmp.as_ref(), &name, Chamber::Senate).await?;
    Ok(sourced.data)
}

/// Get latest House financial disclosures
#[tauri::command]
pub async fn get_house_trades(
    state: State<'_, AppState>,
    page: Option<i32>,
    limit: Option<i32>,
) -> Result<Vec<CongressionalTrade>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_house_trades(page.unwrap_or(0), limit.unwrap_or(25).min(25)).await?)
}

/// Get House trades by representative name
#[tauri::command]
pub async fn get_house_trades_by_name(
    state: State<'_, AppState>,
    name: String,
) -> Result<Vec<CongressionalTrade>, AppError> {
    let (equibles, fmp) = equibles_and_fmp(&state)?;
    let sourced = market_data::congress_trades_by_member(equibles.as_ref(), fmp.as_ref(), &name, Chamber::House).await?;
    Ok(sourced.data)
}

// ========== FRED (requires API key) ==========

/// Helper to get FRED client with API key
async fn get_fred_client(state: &State<'_, AppState>) -> Result<FredClient, AppError> {
    let api_key = state
        .sqlite
        .get_provider_key("fred", &state.security)?
        .ok_or_else(|| AppError::Provider("FRED API key not configured".to_string()))?;
    Ok(FredClient::new((*state.http_client).clone(), api_key))
}

/// Get FRED series observations
#[tauri::command]
pub async fn get_fred_series(
    state: State<'_, AppState>,
    series_id: String,
    observation_start: Option<String>,
    observation_end: Option<String>,
) -> Result<Vec<FredObservation>, AppError> {
    let client = get_fred_client(&state).await?;
    Ok(client
        .get_series(
            &series_id,
            observation_start.as_deref(),
            observation_end.as_deref(),
        )
        .await?)
}

/// Search FRED series
#[tauri::command]
pub async fn search_fred_series(
    state: State<'_, AppState>,
    query: String,
    limit: Option<i32>,
) -> Result<Vec<FredSeries>, AppError> {
    let client = get_fred_client(&state).await?;
    Ok(client.search_series(&query, limit.unwrap_or(20)).await?)
}

/// Get FRED releases
#[tauri::command]
pub async fn get_fred_releases(
    state: State<'_, AppState>,
) -> Result<Vec<(String, String, String)>, AppError> {
    let client = get_fred_client(&state).await?;
    Ok(client.get_releases().await?)
}

// ==================== NEW FMP API COMMANDS ====================

// ---------- Earnings Call Transcripts ----------

#[tauri::command]
pub async fn get_earnings_call_transcript(
    state: State<'_, AppState>,
    symbol: String,
    year: i32,
    quarter: Option<i32>,
) -> Result<Vec<EarningsCallTranscript>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_earnings_call_transcript(&symbol, year, quarter).await?)
}

// ---------- Insider Trading ----------

#[tauri::command]
pub async fn get_insider_trading(
    state: State<'_, AppState>,
    symbol: String,
    limit: Option<i32>,
) -> Result<Vec<InsiderTrade>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_insider_trading(&symbol, limit.unwrap_or(50)).await?)
}

#[tauri::command]
pub async fn get_insider_trading_latest(
    state: State<'_, AppState>,
    limit: Option<i32>,
) -> Result<Vec<InsiderTrade>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_insider_trading_latest(limit.unwrap_or(50)).await?)
}

#[tauri::command]
pub async fn get_institutional_holders(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<Vec<InstitutionalHolder>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_institutional_holders(&symbol).await?)
}

// ---------- Market Calendars ----------

#[tauri::command]
pub async fn get_earnings_calendar(
    state: State<'_, AppState>,
    from_date: String,
    to_date: String,
) -> Result<Vec<EarningsCalendarEvent>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_earnings_calendar(&from_date, &to_date).await?)
}

#[tauri::command]
pub async fn get_ipo_calendar(
    state: State<'_, AppState>,
    from_date: String,
    to_date: String,
) -> Result<Vec<IpoCalendarEvent>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_ipo_calendar(&from_date, &to_date).await?)
}

#[tauri::command]
pub async fn get_dividend_calendar(
    state: State<'_, AppState>,
    from_date: String,
    to_date: String,
) -> Result<Vec<DividendCalendarEvent>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_dividend_calendar(&from_date, &to_date).await?)
}

#[tauri::command]
pub async fn get_stock_split_calendar(
    state: State<'_, AppState>,
    from_date: String,
    to_date: String,
) -> Result<Vec<StockSplitCalendarEvent>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_stock_split_calendar(&from_date, &to_date).await?)
}

// ---------- ESG Data ----------

#[tauri::command]
pub async fn get_esg_scores(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<Vec<EsgScore>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_esg_scores(&symbol).await?)
}

#[tauri::command]
pub async fn get_esg_ratings(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<Vec<EsgRating>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_esg_ratings(&symbol).await?)
}

// ---------- ETF & Mutual Fund ----------

#[tauri::command]
pub async fn get_etf_info(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<Vec<EtfInfo>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_etf_info(&symbol).await?)
}

#[tauri::command]
pub async fn get_etf_holdings(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<Vec<EtfHolding>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_etf_holdings(&symbol).await?)
}

#[tauri::command]
pub async fn get_mutual_fund_holders(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<Vec<InstitutionalHolder>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_mutual_fund_holders(&symbol).await?)
}

// ---------- Advanced Market Metrics ----------

#[tauri::command]
pub async fn get_dcf(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<Vec<DiscountedCashFlow>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_dcf(&symbol).await?)
}

#[tauri::command]
pub async fn get_historical_dcf(
    state: State<'_, AppState>,
    symbol: String,
    period: String,
    limit: Option<i32>,
) -> Result<Vec<DiscountedCashFlow>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_historical_dcf(&symbol, &period, limit.unwrap_or(10)).await?)
}

#[tauri::command]
pub async fn get_sector_performance(
    state: State<'_, AppState>,
) -> Result<Vec<SectorPerformance>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_sector_performance().await?)
}

#[tauri::command]
pub async fn get_market_gainers(
    state: State<'_, AppState>,
) -> Result<Vec<MarketMover>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_market_gainers().await?)
}

#[tauri::command]
pub async fn get_market_losers(
    state: State<'_, AppState>,
) -> Result<Vec<MarketMover>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_market_losers().await?)
}

#[tauri::command]
pub async fn get_market_most_active(
    state: State<'_, AppState>,
) -> Result<Vec<MarketMover>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_market_most_active().await?)
}

// ---------- Commodity, Forex, Crypto ----------

#[tauri::command]
pub async fn get_commodity_quotes(
    state: State<'_, AppState>,
) -> Result<Vec<FmpQuote>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_commodity_quotes().await?)
}

#[tauri::command]
pub async fn get_forex_quotes(
    state: State<'_, AppState>,
) -> Result<Vec<FmpQuote>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_forex_quotes().await?)
}

#[tauri::command]
pub async fn get_crypto_quotes(
    state: State<'_, AppState>,
) -> Result<Vec<FmpQuote>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_crypto_quotes().await?)
}

// ---------- Index Constituents ----------

#[tauri::command]
pub async fn get_sp500_constituents(
    state: State<'_, AppState>,
) -> Result<Vec<IndexConstituent>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_sp500_constituents().await?)
}

#[tauri::command]
pub async fn get_nasdaq_constituents(
    state: State<'_, AppState>,
) -> Result<Vec<IndexConstituent>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_nasdaq_constituents().await?)
}

#[tauri::command]
pub async fn get_dowjones_constituents(
    state: State<'_, AppState>,
) -> Result<Vec<IndexConstituent>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_dowjones_constituents().await?)
}

// ---------- Search & Directory ----------

#[tauri::command]
pub async fn search_fmp_symbols(
    state: State<'_, AppState>,
    query: String,
    limit: Option<i32>,
) -> Result<Vec<FmpSearchResult>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.search_fmp_symbols(&query, limit.unwrap_or(20)).await?)
}

#[tauri::command]
pub async fn get_stock_list(
    state: State<'_, AppState>,
) -> Result<Vec<StockListItem>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_stock_list().await?)
}

// ---------- Batch/Full Quotes ----------

#[tauri::command]
pub async fn get_batch_quote(
    state: State<'_, AppState>,
    symbols: String,
) -> Result<Vec<FmpQuote>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_batch_quote(&symbols).await?)
}

#[tauri::command]
pub async fn get_fmp_quote(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<Vec<FmpQuote>, AppError> {
    let client = get_fmp_client(&state).await?;
    Ok(client.get_fmp_quote(&symbol).await?)
}
