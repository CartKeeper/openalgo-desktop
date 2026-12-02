//! Financial Modeling Prep (FMP) API client
//!
//! Provides fundamentals, news, analyst data, screener, and economic calendar.
//! Free tier: 250 requests/day. API key required.

use super::ProviderError;
use super::types::*;
use reqwest::Client;
use std::collections::VecDeque;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const FMP_BASE_URL: &str = "https://financialmodelingprep.com/stable";

/// The user's FMP plan (Starter) allows 300 calls per minute. The app paces itself
/// a little under that so calls landing at a window edge never tip it over.
const FMP_CALLS_PER_MINUTE: usize = 290;
const FMP_WINDOW: Duration = Duration::from_secs(60);

/// Send times of the FMP calls in the last minute, shared by every FmpClient
/// (each command builds its own client, but they all spend the same key's budget).
fn fmp_sent() -> &'static tokio::sync::Mutex<VecDeque<Instant>> {
    static SENT: OnceLock<tokio::sync::Mutex<VecDeque<Instant>>> = OnceLock::new();
    SENT.get_or_init(|| tokio::sync::Mutex::new(VecDeque::new()))
}

/// Record a call at `now` if the window has room, else say how long to wait.
fn pace_step(sent: &mut VecDeque<Instant>, now: Instant, limit: usize, window: Duration) -> Option<Duration> {
    while sent.front().is_some_and(|t| now.duration_since(*t) >= window) {
        sent.pop_front();
    }
    if sent.len() < limit {
        sent.push_back(now);
        return None;
    }
    sent.front().map(|oldest| window - now.duration_since(*oldest))
}

/// Wait until one more FMP call fits in the per-minute budget, then claim it.
async fn pace_fmp_call() {
    loop {
        let wait = {
            let mut sent = fmp_sent().lock().await;
            pace_step(&mut sent, Instant::now(), FMP_CALLS_PER_MINUTE, FMP_WINDOW)
        };
        match wait {
            None => return,
            Some(d) => {
                tracing::info!("FMP: {} calls in the last minute, waiting {:?}", FMP_CALLS_PER_MINUTE, d);
                tokio::time::sleep(d).await;
            }
        }
    }
}

/// FMP API client
pub struct FmpClient {
    client: Client,
    api_key: String,
}

impl FmpClient {
    /// Create a new FMP client
    pub fn new(client: Client, api_key: String) -> Self {
        Self { client, api_key }
    }

    /// Get company profile
    pub async fn get_company_profile(&self, symbol: &str) -> Result<Option<CompanyProfile>, ProviderError> {
        let url = format!("{}/profile?symbol={}&apikey={}", FMP_BASE_URL, symbol, self.api_key);
        let resp = self.fetch_fmp_json(&url).await?;

        if let Some(item) = resp.first() {
            Ok(Some(CompanyProfile {
                symbol: item["symbol"].as_str().unwrap_or(symbol).to_string(),
                company_name: item["companyName"].as_str().unwrap_or("").to_string(),
                exchange: item["exchange"].as_str().or_else(|| item["exchangeShortName"].as_str()).unwrap_or("").to_string(),
                industry: item["industry"].as_str().map(String::from),
                sector: item["sector"].as_str().map(String::from),
                country: item["country"].as_str().map(String::from),
                market_cap: item["marketCap"].as_f64().or_else(|| item["mktCap"].as_f64()),
                description: item["description"].as_str().map(String::from),
                website: item["website"].as_str().map(String::from),
                ceo: item["ceo"].as_str().map(String::from),
                employees: item["fullTimeEmployees"].as_str().and_then(|s| s.parse().ok()),
                ipo_date: item["ipoDate"].as_str().map(String::from),
                currency: item["currency"].as_str().map(String::from),
                price: item["price"].as_f64(),
                beta: item["beta"].as_f64(),
                volume_avg: item["averageVolume"].as_i64().or_else(|| item["volAvg"].as_i64()),
                last_dividend: item["lastDividend"].as_f64().or_else(|| item["lastDiv"].as_f64()),
                image: item["image"].as_str().map(String::from),
            }))
        } else {
            Ok(None)
        }
    }

    /// Get income statements
    // Fundamentals are returned as raw FMP /stable JSON passthrough. The frontend
    // reads FMP's own camelCase field names via pick(); mapping into typed structs
    // silently dropped or renamed fields (FMP's stable API renamed many of them and
    // moved P/E, P/B, margins, dividend yield out of key-metrics into /ratios).
    pub async fn get_income_statement(&self, symbol: &str, period: &str, limit: i32) -> Result<Vec<serde_json::Value>, ProviderError> {
        let url = format!(
            "{}/income-statement?symbol={}&period={}&limit={}&apikey={}",
            FMP_BASE_URL, symbol, period, limit, self.api_key
        );
        self.fetch_fmp_json(&url).await
    }

    /// Get balance sheets
    pub async fn get_balance_sheet(&self, symbol: &str, period: &str, limit: i32) -> Result<Vec<serde_json::Value>, ProviderError> {
        let url = format!(
            "{}/balance-sheet-statement?symbol={}&period={}&limit={}&apikey={}",
            FMP_BASE_URL, symbol, period, limit, self.api_key
        );
        self.fetch_fmp_json(&url).await
    }

    /// Get cash flow statements
    pub async fn get_cash_flow(&self, symbol: &str, period: &str, limit: i32) -> Result<Vec<serde_json::Value>, ProviderError> {
        let url = format!(
            "{}/cash-flow-statement?symbol={}&period={}&limit={}&apikey={}",
            FMP_BASE_URL, symbol, period, limit, self.api_key
        );
        self.fetch_fmp_json(&url).await
    }

    /// Get key financial metrics
    pub async fn get_key_metrics(&self, symbol: &str, period: &str, limit: i32) -> Result<Vec<serde_json::Value>, ProviderError> {
        let url = format!(
            "{}/key-metrics?symbol={}&period={}&limit={}&apikey={}",
            FMP_BASE_URL, symbol, period, limit, self.api_key
        );
        self.fetch_fmp_json(&url).await
    }

