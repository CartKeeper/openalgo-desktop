//! Yahoo Finance API client
//!
//! Provides real-time quotes, historical prices, options chains, and symbol search.
//! No API key required (unofficial endpoints, rate limited). quoteSummary also
//! needs a cookie and its "crumb" (it answers "Invalid Crumb" without them);
//! those are fetched once and shared by every client.

use std::time::{Duration, Instant};

use super::ProviderError;
use super::types::*;
use reqwest::{Client, StatusCode};

const YAHOO_SEARCH_URL: &str = "https://query2.finance.yahoo.com/v1/finance/search";
const YAHOO_CHART_URL: &str = "https://query2.finance.yahoo.com/v8/finance/chart";
const YAHOO_QUOTE_SUMMARY_URL: &str = "https://query2.finance.yahoo.com/v10/finance/quoteSummary";
/// Answers 404 but sets the A3 cookie the crumb belongs to.
const YAHOO_COOKIE_URL: &str = "https://fc.yahoo.com";
/// query2 first: query1 answered 429 to every crumb request when this was written (2026-12-02).
const YAHOO_CRUMB_URLS: [&str; 2] = [
    "https://query2.finance.yahoo.com/v1/test/getcrumb",
    "https://query1.finance.yahoo.com/v1/test/getcrumb",
];
const BROWSER_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";
/// A crumb is reused this long, then fetched fresh.
const SESSION_TTL: Duration = Duration::from_secs(6 * 60 * 60);

/// The cookie and crumb quoteSummary requires.
#[derive(Debug, Clone)]
struct YahooSession {
    cookie: String,
    crumb: String,
    fetched: Instant,
}

/// Shared by every `YahooClient` (callers build one per request).
static SESSION: tokio::sync::Mutex<Option<YahooSession>> = tokio::sync::Mutex::const_new(None);