    /// Financial ratios (FMP /stable/ratios). The stable API moved P/E, P/B,
    /// margins, dividend yield, debt-to-equity, etc. here, out of key-metrics.
    pub async fn get_ratios(&self, symbol: &str, period: &str, limit: i32) -> Result<Vec<serde_json::Value>, ProviderError> {
        let url = format!(
            "{}/ratios?symbol={}&period={}&limit={}&apikey={}",
            FMP_BASE_URL, symbol, period, limit, self.api_key
        );
        self.fetch_fmp_json(&url).await
    }

    /// Get stock news (FMP /stable news endpoints — the legacy stock-news /
    /// fmp-articles paths 404 on /stable). With symbols → /stable/news/stock
    /// (note: param is `symbols`, not `tickers`); without → /stable/news/stock-latest.
    pub async fn get_stock_news(&self, symbols: Option<&str>, limit: i32) -> Result<Vec<NewsArticle>, ProviderError> {
        let url = if let Some(syms) = symbols {
            format!("{}/news/stock?symbols={}&limit={}&apikey={}", FMP_BASE_URL, syms, limit, self.api_key)
        } else {
            format!("{}/news/stock-latest?page=0&limit={}&apikey={}", FMP_BASE_URL, limit, self.api_key)
        };
        let resp = self.fetch_fmp_json(&url).await?;

        Ok(resp.iter().map(|item| {
            // Both endpoints share the same article schema; the .or_else fallbacks
            // keep older field names working too.
            let url_val = item["url"].as_str()
                .or_else(|| item["link"].as_str())
                .unwrap_or("").to_string();
            let date_val = item["publishedDate"].as_str()
                .or_else(|| item["date"].as_str())
                .unwrap_or("").to_string();
            let summary_val = item["text"].as_str()
                .or_else(|| item["content"].as_str())
                .map(String::from);
            let symbol_val = item["symbol"].as_str()
                .or_else(|| item["tickers"].as_str())
                .map(|s| s.replace("STOCK:", ""));

            NewsArticle {
                title: item["title"].as_str().unwrap_or("").to_string(),
                url: url_val,
                published_date: date_val,
                source: item["site"].as_str().map(String::from),
                summary: summary_val,
                symbol: symbol_val,
                image: item["image"].as_str().map(String::from),
            }
        }).collect())
    }

    /// Get analyst estimates
    pub async fn get_analyst_estimates(&self, symbol: &str, limit: i32) -> Result<Vec<AnalystEstimate>, ProviderError> {
        let url = format!(
            "{}/analyst-estimates?symbol={}&period=annual&limit={}&apikey={}",
            FMP_BASE_URL, symbol, limit, self.api_key
        );
        let resp = self.fetch_fmp_json(&url).await?;

        Ok(resp.iter().map(|item| AnalystEstimate {
            symbol: item["symbol"].as_str().unwrap_or(symbol).to_string(),
            date: item["date"].as_str().unwrap_or("").to_string(),
            estimated_revenue_avg: item["estimatedRevenueAvg"].as_f64(),
            estimated_revenue_high: item["estimatedRevenueHigh"].as_f64(),
            estimated_revenue_low: item["estimatedRevenueLow"].as_f64(),
            estimated_eps_avg: item["estimatedEpsAvg"].as_f64(),
            estimated_eps_high: item["estimatedEpsHigh"].as_f64(),
            estimated_eps_low: item["estimatedEpsLow"].as_f64(),
            number_of_analysts: item["numberAnalystEstimatedRevenue"].as_i64().map(|n| n as i32),
        }).collect())
    }

    /// Get recent analyst price targets (one record per analyst note)
    pub async fn get_price_targets(&self, symbol: &str) -> Result<Vec<PriceTarget>, ProviderError> {
        let url = format!(
            "{}/price-target-news?symbol={}&limit=50&apikey={}",
            FMP_BASE_URL, symbol, self.api_key
        );
        let resp = self.fetch_fmp_json(&url).await?;

        Ok(resp.iter().map(|item| map_price_target_news(item, symbol)).collect())
    }

    /// Get the analyst price-target consensus (high / low / consensus / median)
    pub async fn get_price_target_consensus(&self, symbol: &str) -> Result<Option<PriceTargetConsensus>, ProviderError> {
        let url = format!(
            "{}/price-target-consensus?symbol={}&apikey={}",
            FMP_BASE_URL, symbol, self.api_key
        );
        let resp = self.fetch_fmp_json(&url).await?;
        Ok(resp.first().map(map_consensus))
    }

    /// Get the analyst price-target summary (counts and average targets by period)
    pub async fn get_price_target_summary(&self, symbol: &str) -> Result<Option<PriceTargetSummary>, ProviderError> {
        let url = format!(
            "{}/price-target-summary?symbol={}&apikey={}",
            FMP_BASE_URL, symbol, self.api_key
        );
        let resp = self.fetch_fmp_json(&url).await?;
        Ok(resp.first().map(map_summary))
    }

    /// Get daily closes between `from` and `to` (YYYY-MM-DD), sorted ascending by date
    pub async fn get_daily_closes(&self, symbol: &str, from: &str, to: &str) -> Result<Vec<DailyClose>, ProviderError> {
        let url = format!(
            "{}/historical-price-eod/light?symbol={}&from={}&to={}&apikey={}",
            FMP_BASE_URL, symbol, from, to, self.api_key
        );
        let resp = self.fetch_fmp_json(&url).await?;
        let mut closes: Vec<DailyClose> = resp.iter().filter_map(map_daily_close).collect();
        closes.sort_by(|a, b| a.date.cmp(&b.date));
        Ok(closes)
    }

    /// Get economic calendar
    pub async fn get_economic_calendar(&self, from_date: &str, to_date: &str) -> Result<Vec<EconomicEvent>, ProviderError> {
        let url = format!(
            "{}/economic-calendar?from={}&to={}&apikey={}",
            FMP_BASE_URL, from_date, to_date, self.api_key
        );
        let resp = self.fetch_fmp_json(&url).await?;

        Ok(resp.iter().map(|item| EconomicEvent {
            date: item["date"].as_str().unwrap_or("").to_string(),
            country: item["country"].as_str().map(String::from),
            event: item["event"].as_str().unwrap_or("").to_string(),
            impact: item["impact"].as_str().map(String::from),
            actual: item["actual"].as_f64(),
            estimate: item["estimate"].as_f64(),
            previous: item["previous"].as_f64(),
            currency: item["currency"].as_str().map(String::from),
        }).collect())
    }

    /// Get latest Senate financial disclosures
    pub async fn get_senate_trades(&self, page: i32, limit: i32) -> Result<Vec<CongressionalTrade>, ProviderError> {
        let url = format!(
            "{}/senate-latest?page={}&limit={}&apikey={}",
            FMP_BASE_URL, page, limit, self.api_key
        );
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| Self::parse_congressional_trade(item)).collect())
    }

    /// Get Senate trading by specific senator name
    pub async fn get_senate_trades_by_name(&self, name: &str) -> Result<Vec<CongressionalTrade>, ProviderError> {
        let url = format!(
            "{}/senate-trading-by-name?name={}&apikey={}",
            FMP_BASE_URL, name, self.api_key
        );
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| Self::parse_congressional_trade(item)).collect())
    }

    /// Get latest House financial disclosures
    pub async fn get_house_trades(&self, page: i32, limit: i32) -> Result<Vec<CongressionalTrade>, ProviderError> {
        let url = format!(
            "{}/house-latest?page={}&limit={}&apikey={}",
            FMP_BASE_URL, page, limit, self.api_key
        );
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| Self::parse_congressional_trade(item)).collect())
    }

    /// Get House trades by specific representative name
    pub async fn get_house_trades_by_name(&self, name: &str) -> Result<Vec<CongressionalTrade>, ProviderError> {
        let url = format!(
            "{}/house-trading-by-name?name={}&apikey={}",
            FMP_BASE_URL, name, self.api_key
        );
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| Self::parse_congressional_trade(item)).collect())
    }

    /// Parse a congressional trade from JSON (handles both Senate and House formats)
    fn parse_congressional_trade(item: &serde_json::Value) -> CongressionalTrade {
        CongressionalTrade {
            date_received: item["dateRecieved"].as_str()
                .or_else(|| item["dateReceived"].as_str())
                .or_else(|| item["disclosureDate"].as_str())
                .map(String::from),
            transaction_date: item["transactionDate"].as_str().map(String::from),
            owner: item["owner"].as_str().map(String::from),
            asset_description: item["assetDescription"].as_str().map(String::from),
            asset_type: item["assetType"].as_str()
                .or_else(|| item["type"].as_str())
                .map(String::from),
            amount: item["amount"].as_str().map(String::from),
            transaction_type: item["type"].as_str()
                .or_else(|| item["transactionType"].as_str())
                .map(String::from),
            comment: item["comment"].as_str().map(String::from),
            link: item["link"].as_str()
                .or_else(|| item["ptrLink"].as_str())
                .map(String::from),
            first_name: item["firstName"].as_str().map(String::from),
            last_name: item["lastName"].as_str().map(String::from),
            office: item["office"].as_str().map(String::from),
            district: item["district"].as_str().map(String::from),
            ticker: item["ticker"].as_str()
                .or_else(|| item["symbol"].as_str())
                .map(String::from),
            cap_gains_over_200: item["capitalGainsOver200USD"].as_bool()
                .or_else(|| item["capGainsOver200"].as_bool()),
        }
    }

    // ==================== NEW FMP API METHODS ====================

    /// Helper to fetch FMP JSON, handling error objects gracefully
    async fn fetch_fmp_json(&self, url: &str) -> Result<Vec<serde_json::Value>, ProviderError> {
        pace_fmp_call().await;
        let response = self.client.get(url).send().await?;
        let status = response.status();
        let body = response.text().await.map_err(|e| {
            ProviderError::Parse(format!("Failed to read FMP response body: {}", e))
        })?;

        if !status.is_success() {
            return Err(ProviderError::ApiError(format!("FMP returned HTTP {}: {}", status, &body[..body.len().min(200)])));
        }

        let resp: serde_json::Value = serde_json::from_str(&body).map_err(|e| {
            ProviderError::Parse(format!("Invalid JSON from FMP: {} (body starts with: {})", e, &body[..body.len().min(100)]))
        })?;

        if let Some(err_msg) = resp.get("Error Message").and_then(|v| v.as_str()) {
            return Err(ProviderError::ApiError(err_msg.to_string()));
        }

        match resp {
            serde_json::Value::Array(arr) => Ok(arr),
            _ => Err(ProviderError::Parse(format!("Unexpected FMP response format: {}", &body[..body.len().min(200)]))),
        }
    }

    // ---------- Earnings Call Transcripts ----------

    pub async fn get_earnings_call_transcript(&self, symbol: &str, year: i32, quarter: Option<i32>) -> Result<Vec<EarningsCallTranscript>, ProviderError> {
        let mut url = format!("{}/earning-call-transcript?symbol={}&year={}&apikey={}", FMP_BASE_URL, symbol, year, self.api_key);
        if let Some(q) = quarter { url.push_str(&format!("&quarter={}", q)); }
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| EarningsCallTranscript {
            symbol: item["symbol"].as_str().unwrap_or(symbol).to_string(),
            quarter: item["quarter"].as_i64().map(|v| v as i32),
            year: item["year"].as_i64().map(|v| v as i32),
            date: item["date"].as_str().map(String::from),
            content: item["content"].as_str().map(String::from),
        }).collect())
    }

    // ---------- Insider Trading ----------

    pub async fn get_insider_trading(&self, symbol: &str, limit: i32) -> Result<Vec<InsiderTrade>, ProviderError> {
        let url = format!("{}/insider-trading?symbol={}&limit={}&apikey={}", FMP_BASE_URL, symbol, limit, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| Self::parse_insider_trade(item)).collect())
    }

    pub async fn get_insider_trading_latest(&self, limit: i32) -> Result<Vec<InsiderTrade>, ProviderError> {
        let url = format!("{}/insider-trading?limit={}&apikey={}", FMP_BASE_URL, limit, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| Self::parse_insider_trade(item)).collect())
    }

    pub async fn get_institutional_holders(&self, symbol: &str) -> Result<Vec<InstitutionalHolder>, ProviderError> {
        let url = format!("{}/institutional-holder?symbol={}&apikey={}", FMP_BASE_URL, symbol, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| InstitutionalHolder {
            holder: item["holder"].as_str().unwrap_or("").to_string(),
            shares: item["shares"].as_f64(),
            date_reported: item["dateReported"].as_str().map(String::from),
            change: item["change"].as_f64(),
            change_percent: item["changePercent"].as_f64(),
        }).collect())
    }

    fn parse_insider_trade(item: &serde_json::Value) -> InsiderTrade {
        InsiderTrade {
            symbol: item["symbol"].as_str().unwrap_or("").to_string(),
            filing_date: item["filingDate"].as_str().map(String::from),
            transaction_date: item["transactionDate"].as_str().map(String::from),
            reporting_name: item["reportingName"].as_str().map(String::from),
            transaction_type: item["transactionType"].as_str().map(String::from),
            securities_owned: item["securitiesOwned"].as_f64(),
            securities_transacted: item["securitiesTransacted"].as_f64(),
            price: item["price"].as_f64(),
            type_of_owner: item["typeOfOwner"].as_str().map(String::from),
            form_type: item["formType"].as_str().map(String::from),
            link: item["link"].as_str().map(String::from),
        }
    }

    // ---------- Market Calendars ----------

    pub async fn get_earnings_calendar(&self, from_date: &str, to_date: &str) -> Result<Vec<EarningsCalendarEvent>, ProviderError> {
        let url = format!("{}/earning-calendar?from={}&to={}&apikey={}", FMP_BASE_URL, from_date, to_date, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| EarningsCalendarEvent {
            symbol: item["symbol"].as_str().unwrap_or("").to_string(),
            date: item["date"].as_str().unwrap_or("").to_string(),
            eps_estimated: item["epsEstimated"].as_f64(),
            eps_actual: item["eps"].as_f64(),
            revenue_estimated: item["revenueEstimated"].as_f64(),
            revenue_actual: item["revenue"].as_f64(),
            fiscal_date_ending: item["fiscalDateEnding"].as_str().map(String::from),
            updated_from_date: item["updatedFromDate"].as_str().map(String::from),
        }).collect())
    }

    pub async fn get_ipo_calendar(&self, from_date: &str, to_date: &str) -> Result<Vec<IpoCalendarEvent>, ProviderError> {
        let url = format!("{}/ipo-calendar?from={}&to={}&apikey={}", FMP_BASE_URL, from_date, to_date, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| IpoCalendarEvent {
            symbol: item["symbol"].as_str().map(String::from),
            company: item["company"].as_str().map(String::from),
            date: item["date"].as_str().unwrap_or("").to_string(),
            exchange: item["exchange"].as_str().map(String::from),
            actions: item["actions"].as_str().map(String::from),
            shares: item["shares"].as_f64(),
            price_range: item["priceRange"].as_str().map(String::from),
            market_cap: item["marketCap"].as_f64(),
        }).collect())
    }

    pub async fn get_dividend_calendar(&self, from_date: &str, to_date: &str) -> Result<Vec<DividendCalendarEvent>, ProviderError> {
        let url = format!("{}/stock-dividend-calendar?from={}&to={}&apikey={}", FMP_BASE_URL, from_date, to_date, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| DividendCalendarEvent {
            symbol: item["symbol"].as_str().unwrap_or("").to_string(),
            date: item["date"].as_str().unwrap_or("").to_string(),
            label: item["label"].as_str().map(String::from),
            adj_dividend: item["adjDividend"].as_f64(),
            dividend: item["dividend"].as_f64(),
            record_date: item["recordDate"].as_str().map(String::from),
            payment_date: item["paymentDate"].as_str().map(String::from),
            declaration_date: item["declarationDate"].as_str().map(String::from),
        }).collect())
    }

    pub async fn get_stock_split_calendar(&self, from_date: &str, to_date: &str) -> Result<Vec<StockSplitCalendarEvent>, ProviderError> {
        let url = format!("{}/stock-split-calendar?from={}&to={}&apikey={}", FMP_BASE_URL, from_date, to_date, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| StockSplitCalendarEvent {
            symbol: item["symbol"].as_str().unwrap_or("").to_string(),
            date: item["date"].as_str().unwrap_or("").to_string(),
            label: item["label"].as_str().map(String::from),
            numerator: item["numerator"].as_f64(),
            denominator: item["denominator"].as_f64(),
        }).collect())
    }

    // ---------- ESG Data ----------

    pub async fn get_esg_scores(&self, symbol: &str) -> Result<Vec<EsgScore>, ProviderError> {
        let url = format!("{}/esg-environmental-social-governance-data?symbol={}&apikey={}", FMP_BASE_URL, symbol, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| EsgScore {
            symbol: item["symbol"].as_str().unwrap_or(symbol).to_string(),
            cik: item["cik"].as_str().map(String::from),
            date: item["date"].as_str().map(String::from),
            environment_score: item["environmentScore"].as_f64(),
            social_score: item["socialScore"].as_f64(),
            governance_score: item["governanceScore"].as_f64(),
            esg_score: item["ESGScore"].as_f64().or_else(|| item["esgScore"].as_f64()),
            company_name: item["companyName"].as_str().map(String::from),
            form_type: item["formType"].as_str().map(String::from),
            url: item["url"].as_str().map(String::from),
        }).collect())
    }

    pub async fn get_esg_ratings(&self, symbol: &str) -> Result<Vec<EsgRating>, ProviderError> {
        let url = format!("{}/esg-environmental-social-governance-data-ratings?symbol={}&apikey={}", FMP_BASE_URL, symbol, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| EsgRating {
            symbol: item["symbol"].as_str().unwrap_or(symbol).to_string(),
            cik: item["cik"].as_str().map(String::from),
            company_name: item["companyName"].as_str().map(String::from),
            environment_rating: item["environmentRating"].as_str().map(String::from),
            social_rating: item["socialRating"].as_str().map(String::from),
            governance_rating: item["governanceRating"].as_str().map(String::from),
            esg_rating: item["ESGRating"].as_str().or_else(|| item["esgRating"].as_str()).map(String::from),
            year: item["year"].as_i64().map(|v| v as i32),
        }).collect())
    }

    // ---------- ETF & Mutual Fund ----------

    pub async fn get_etf_info(&self, symbol: &str) -> Result<Vec<EtfInfo>, ProviderError> {
        let url = format!("{}/etf-info?symbol={}&apikey={}", FMP_BASE_URL, symbol, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| EtfInfo {
            symbol: item["symbol"].as_str().unwrap_or(symbol).to_string(),
            name: item["name"].as_str().map(String::from),
            asset_class: item["assetClass"].as_str().map(String::from),
            avg_volume: item["avgVolume"].as_i64(),
            description: item["description"].as_str().map(String::from),
            etf_company: item["etfCompany"].as_str().map(String::from),
            expense_ratio: item["expenseRatio"].as_f64(),
            inception_date: item["inceptionDate"].as_str().map(String::from),
            holdings_count: item["holdingsCount"].as_i64().map(|v| v as i32),
            nav: item["nav"].as_f64(),
            net_assets: item["netAssets"].as_f64(),
        }).collect())
    }

    pub async fn get_etf_holdings(&self, symbol: &str) -> Result<Vec<EtfHolding>, ProviderError> {
        let url = format!("{}/etf-holder?symbol={}&apikey={}", FMP_BASE_URL, symbol, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| EtfHolding {
            asset: item["asset"].as_str().map(String::from),
            name: item["name"].as_str().map(String::from),
            shares: item["sharesNumber"].as_f64().or_else(|| item["shares"].as_f64()),
            weight: item["weightPercentage"].as_f64().or_else(|| item["weight"].as_f64()),
            market_value: item["marketValue"].as_f64(),
        }).collect())
    }

    pub async fn get_mutual_fund_holders(&self, symbol: &str) -> Result<Vec<InstitutionalHolder>, ProviderError> {
        let url = format!("{}/mutual-fund-holder?symbol={}&apikey={}", FMP_BASE_URL, symbol, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| InstitutionalHolder {
            holder: item["holder"].as_str().unwrap_or("").to_string(),
            shares: item["shares"].as_f64(),
            date_reported: item["dateReported"].as_str().map(String::from),
            change: item["change"].as_f64(),
            change_percent: item["weightPercent"].as_f64(),
        }).collect())
    }

    // ---------- Advanced Market Metrics ----------

    pub async fn get_dcf(&self, symbol: &str) -> Result<Vec<DiscountedCashFlow>, ProviderError> {
        let url = format!("{}/discounted-cash-flow?symbol={}&apikey={}", FMP_BASE_URL, symbol, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| DiscountedCashFlow {
            symbol: item["symbol"].as_str().unwrap_or(symbol).to_string(),
            date: item["date"].as_str().map(String::from),
            dcf: item["dcf"].as_f64(),
            stock_price: item["stockPrice"].as_f64().or_else(|| item["Stock Price"].as_f64()),
        }).collect())
    }

    pub async fn get_historical_dcf(&self, symbol: &str, period: &str, limit: i32) -> Result<Vec<DiscountedCashFlow>, ProviderError> {
        let url = format!("{}/historical-discounted-cash-flow-statement?symbol={}&period={}&limit={}&apikey={}", FMP_BASE_URL, symbol, period, limit, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| DiscountedCashFlow {
            symbol: item["symbol"].as_str().unwrap_or(symbol).to_string(),
            date: item["date"].as_str().map(String::from),
            dcf: item["dcf"].as_f64(),
            stock_price: item["stockPrice"].as_f64().or_else(|| item["Stock Price"].as_f64()),
        }).collect())
    }

    pub async fn get_sector_performance(&self) -> Result<Vec<SectorPerformance>, ProviderError> {
        // FMP's /stable API replaced the legacy `/sector-performance` endpoint
        // (which returned the current day implicitly) with
        // `/sector-performance-snapshot`, which REQUIRES a `date` (YYYY-MM-DD)
        // and returns one row per sector for that calendar day. A snapshot only
        // exists for trading days, and today's may not be populated pre-market,
        // so we start from "today" in America/New_York and walk back until a
        // date returns data. The 7-day cap covers a weekend plus a multi-day
        // holiday without looping forever.
        let pct = |v: &serde_json::Value| -> Option<f64> {
            v.as_f64().or_else(|| {
                v.as_str().and_then(|s| s.trim().trim_end_matches('%').trim().parse::<f64>().ok())
            })
        };

        let mut day = chrono::Utc::now().with_timezone(&chrono_tz::America::New_York).date_naive();
        for _ in 0..7 {
            let url = format!(
                "{}/sector-performance-snapshot?date={}&apikey={}",
                FMP_BASE_URL,
                day.format("%Y-%m-%d"),
                self.api_key
            );
            let items = self.fetch_fmp_json(&url).await?;
            if !items.is_empty() {
                return Ok(items.iter().map(|item| SectorPerformance {
                    sector: item["sector"].as_str().unwrap_or("").to_string(),
                    // /stable serves the daily sector average as `averageChange`;
                    // older payloads used `changesPercentage` (sometimes "1.23%").
                    change_percentage: pct(&item["averageChange"])
                        .or_else(|| pct(&item["changesPercentage"])),
                }).collect());
            }
            day = day.pred_opt().unwrap_or(day);
        }

        Err(ProviderError::ApiError(
            "FMP sector-performance-snapshot returned no data for the last 7 days".to_string(),
        ))
    }

    pub async fn get_market_gainers(&self) -> Result<Vec<MarketMover>, ProviderError> {
        // FMP /stable renamed the movers endpoints (stock-market-gainers -> biggest-gainers etc.)
        let url = format!("{}/biggest-gainers?apikey={}", FMP_BASE_URL, self.api_key);
        self.fetch_market_movers(&url).await
    }

    pub async fn get_market_losers(&self) -> Result<Vec<MarketMover>, ProviderError> {
        let url = format!("{}/biggest-losers?apikey={}", FMP_BASE_URL, self.api_key);
        self.fetch_market_movers(&url).await
    }

    pub async fn get_market_most_active(&self) -> Result<Vec<MarketMover>, ProviderError> {
        let url = format!("{}/most-actives?apikey={}", FMP_BASE_URL, self.api_key);
        self.fetch_market_movers(&url).await
    }

    async fn fetch_market_movers(&self, url: &str) -> Result<Vec<MarketMover>, ProviderError> {
        let items = self.fetch_fmp_json(url).await?;
        Ok(items.iter().map(|item| MarketMover {
            symbol: item["symbol"].as_str().unwrap_or("").to_string(),
            name: item["name"].as_str().map(String::from),
            change: item["change"].as_f64(),
            price: item["price"].as_f64(),
            change_percent: item["changesPercentage"].as_f64(),
        }).collect())
    }

    // ---------- Commodity, Forex, Crypto Quotes ----------

    pub async fn get_commodity_quotes(&self) -> Result<Vec<FmpQuote>, ProviderError> {
        let url = format!("{}/batch-request-end-of-day-prices?type=commodity&apikey={}", FMP_BASE_URL, self.api_key);
        self.fetch_fmp_quotes(&url).await
    }

    pub async fn get_forex_quotes(&self) -> Result<Vec<FmpQuote>, ProviderError> {
        let url = format!("{}/fx?apikey={}", FMP_BASE_URL, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| FmpQuote {
            symbol: item["ticker"].as_str().unwrap_or("").to_string(),
            name: item["ticker"].as_str().map(String::from),
            price: item["bid"].as_f64(),
            change: item["changes"].as_f64(),
            change_percent: None,
            day_low: item["low"].as_f64(),
            day_high: item["high"].as_f64(),
            year_low: None,
            year_high: None,
            market_cap: None,
            pe: None,
            eps: None,
            volume: None,
            avg_volume: None,
            open: item["open"].as_f64(),
            previous_close: None,
            exchange: None,
            timestamp: None,
            earnings_announcement: None,
            shares_outstanding: None,
        }).collect())
    }

    pub async fn get_crypto_quotes(&self) -> Result<Vec<FmpQuote>, ProviderError> {
        let url = format!("{}/cryptocurrency?apikey={}", FMP_BASE_URL, self.api_key);
        self.fetch_fmp_quotes(&url).await
    }

    async fn fetch_fmp_quotes(&self, url: &str) -> Result<Vec<FmpQuote>, ProviderError> {
        let items = self.fetch_fmp_json(url).await?;
        Ok(items.iter().map(|item| Self::parse_fmp_quote(item)).collect())
    }

    // ---------- Index Constituents ----------

    pub async fn get_sp500_constituents(&self) -> Result<Vec<IndexConstituent>, ProviderError> {
        let url = format!("{}/sp500-constituent?apikey={}", FMP_BASE_URL, self.api_key);
        self.fetch_index_constituents(&url).await
    }

    pub async fn get_nasdaq_constituents(&self) -> Result<Vec<IndexConstituent>, ProviderError> {
        let url = format!("{}/nasdaq-constituent?apikey={}", FMP_BASE_URL, self.api_key);
        self.fetch_index_constituents(&url).await
    }

    pub async fn get_dowjones_constituents(&self) -> Result<Vec<IndexConstituent>, ProviderError> {
        let url = format!("{}/dowjones-constituent?apikey={}", FMP_BASE_URL, self.api_key);
        self.fetch_index_constituents(&url).await
    }

    async fn fetch_index_constituents(&self, url: &str) -> Result<Vec<IndexConstituent>, ProviderError> {
        let items = self.fetch_fmp_json(url).await?;
        Ok(items.iter().map(|item| IndexConstituent {
            symbol: item["symbol"].as_str().unwrap_or("").to_string(),
            name: item["name"].as_str().map(String::from),
            sector: item["sector"].as_str().map(String::from),
            sub_sector: item["subSector"].as_str().map(String::from),
            head_quarter: item["headQuarter"].as_str().map(String::from),
            date_first_added: item["dateFirstAdded"].as_str().map(String::from),
            cik: item["cik"].as_str().map(String::from),
            founded: item["founded"].as_str().map(String::from),
        }).collect())
    }

    // ---------- Search & Directory ----------

    pub async fn search_fmp_symbols(&self, query: &str, limit: i32) -> Result<Vec<FmpSearchResult>, ProviderError> {
        let url = format!("{}/search?query={}&limit={}&apikey={}", FMP_BASE_URL, query, limit, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| FmpSearchResult {
            symbol: item["symbol"].as_str().unwrap_or("").to_string(),
            name: item["name"].as_str().map(String::from),
            currency: item["currency"].as_str().map(String::from),
            exchange: item["stockExchange"].as_str().map(String::from),
            exchange_short_name: item["exchangeShortName"].as_str().map(String::from),
        }).collect())
    }

    pub async fn get_stock_list(&self) -> Result<Vec<StockListItem>, ProviderError> {
        let url = format!("{}/stock/list?apikey={}", FMP_BASE_URL, self.api_key);
        let items = self.fetch_fmp_json(&url).await?;
        Ok(items.iter().map(|item| StockListItem {
            symbol: item["symbol"].as_str().unwrap_or("").to_string(),
            name: item["name"].as_str().map(String::from),
            price: item["price"].as_f64(),
            exchange: item["exchange"].as_str().map(String::from),
            exchange_short_name: item["exchangeShortName"].as_str().map(String::from),
            stock_type: item["type"].as_str().map(String::from),
        }).collect())
    }

    // ---------- Batch/Full Quotes ----------

    pub async fn get_batch_quote(&self, symbols: &str) -> Result<Vec<FmpQuote>, ProviderError> {
        let url = format!("{}/quote?symbol={}&apikey={}", FMP_BASE_URL, symbols, self.api_key);
        self.fetch_fmp_quotes(&url).await
    }

    pub async fn get_fmp_quote(&self, symbol: &str) -> Result<Vec<FmpQuote>, ProviderError> {
        let url = format!("{}/quote?symbol={}&apikey={}", FMP_BASE_URL, symbol, self.api_key);
        self.fetch_fmp_quotes(&url).await
    }

    fn parse_fmp_quote(item: &serde_json::Value) -> FmpQuote {
        FmpQuote {
            symbol: item["symbol"].as_str().unwrap_or("").to_string(),
            name: item["name"].as_str().map(String::from),
            price: item["price"].as_f64(),
            change: item["change"].as_f64(),
            // The /stable quote endpoint uses changePercentage (no 's'); older
            // endpoints used changesPercentage. Accept either.
            change_percent: item["changePercentage"].as_f64().or_else(|| item["changesPercentage"].as_f64()),
            day_low: item["dayLow"].as_f64(),
            day_high: item["dayHigh"].as_f64(),
            year_low: item["yearLow"].as_f64(),
            year_high: item["yearHigh"].as_f64(),
            market_cap: item["marketCap"].as_f64(),
            pe: item["pe"].as_f64(),
            eps: item["eps"].as_f64(),
            volume: item["volume"].as_i64(),
            avg_volume: item["avgVolume"].as_i64(),
            open: item["open"].as_f64(),
            previous_close: item["previousClose"].as_f64(),
            exchange: item["exchange"].as_str().map(String::from),
            timestamp: item["timestamp"].as_i64(),
            earnings_announcement: item["earningsAnnouncement"].as_str().map(String::from),
            shares_outstanding: item["sharesOutstanding"].as_f64(),
        }
    }

    // ==================== EXISTING METHODS ====================

    /// Screen stocks
    pub async fn screen_stocks(&self, filters: &ScreenerFilters) -> Result<Vec<ScreenerResult>, ProviderError> {
        let mut params = vec![format!("apikey={}", self.api_key)];

        if let Some(v) = filters.market_cap_min { params.push(format!("marketCapMoreThan={}", v)); }
        if let Some(v) = filters.market_cap_max { params.push(format!("marketCapLowerThan={}", v)); }
        if let Some(v) = filters.price_min { params.push(format!("priceMoreThan={}", v)); }
        if let Some(v) = filters.price_max { params.push(format!("priceLowerThan={}", v)); }
        if let Some(v) = filters.beta_min { params.push(format!("betaMoreThan={}", v)); }
        if let Some(v) = filters.beta_max { params.push(format!("betaLowerThan={}", v)); }
        if let Some(v) = filters.volume_min { params.push(format!("volumeMoreThan={}", v)); }
        if let Some(ref v) = filters.sector { params.push(format!("sector={}", v)); }
        if let Some(ref v) = filters.industry { params.push(format!("industry={}", v)); }
        if let Some(ref v) = filters.country { params.push(format!("country={}", v)); }
        if let Some(ref v) = filters.exchange { params.push(format!("exchange={}", v)); }
        if let Some(v) = filters.is_etf { params.push(format!("isEtf={}", v)); }
        if let Some(v) = filters.is_fund { params.push(format!("isFund={}", v)); }

        // Dividend yield is filtered client-side below (FMP has no yield filter),
        // so when a yield minimum is set we fetch a larger pool and truncate to
        // the user's requested count afterward — otherwise the post-filter would
        // shrink a 50-row fetch down to a handful.
        let user_limit = filters.limit.unwrap_or(50);
        let fetch_limit = if filters.dividend_yield_min.is_some() {
            (user_limit.saturating_mul(20)).clamp(user_limit, 1000)
        } else {
            user_limit
        };
        params.push(format!("limit={}", fetch_limit));

        // FMP's stable API renamed the screener endpoint stock-screener -> company-screener.
        let url = format!("{}/company-screener?{}", FMP_BASE_URL, params.join("&"));
        let resp = self.fetch_fmp_json(&url).await?;

        let mut results: Vec<ScreenerResult> = resp.iter().map(|item| {
            let price = item["price"].as_f64();
            // FMP's screener exposes the annual dividend (a dollar amount), not the
            // yield. Derive yield = annual dividend / price * 100 so it can be shown
            // and filtered (the API has no server-side yield filter).
            let dividend_yield = match (item["lastAnnualDividend"].as_f64(), price) {
                (Some(d), Some(p)) if p > 0.0 => Some(d / p * 100.0),
                _ => None,
            };
            ScreenerResult {
                symbol: item["symbol"].as_str().unwrap_or("").to_string(),
                company_name: item["companyName"].as_str().unwrap_or("").to_string(),
                exchange: item["exchangeShortName"].as_str().unwrap_or("").to_string(),
                sector: item["sector"].as_str().map(String::from),
                industry: item["industry"].as_str().map(String::from),
                market_cap: item["marketCap"].as_f64(),
                price,
                change_percent: None,
                volume: item["volume"].as_i64(),
                pe_ratio: None,
                beta: item["beta"].as_f64(),
                dividend_yield,
                country: item["country"].as_str().map(String::from),
            }
        }).collect();

        // FMP can't filter by dividend yield server-side, so honor the user's
        // minimum here (only keep rows with a computed yield at or above it).
        if let Some(min_yield) = filters.dividend_yield_min {
            results.retain(|r| r.dividend_yield.map(|y| y >= min_yield).unwrap_or(false));
            results.truncate(user_limit as usize);
        }

        Ok(results)
    }
}