/// A `Cookie` header from `Set-Cookie` values: each one's `name=value` part.
fn cookie_header<'a>(set_cookies: impl Iterator<Item = &'a str>) -> String {
    set_cookies
        .filter_map(|c| c.split(';').next())
        .map(str::trim)
        .filter(|c| c.contains('=') && !c.starts_with('='))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Yahoo Finance API client
pub struct YahooClient {
    client: Client,
}

impl YahooClient {
    /// Create a new Yahoo Finance client
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    /// Get real-time quotes for one or more symbols via v8 chart endpoint.
    ///
    /// Fetches symbols individually (Yahoo v8 chart is single-symbol) but with
    /// error tolerance — failed symbols are skipped so one bad ticker doesn't
    /// break the entire batch. Includes a small delay between requests to avoid
    /// rate limiting.
    pub async fn get_quotes(&self, symbols: &[&str]) -> Result<Vec<GenericQuote>, ProviderError> {
        let mut quotes = Vec::with_capacity(symbols.len());

        for (i, &symbol) in symbols.iter().enumerate() {
            // Small delay between requests to avoid Yahoo rate limiting
            if i > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }

            match self.fetch_single_quote(symbol).await {
                Ok(quote) => quotes.push(quote),
                Err(e) => {
                    tracing::warn!("Yahoo quote failed for {}: {}", symbol, e);
                    // Skip failed symbols — don't break the entire batch
                }
            }
        }

        if quotes.is_empty() && !symbols.is_empty() {
            return Err(ProviderError::Parse(format!(
                "No quote data returned for: {}",
                symbols.join(", ")
            )));
        }

        Ok(quotes)
    }

    /// Fetch a single symbol quote from the v8 chart endpoint
    async fn fetch_single_quote(&self, symbol: &str) -> Result<GenericQuote, ProviderError> {
        // range=1d: chartPreviousClose is then yesterday's close, so `change` is today's
        // move. (With a longer range it is the close before the range began.)
        let url = format!("{}/{}?range=1d&interval=1d", YAHOO_CHART_URL, symbol);

        let resp: serde_json::Value = self.client
            .get(&url)
            .header("User-Agent", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko)")
            .send()
            .await?
            .json()
            .await?;

        parse_chart_quote(symbol, &resp)
    }

    /// Search for symbols globally
    pub async fn search_symbols(&self, query: &str, limit: i32) -> Result<Vec<SymbolSearchResult>, ProviderError> {
        let url = format!(
            "{}?q={}&quotesCount={}&newsCount=0&enableFuzzyQuery=false",
            YAHOO_SEARCH_URL, query, limit
        );

        let resp: serde_json::Value = self.client
            .get(&url)
            .header("User-Agent", "Mozilla/5.0")
            .send()
            .await?
            .json()
            .await?;

        let quotes = resp["quotes"]
            .as_array()
            .ok_or_else(|| ProviderError::Parse("Invalid search response".to_string()))?;

        Ok(quotes.iter().map(|item| SymbolSearchResult {
            symbol: item["symbol"].as_str().unwrap_or("").to_string(),
            name: item["shortname"].as_str()
                .or(item["longname"].as_str())
                .unwrap_or("")
                .to_string(),
            exchange: item["exchange"].as_str().map(String::from),
            asset_type: item["quoteType"].as_str().map(String::from),
            exchange_display: item["exchDisp"].as_str().map(String::from),
        }).collect())
    }

    /// Get historical OHLCV data
    pub async fn get_historical(
        &self,
        symbol: &str,
        interval: &str,
        range: &str,
    ) -> Result<Vec<(String, f64, f64, f64, f64, i64)>, ProviderError> {
        let url = format!(
            "{}/{}?interval={}&range={}",
            YAHOO_CHART_URL, symbol, interval, range
        );

        let resp: serde_json::Value = self.client
            .get(&url)
            .header("User-Agent", "Mozilla/5.0")
            .send()
            .await?
            .json()
            .await?;

        parse_chart_bars(&resp)
    }

    /// A year of daily closes plus the current price and instrument type
    /// ("EQUITY", "ETF", ...), from one v8 chart request.
    pub async fn get_chart_facts(&self, symbol: &str) -> Result<ChartFacts, ProviderError> {
        let url = format!("{}/{}?interval=1d&range=1y", YAHOO_CHART_URL, symbol);
        let resp: serde_json::Value = self.client
            .get(&url)
            .header("User-Agent", "Mozilla/5.0")
            .send()
            .await?
            .json()
            .await?;

        let meta = &resp["chart"]["result"][0]["meta"];
        Ok(ChartFacts {
            price: meta["regularMarketPrice"].as_f64().filter(|p| *p > 0.0),
            instrument_type: meta["instrumentType"].as_str().map(String::from),
            closes: parse_chart_bars(&resp)?.into_iter().map(|bar| bar.4).collect(),
        })
    }

    /// Best-effort analyst target mean and analyst count. Returns `None` on any
    /// HTTP error, non-2xx status, parse failure, or missing field.
    pub async fn get_target_mean(&self, symbol: &str) -> Option<(f64, i32)> {
        let body = self.quote_summary(symbol, "financialData").await?;
        let fd = &body["quoteSummary"]["result"][0]["financialData"];
        let mean = fd["targetMeanPrice"]["raw"].as_f64()?;
        let count = fd["numberOfAnalystOpinions"]["raw"].as_i64()?;
        Some((mean, count as i32))
    }
}

impl YahooClient {
    /// One quoteSummary answer, sent with the shared cookie and crumb. A
    /// rejected crumb (401/403) is replaced once and the request retried.
    async fn quote_summary(&self, symbol: &str, modules: &str) -> Option<serde_json::Value> {
        let mut session = self.session(None).await?;
        for attempt in 0..2 {
            let resp = self
                .client
                .get(format!("{}/{}", YAHOO_QUOTE_SUMMARY_URL, symbol))
                .query(&[("modules", modules), ("crumb", session.crumb.as_str())])
                .header("User-Agent", BROWSER_UA)
                .header("Cookie", &session.cookie)
                .send()
                .await
                .ok()?;
            let status = resp.status();
            if (status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN) && attempt == 0 {
                tracing::info!("Yahoo quoteSummary {} for {}: fetching a new crumb", status, symbol);
                session = self.session(Some(&session.crumb)).await?;
                continue;
            }
            if !status.is_success() {
                tracing::warn!("Yahoo quoteSummary {} for {}", status, symbol);
                return None;
            }
            return resp.json().await.ok();
        }
        None
    }