fn map_price_target_news(v: &serde_json::Value, symbol: &str) -> PriceTarget {
    PriceTarget {
        symbol: v["symbol"].as_str().unwrap_or(symbol).to_string(),
        published_date: v["publishedDate"].as_str().map(String::from),
        analyst_name: v["analystName"].as_str().map(String::from),
        analyst_company: v["analystCompany"].as_str().map(String::from),
        price_target: v["priceTarget"].as_f64(),
        adj_price_target: v["adjPriceTarget"].as_f64(),
        price_when_posted: v["priceWhenPosted"].as_f64(),
        news_title: v["newsTitle"].as_str().map(String::from),
    }
}

fn map_consensus(v: &serde_json::Value) -> PriceTargetConsensus {
    PriceTargetConsensus {
        symbol: v["symbol"].as_str().unwrap_or("").to_string(),
        target_high: v["targetHigh"].as_f64(),
        target_low: v["targetLow"].as_f64(),
        target_consensus: v["targetConsensus"].as_f64(),
        target_median: v["targetMedian"].as_f64(),
    }
}

fn map_summary(v: &serde_json::Value) -> PriceTargetSummary {
    PriceTargetSummary {
        symbol: v["symbol"].as_str().unwrap_or("").to_string(),
        last_month_count: v["lastMonthCount"].as_i64().map(|n| n as i32),
        last_quarter_count: v["lastQuarterCount"].as_i64().map(|n| n as i32),
        last_quarter_avg_price_target: v["lastQuarterAvgPriceTarget"].as_f64(),
        last_year_count: v["lastYearCount"].as_i64().map(|n| n as i32),
        all_time_count: v["allTimeCount"].as_i64().map(|n| n as i32),
    }
}