    /// The shared session: the cached one while fresh, else a new one. With
    /// `rejected`, that crumb failed: a new one is fetched unless another
    /// request already replaced it.
    async fn session(&self, rejected: Option<&str>) -> Option<YahooSession> {
        let mut cached = SESSION.lock().await;
        if let Some(s) = cached.as_ref() {
            let fresh = s.fetched.elapsed() < SESSION_TTL;
            if fresh && rejected.is_none_or(|bad| bad != s.crumb) {
                return Some(s.clone());
            }
        }
        *cached = self.fetch_session().await;
        cached.clone()
    }

    async fn fetch_session(&self) -> Option<YahooSession> {
        let resp = match self.client.get(YAHOO_COOKIE_URL).header("User-Agent", BROWSER_UA).send().await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("Yahoo cookie request failed: {}", e);
                return None;
            }
        };
        let cookie = cookie_header(resp.headers().get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()));
        if cookie.is_empty() {
            tracing::warn!("Yahoo set no cookie ({})", resp.status());
            return None;
        }
        for url in YAHOO_CRUMB_URLS {
            let resp = match self.client.get(url).header("User-Agent", BROWSER_UA).header("Cookie", &cookie).send().await {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!("Yahoo crumb request failed: {}", e);
                    continue;
                }
            };
            let status = resp.status();
            let crumb = resp.text().await.unwrap_or_default().trim().to_string();
            // A refusal comes back as text ("Too Many Requests"), never as a crumb.
            if status.is_success() && !crumb.is_empty() && !crumb.contains(char::is_whitespace) {
                return Some(YahooSession { cookie, crumb, fetched: Instant::now() });
            }
            tracing::warn!("Yahoo crumb {} from {}", status, url);
        }
        None
    }
}

/// What `get_chart_facts` reads from one daily chart.
#[derive(Debug, Clone)]
pub struct ChartFacts {
    pub price: Option<f64>,
    pub instrument_type: Option<String>,
    /// Daily closes, oldest first.
    pub closes: Vec<f64>,
}

/// OHLCV bars from a v8 chart response, oldest first. A bar Yahoo left a price
/// out of is dropped, never kept with $0: a $0 close reads as a crash to every
/// indicator and to callers that take the last close as the current price.
///
/// The one exception is the latest bar. Yahoo leaves its close empty (seen during
/// and after the session) while reporting the price in `meta.regularMarketPrice`.
/// When that price was stamped at or after the bar opened, it is the bar's close.
fn parse_chart_bars(
    resp: &serde_json::Value,
) -> Result<Vec<(String, f64, f64, f64, f64, i64)>, ProviderError> {
    let result = &resp["chart"]["result"][0];
    let timestamps = result["timestamp"].as_array()
        .ok_or_else(|| ProviderError::Parse("No timestamp data".to_string()))?;
    let quote = &result["indicators"]["quote"][0];
    let price_at = |field: &str, i: usize| {
        quote[field].get(i).and_then(|v| v.as_f64()).filter(|p| *p > 0.0)
    };

    let meta = &result["meta"];
    let market_price = meta["regularMarketPrice"].as_f64().filter(|p| *p > 0.0);
    let market_time = meta["regularMarketTime"].as_i64();
    let last = timestamps.len().saturating_sub(1);

    let mut bars = Vec::with_capacity(timestamps.len());
    for (i, ts) in timestamps.iter().enumerate() {
        let timestamp = ts.as_i64().unwrap_or(0);
        let (Some(open), Some(high), Some(low)) =
            (price_at("open", i), price_at("high", i), price_at("low", i))
        else {
            continue;
        };
        let close = match price_at("close", i) {
            Some(close) => close,
            None if i == last && market_time.is_some_and(|t| t >= timestamp) => {
                match market_price {
                    Some(price) => price,
                    None => continue,
                }
            }
            None => continue,
        };
        let volume = quote["volume"].get(i).and_then(|v| v.as_i64()).unwrap_or(0);
        let dt = chrono::DateTime::from_timestamp(timestamp, 0)
            .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
            .unwrap_or_default();

        bars.push((dt, open, high, low, close, volume));
    }

    Ok(bars)
}

/// One quote from a v8 chart response. A symbol Yahoo has no price for (delisted,
/// or a data gap) is an error, never a $0 quote: callers skip it as "no quote".
fn parse_chart_quote(symbol: &str, resp: &serde_json::Value) -> Result<GenericQuote, ProviderError> {
    let result = resp["chart"]["result"]
        .as_array()
        .and_then(|a| a.first())
        .ok_or_else(|| ProviderError::Parse(format!("No data for {}", symbol)))?;

    let meta = &result["meta"];
    let price = meta["regularMarketPrice"]
        .as_f64()
        .filter(|p| *p > 0.0)
        .ok_or_else(|| ProviderError::Parse(format!("No price for {}", symbol)))?;
    let prev_close = meta["chartPreviousClose"].as_f64()
        .or_else(|| meta["previousClose"].as_f64());

    let (change, change_pct) = if let Some(pc) = prev_close {
        if pc > 0.0 {
            let c = price - pc;
            (Some(c), Some(c / pc * 100.0))
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    Ok(GenericQuote {
        symbol: meta["symbol"].as_str().unwrap_or(symbol).to_string(),
        name: meta["longName"].as_str()
            .or_else(|| meta["shortName"].as_str())
            .map(String::from),
        exchange: meta["exchangeName"].as_str()
            .or_else(|| meta["fullExchangeName"].as_str())
            .map(String::from),
        currency: meta["currency"].as_str().map(String::from),
        price,
        change,
        change_percent: change_pct,
        open: None,
        high: meta["regularMarketDayHigh"].as_f64(),
        low: meta["regularMarketDayLow"].as_f64(),
        previous_close: prev_close,
        volume: meta["regularMarketVolume"].as_i64(),
        market_cap: None,
        pe_ratio: None,
        fifty_two_week_high: meta["fiftyTwoWeekHigh"].as_f64(),
        fifty_two_week_low: meta["fiftyTwoWeekLow"].as_f64(),
        timestamp: Some(chrono::Utc::now().to_rfc3339()),
    })
}

#[cfg(test)]
mod chart_quote_tests {
    use super::*;

    #[test]
    fn change_is_against_the_previous_close() {
        let resp = serde_json::json!({"chart": {"result": [{"meta": {
            "symbol": "NVDA", "regularMarketPrice": 176.12, "chartPreviousClose": 168.8
        }}]}});
        let q = parse_chart_quote("NVDA", &resp).unwrap();
        assert_eq!(q.price, 176.12);
        assert_eq!(q.previous_close, Some(168.8));
        assert!((q.change_percent.unwrap() - (176.12 - 168.8) / 168.8 * 100.0).abs() < 1e-9);
    }

    #[test]
    fn a_symbol_with_no_price_is_no_quote_not_zero() {
        let resp = serde_json::json!({"chart": {"result": [{"meta": {
            "symbol": "CPRX", "exchangeName": "NGM"
        }}]}});
        assert!(parse_chart_quote("CPRX", &resp).is_err());
        let zero = serde_json::json!({"chart": {"result": [{"meta": {"regularMarketPrice": 0.0}}]}});
        assert!(parse_chart_quote("X", &zero).is_err());
    }

    #[test]
    fn no_result_is_an_error() {
        let resp = serde_json::json!({"chart": {"result": null, "error": {"code": "Not Found"}}});
        assert!(parse_chart_quote("ZZZZ", &resp).is_err());
    }
}

#[cfg(test)]
mod chart_bars_tests {
    use super::*;

    /// Two NVDA daily bars as Yahoo sent them on 2026-12-01: the latest has its
    /// open, high, low and volume but no close; the price is only in `meta`.
    fn nvda(close_today: serde_json::Value, market_time: i64) -> serde_json::Value {
        serde_json::json!({"chart": {"result": [{
            "meta": {"regularMarketPrice": 156.67, "regularMarketTime": market_time},
            "timestamp": [1796049000_i64, 1796135400_i64],
            "indicators": {"quote": [{
                "open": [147.32, 157.10],
                "high": [153.47, 159.98],
                "low": [146.88, 155.57],
                "close": [152.55, close_today],
                "volume": [282858200_i64, 232233063_i64]
            }]}
        }]}})
    }

    #[test]
    fn the_latest_bar_with_no_close_takes_the_market_price_not_zero() {
        let bars = parse_chart_bars(&nvda(serde_json::Value::Null, 1796158800)).unwrap();
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[1].4, 156.67);
        assert_eq!(bars[1].1, 157.10);
        assert_eq!(bars[0].4, 152.55);
    }

    #[test]
    fn a_close_yahoo_sent_is_kept_as_is() {
        let bars = parse_chart_bars(&nvda(serde_json::json!(156.40), 1796158800)).unwrap();
        assert_eq!(bars[1].4, 156.40);
    }

    #[test]
    fn a_market_price_from_before_the_latest_bar_is_not_its_close() {
        // Stamped before the latest bar opened: it belongs to an earlier bar.
        let bars = parse_chart_bars(&nvda(serde_json::Value::Null, 1796049000)).unwrap();
        assert_eq!(bars.len(), 1);
        assert_eq!(bars[0].4, 152.55);
    }

    #[test]
    fn an_older_bar_missing_a_price_is_dropped_never_zero() {
        let resp = serde_json::json!({"chart": {"result": [{
            "meta": {"regularMarketPrice": 101.0, "regularMarketTime": 300_i64},
            "timestamp": [100_i64, 200_i64, 300_i64],
            "indicators": {"quote": [{
                "open": [99.0, 100.0, 101.0],
                "high": [99.5, null, 101.5],
                "low": [98.5, 99.0, 100.5],
                "close": [99.2, null, 101.2],
                "volume": [10_i64, null, 12_i64]
            }]}
        }]}});
        let bars = parse_chart_bars(&resp).unwrap();
        assert_eq!(bars.iter().map(|b| b.4).collect::<Vec<_>>(), vec![99.2, 101.2]);
        assert!(bars.iter().all(|b| b.1 > 0.0 && b.2 > 0.0 && b.3 > 0.0 && b.4 > 0.0));
    }

    #[test]
    fn no_timestamps_is_an_error() {
        let resp = serde_json::json!({"chart": {"result": [{"meta": {}}]}});
        assert!(parse_chart_bars(&resp).is_err());
    }
}

#[cfg(test)]
mod crumb_tests {
    use super::*;

    #[test]
    fn the_cookie_header_keeps_each_name_and_value() {
        let set = [
            "A3=d=AQAB&S=AQAA; Expires=Thu, 02 Dec 2027 10:00:00 GMT; Domain=.yahoo.com; Secure; HttpOnly",
            "B=xyz; Path=/",
            "; junk",
        ];
        assert_eq!(cookie_header(set.into_iter()), "A3=d=AQAB&S=AQAA; B=xyz");
    }

    /// Live (Yahoo, free): `cargo test --lib live_yahoo_target -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_yahoo_target_with_crumb() {
        let yahoo = YahooClient::new(Client::new());
        let (mean, count) = yahoo.get_target_mean("NVDA").await.expect("NVDA target");
        println!("NVDA mean target {mean} from {count} analysts");
        assert!(mean > 0.0 && count > 0);
        let crumb = SESSION.lock().await.as_ref().map(|s| s.crumb.clone()).expect("session kept");
        // The second lookup reuses the session.
        assert!(yahoo.get_target_mean("AAPL").await.is_some());
        assert_eq!(SESSION.lock().await.as_ref().map(|s| s.crumb.clone()), Some(crumb));
    }
}