/// Returns `None` when the date is missing or the price is missing / not positive.
fn map_daily_close(v: &serde_json::Value) -> Option<DailyClose> {
    let close = v["price"].as_f64().filter(|p| *p > 0.0)?;
    let date = v["date"].as_str()?.to_string();
    Some(DailyClose { date, close, volume: v["volume"].as_i64() })
}

#[cfg(test)]
mod target_mapping_tests {
    use super::*;

    #[test]
    fn maps_consensus_payload() {
        let v: serde_json::Value = serde_json::from_str(r#"{"symbol":"PFE","targetHigh":33,"targetLow":26,"targetConsensus":29.17,"targetMedian":29}"#).unwrap();
        let c = map_consensus(&v);
        assert_eq!(c.target_consensus, Some(29.17));
        assert_eq!(c.target_high, Some(33.0));
    }

    #[test]
    fn maps_summary_payload() {
        let v: serde_json::Value = serde_json::from_str(r#"{"symbol":"PFE","lastMonthCount":2,"lastMonthAvgPriceTarget":30.5,"lastQuarterCount":4,"lastQuarterAvgPriceTarget":30.5,"lastYearCount":19,"lastYearAvgPriceTarget":27.95,"allTimeCount":64,"allTimeAvgPriceTarget":40.98}"#).unwrap();
        assert_eq!(map_summary(&v).last_quarter_count, Some(4));
    }

    #[test]
    fn maps_daily_close_and_skips_zero_price() {
        let v: serde_json::Value = serde_json::from_str(r#"{"symbol":"PFE","date":"2026-10-30","price":30.52,"volume":45485398}"#).unwrap();
        assert_eq!(map_daily_close(&v).unwrap().close, 30.52);
        let z: serde_json::Value = serde_json::from_str(r#"{"symbol":"PFE","date":"2026-10-31","price":0}"#).unwrap();
        assert!(map_daily_close(&z).is_none());
    }

    #[test]
    fn price_target_news_record_maps_to_price_target() {
        let v: serde_json::Value = serde_json::from_str(r#"{"symbol":"PFE","publishedDate":"2026-10-08T11:17:00.000Z","analystName":"Jane","analystCompany":"Cantor","priceTarget":28,"adjPriceTarget":28,"priceWhenPosted":24.9,"newsTitle":"PT Raised","newsURL":"u","newsPublisher":"StreetInsider","newsBaseURL":"streetinsider.com"}"#).unwrap();
        let t = map_price_target_news(&v, "PFE");
        assert_eq!(t.price_target, Some(28.0));
        assert_eq!(t.analyst_company.as_deref(), Some("Cantor"));
    }
}

#[cfg(test)]
mod pacing_tests {
    use super::*;

    const WINDOW: Duration = Duration::from_secs(60);

    #[test]
    fn calls_go_through_until_the_limit() {
        let mut sent = VecDeque::new();
        let t0 = Instant::now();
        for i in 0..3 {
            assert_eq!(pace_step(&mut sent, t0 + Duration::from_millis(i), 3, WINDOW), None);
        }
        assert_eq!(sent.len(), 3);
    }

    #[test]
    fn the_next_call_waits_for_the_oldest_to_age_out() {
        let mut sent = VecDeque::new();
        let t0 = Instant::now();
        for _ in 0..3 {
            pace_step(&mut sent, t0, 3, WINDOW);
        }
        let wait = pace_step(&mut sent, t0 + Duration::from_secs(20), 3, WINDOW);
        assert_eq!(wait, Some(Duration::from_secs(40)));
        assert_eq!(sent.len(), 3, "a refused call is not recorded");
    }

    #[test]
    fn calls_older_than_a_minute_free_their_slots() {
        let mut sent = VecDeque::new();
        let t0 = Instant::now();
        for _ in 0..3 {
            pace_step(&mut sent, t0, 3, WINDOW);
        }
        assert_eq!(pace_step(&mut sent, t0 + WINDOW, 3, WINDOW), None);
        assert_eq!(sent.len(), 1);
    }

    #[test]
    fn the_budget_stays_under_the_starter_plan() {
        assert!(FMP_CALLS_PER_MINUTE < 300);
    }
}
