//! Data Equibles and FMP both have, read in the order Jason chose
//! (docs/superpowers/specs/2026-12-01-equibles-provider-design.md).
//!
//! Equibles first, FMP backup, where Equibles is as good or better: daily
//! prices, insider trades, congress trades by member (and by stock, which only
//! Equibles has), ETF holdings. Each answer is converted to the type the FMP
//! client returns, so screens and AI features read it unchanged, and comes
//! with the source that answered. When Equibles was asked and FMP had to
//! answer, the fallback is counted for the usage line on Data Providers.

use crate::providers::equibles::EquiblesError;
use crate::providers::fmp::FmpClient;
use crate::providers::types::{CongressionalTrade, DailyClose, EtfHolding, InsiderTrade};
use crate::providers::ProviderError;
use crate::services::equibles_service::Equibles;
use chrono::{Duration, NaiveDate};
use serde_json::Value;
use tracing::{info, warn};

/// Which provider answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Equibles,
    Fmp,
}

impl Source {
    pub fn as_str(&self) -> &'static str {
        match self {
            Source::Equibles => "equibles",
            Source::Fmp => "fmp",
        }
    }
}

/// An answer and the provider it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Sourced<T> {
    pub data: T,
    pub source: Source,
}

/// FMP answers after Equibles could not: count it when Equibles was asked.
async fn fmp_backup<T, F>(eq: Option<&Equibles>, what: &str, symbol: &str, fetch: F) -> Result<Sourced<T>, ProviderError>
where
    F: std::future::Future<Output = Result<T, ProviderError>>,
{
    let data = fetch.await?;
    if let Some(eq) = eq {
        eq.record_fallback();
        info!("{what} for {symbol}: FMP answered (Equibles could not)");
    }
    Ok(Sourced { data, source: Source::Fmp })
}

fn no_fmp() -> ProviderError {
    ProviderError::NoApiKey("FMP".to_string())
}

pub(crate) fn warn_equibles(what: &str, symbol: &str, err: &EquiblesError) {
    match err {
        EquiblesError::NotFound(_) => info!("{what} for {symbol}: Equibles has none ({err})"),
        _ => warn!("{what} for {symbol}: Equibles failed: {err}"),
    }
}

pub(crate) fn rows(body: &Value) -> &[Value] {
    body["data"].as_array().map(Vec::as_slice).unwrap_or(&[])
}

pub(crate) fn opt_str(v: &Value) -> Option<String> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

// ---------- Daily prices ----------

/// One window per symbol per day serves every caller's range (75 days for a
/// ride, 365 for a comparison, 400 for a dossier): about 500 trading days.
const PRICE_WINDOW_DAYS: i64 = 725;
const PRICE_WINDOW_BARS: &str = "500";

/// Equibles `/stocks/{t}/prices` rows (newest first) as closes, oldest first,
/// within `from..=to`.
pub fn map_closes(body: &Value, from: &str, to: &str) -> Vec<DailyClose> {
    let mut closes: Vec<DailyClose> = rows(body)
        .iter()
        .filter_map(|r| {
            let date = r["date"].as_str()?.get(..10)?.to_string();
            let close = r["close"].as_f64().filter(|c| *c > 0.0)?;
            (date.as_str() >= from && date.as_str() <= to).then(|| DailyClose { date, close, volume: r["volume"].as_i64() })
        })
        .collect();
    closes.sort_by(|a, b| a.date.cmp(&b.date));
    closes
}

/// Daily closes from `from` to `to` (`yyyy-mm-dd`), oldest first: Equibles,
/// then FMP. An error means neither answered; callers may then try Yahoo.
pub async fn daily_closes(
    eq: Option<&Equibles>,
    fmp: Option<&FmpClient>,
    symbol: &str,
    from: &str,
    to: &str,
) -> Result<Sourced<Vec<DailyClose>>, ProviderError> {
    if let Some(eq) = eq {
        let window_start = eq.today() - Duration::days(PRICE_WINDOW_DAYS);
        let covered = NaiveDate::parse_from_str(from, "%Y-%m-%d").map(|f| f >= window_start).unwrap_or(false);
        if covered {
            let query = [("startDate", window_start.format("%Y-%m-%d").to_string()), ("limit", PRICE_WINDOW_BARS.to_string())];
            match eq.get(&format!("/stocks/{}/prices", symbol.to_uppercase()), &query, Duration::hours(6)).await {
                Ok(f) => {
                    let closes = map_closes(&f.body, from, to);
                    if !closes.is_empty() {
                        return Ok(Sourced { data: closes, source: Source::Equibles });
                    }
                    info!("daily closes for {symbol}: Equibles has none from {from} to {to}");
                }
                Err(e) => warn_equibles("daily closes", symbol, &e),
            }
        } else {
            info!("daily closes for {symbol}: {from} is older than Equibles' window, asking FMP");
        }
    }
    let fmp = fmp.ok_or_else(no_fmp)?;
    fmp_backup(eq, "daily closes", symbol, fmp.get_daily_closes(symbol, from, to)).await
}

// ---------- Insider trades ----------

/// Equibles `/stocks/{t}/insider-transactions` rows as insider trades.
pub fn map_insider_trades(body: &Value, symbol: &str) -> Vec<InsiderTrade> {
    rows(body)
        .iter()
        .map(|r| InsiderTrade {
            symbol: symbol.to_uppercase(),
            filing_date: opt_str(&r["filingDate"]),
            transaction_date: opt_str(&r["transactionDate"]),
            reporting_name: opt_str(&r["insiderName"]),
            transaction_type: opt_str(&r["transactionType"]),
            securities_owned: r["sharesOwnedAfter"].as_f64(),
            securities_transacted: r["shares"].as_f64(),
            price: r["pricePerShare"].as_f64(),
            type_of_owner: opt_str(&r["role"]),
            form_type: None,
            link: None,
        })
        .collect()
}

/// A company's insider transactions (Forms 4 and 5), newest first: Equibles, then FMP.
pub async fn insider_trades(
    eq: Option<&Equibles>,
    fmp: Option<&FmpClient>,
    symbol: &str,
    limit: i32,
) -> Result<Sourced<Vec<InsiderTrade>>, ProviderError> {
    if let Some(eq) = eq {
        let path = format!("/stocks/{}/insider-transactions", symbol.to_uppercase());
        match eq.get(&path, &[("limit", limit.clamp(1, 100).to_string())], Duration::days(1)).await {
            Ok(f) => return Ok(Sourced { data: map_insider_trades(&f.body, symbol), source: Source::Equibles }),
            Err(e) => warn_equibles("insider trades", symbol, &e),
        }
    }
    let fmp = fmp.ok_or_else(no_fmp)?;
    fmp_backup(eq, "insider trades", symbol, fmp.get_insider_trading(symbol, limit)).await
}

// ---------- Congress trades ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chamber {
    Senate,
    House,
}

impl Chamber {
    fn equibles_position(&self) -> &'static str {
        match self {
            Chamber::Senate => "Senator",
            Chamber::House => "Representative",
        }
    }
}

/// `$1,001 - $15,000`, as FMP writes a disclosed range.
fn dollars(n: i64) -> String {
    let digits = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{}${}", if n < 0 { "-" } else { "" }, out)
}

fn amount_range(from: Option<i64>, to: Option<i64>) -> Option<String> {
    match (from, to) {
        (Some(f), Some(t)) => Some(format!("{} - {}", dollars(f), dollars(t))),
        (Some(f), None) => Some(format!("Over {}", dollars(f))),
        (None, Some(t)) => Some(format!("Up to {}", dollars(t))),
        (None, None) => None,
    }
}

/// Equibles `/congress/trades` rows as congressional trades.
pub fn map_congress_trades(body: &Value) -> Vec<CongressionalTrade> {
    rows(body)
        .iter()
        .map(|r| {
            let name = opt_str(&r["memberName"]);
            let (first_name, last_name) = match name.as_deref().and_then(|n| n.rsplit_once(' ')) {
                Some((first, last)) => (Some(first.to_string()), Some(last.to_string())),
                None => (None, name.clone()),
            };
            CongressionalTrade {
                date_received: opt_str(&r["filingDate"]),
                transaction_date: opt_str(&r["transactionDate"]),
                owner: opt_str(&r["ownerType"]),
                asset_description: opt_str(&r["assetName"]),
                asset_type: opt_str(&r["assetType"]),
                amount: amount_range(r["amountFrom"].as_i64(), r["amountTo"].as_i64()),
                transaction_type: opt_str(&r["transactionType"]),
                comment: None,
                link: None,
                first_name,
                last_name,
                office: name,
                district: None,
                ticker: opt_str(&r["ticker"]),
                cap_gains_over_200: None,
            }
        })
        .collect()
}

/// The id of the first member of `chamber` matching `name`.
async fn member_id(eq: &Equibles, name: &str, chamber: Chamber) -> Result<String, EquiblesError> {
    let query = [("query", name.to_string()), ("position", chamber.equibles_position().to_string()), ("limit", "5".to_string())];
    let found = eq.get("/congress/members", &query, Duration::days(30)).await?;
    rows(&found.body)
        .first()
        .and_then(|m| m["id"].as_str())
        .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .map(str::to_string)
        .ok_or_else(|| EquiblesError::NotFound(format!("no {} named {}", chamber.equibles_position(), name)))
}

/// One member's disclosed trades, newest first: Equibles, then FMP.
pub async fn congress_trades_by_member(
    eq: Option<&Equibles>,
    fmp: Option<&FmpClient>,
    name: &str,
    chamber: Chamber,
) -> Result<Sourced<Vec<CongressionalTrade>>, ProviderError> {
    if let Some(eq) = eq {
        let found = async {
            let id = member_id(eq, name, chamber).await?;
            eq.get("/congress/trades", &[("memberId", id), ("limit", "50".to_string())], Duration::days(1)).await
        }
        .await;
        match found {
            Ok(f) => return Ok(Sourced { data: map_congress_trades(&f.body), source: Source::Equibles }),
            Err(e) => warn_equibles("congress trades", name, &e),
        }
    }
    let fmp = fmp.ok_or_else(no_fmp)?;
    match chamber {
        Chamber::Senate => fmp_backup(eq, "congress trades", name, fmp.get_senate_trades_by_name(name)).await,
        Chamber::House => fmp_backup(eq, "congress trades", name, fmp.get_house_trades_by_name(name)).await,
    }
}

/// Trades members of Congress disclosed in one stock, newest first. Only
/// Equibles has this.
pub async fn congress_trades_by_ticker(eq: Option<&Equibles>, symbol: &str, limit: i32) -> Result<Sourced<Vec<CongressionalTrade>>, ProviderError> {
    let eq = eq.ok_or_else(|| ProviderError::NoApiKey("Equibles".to_string()))?;
    let query = [("ticker", symbol.to_uppercase()), ("limit", limit.clamp(1, 100).to_string())];
    let f = eq.get("/congress/trades", &query, Duration::days(1)).await?;
    Ok(Sourced { data: map_congress_trades(&f.body), source: Source::Equibles })
}

// ---------- ETF holdings ----------

/// Equibles `/etfs/{t}/holdings` rows as ETF holdings, with the filing date they are as of.
pub fn map_etf_holdings(body: &Value) -> (Vec<EtfHolding>, Option<String>) {
    let holdings = rows(body)
        .iter()
        .map(|r| EtfHolding {
            asset: opt_str(&r["ticker"]),
            name: opt_str(&r["name"]),
            shares: r["balance"].as_f64(),
            weight: r["percentOfNetAssets"].as_f64(),
            market_value: r["valueUsd"].as_f64(),
        })
        .collect();
    (holdings, opt_str(&body["reportPeriodDate"]))
}

/// An ETF's largest holdings: Equibles (as of its latest SEC N-PORT report), then FMP.
/// The date is the report the Equibles holdings are as of.
pub async fn etf_holdings(
    eq: Option<&Equibles>,
    fmp: Option<&FmpClient>,
    symbol: &str,
) -> Result<Sourced<(Vec<EtfHolding>, Option<String>)>, ProviderError> {
    if let Some(eq) = eq {
        let path = format!("/etfs/{}/holdings", symbol.to_uppercase());
        match eq.get(&path, &[("limit", "50".to_string())], Duration::days(7)).await {
            Ok(f) => return Ok(Sourced { data: map_etf_holdings(&f.body), source: Source::Equibles }),
            Err(e) => warn_equibles("ETF holdings", symbol, &e),
        }
    }
    let fmp = fmp.ok_or_else(no_fmp)?;
    let Sourced { data, source } = fmp_backup(eq, "ETF holdings", symbol, fmp.get_etf_holdings(symbol)).await?;
    Ok(Sourced { data: (data, None), source })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/../tests/fixtures/equibles/{}.json", env!("CARGO_MANIFEST_DIR"), name);
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
    }

    #[test]
    fn closes_come_oldest_first_inside_the_range() {
        let closes = map_closes(&fixture("prices"), "2026-11-26", "2026-12-01");
        let dates: Vec<&str> = closes.iter().map(|c| c.date.as_str()).collect();
        assert!(dates.windows(2).all(|w| w[0] < w[1]), "{dates:?}");
        let last = closes.last().unwrap();
        assert_eq!((last.date.as_str(), last.close, last.volume), ("2026-12-01", 156.67, Some(233020762)));
        assert_eq!(closes.iter().find(|c| c.date == "2026-11-30").unwrap().close, 152.55);
        assert!(map_closes(&fixture("prices"), "2026-12-01", "2026-12-01").len() == 1);
        assert!(map_closes(&fixture("prices"), "2027-01-01", "2027-02-01").is_empty());
    }

    #[test]
    fn insider_rows_keep_who_what_and_how_much() {
        let trades = map_insider_trades(&fixture("insider_transactions"), "nvda");
        let t = &trades[0];
        assert_eq!(t.symbol, "NVDA");
        assert_eq!(t.reporting_name.as_deref(), Some("Teter Timothy S."));
        assert_eq!(t.type_of_owner.as_deref(), Some("EVP, General Counsel and Sec"));
        assert_eq!(t.transaction_type.as_deref(), Some("Sell"));
        assert_eq!((t.securities_transacted, t.securities_owned, t.price), (Some(1434.0), Some(2686226.0), Some(146.0298)));
        assert_eq!((t.transaction_date.as_deref(), t.filing_date.as_deref()), (Some("2026-11-19"), Some("2026-11-23")));
    }

    #[test]
    fn congress_rows_fill_what_the_congress_page_shows() {
        let trades = map_congress_trades(&fixture("congress_trades"));
        let t = &trades[0];
        assert_eq!(t.office.as_deref(), Some("Rand Paul"));
        assert_eq!((t.first_name.as_deref(), t.last_name.as_deref()), (Some("Rand"), Some("Paul")));
        assert_eq!(t.amount.as_deref(), Some("$1,001 - $15,000"));
        assert_eq!(t.transaction_type.as_deref(), Some("Purchase"));
        assert_eq!(t.ticker.as_deref(), Some("NVDA"));
        assert_eq!(t.asset_description.as_deref(), Some("NVIDIA Corporation - Common Stock"));
        assert_eq!((t.date_received.as_deref(), t.transaction_date.as_deref()), (Some("2026-11-25"), Some("2026-11-09")));
        assert_eq!(t.owner.as_deref(), Some("Self"));
    }

    #[test]
    fn disclosed_ranges_read_like_fmp() {
        assert_eq!(amount_range(Some(1001), Some(15000)).as_deref(), Some("$1,001 - $15,000"));
        assert_eq!(amount_range(Some(50_000_001), None).as_deref(), Some("Over $50,000,001"));
        assert_eq!(amount_range(None, None), None);
        assert_eq!(dollars(250000), "$250,000");
        assert_eq!(dollars(999), "$999");
    }

    /// Live: one Equibles request for a two-year price window, then two
    /// different ranges cut from it at no cost.
    /// `EQUIBLES_API_KEY=eq_… cargo test --lib live_daily_closes -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_daily_closes() {
        let key = std::env::var("EQUIBLES_API_KEY").expect("EQUIBLES_API_KEY");
        let dir = tempfile::tempdir().unwrap();
        let sqlite = std::sync::Arc::new(crate::db::sqlite::SqliteDb::new(&dir.path().join("live.db")).unwrap());
        let clock: std::sync::Arc<dyn crate::clock::Clock> = std::sync::Arc::new(crate::clock::SystemClock);
        let eq = Equibles::new(crate::providers::equibles::EquiblesClient::new(reqwest::Client::new(), key), sqlite.clone(), clock.clone());
        let today = eq.today();
        let d = |days: i64| (today - Duration::days(days)).format("%Y-%m-%d").to_string();

        let ride = daily_closes(Some(&eq), None, "NVDA", &d(75), &d(0)).await.unwrap();
        let dossier = daily_closes(Some(&eq), None, "NVDA", &d(400), &d(0)).await.unwrap();
        println!("75 days: {} bars {}..{}", ride.data.len(), ride.data[0].date, ride.data.last().unwrap().date);
        println!("400 days: {} bars {}..{}", dossier.data.len(), dossier.data[0].date, dossier.data.last().unwrap().date);
        assert_eq!((ride.source, dossier.source), (Source::Equibles, Source::Equibles));
        assert!(ride.data.len() >= 45 && dossier.data.len() >= 250, "{} {}", ride.data.len(), dossier.data.len());

        let usage = crate::services::equibles_service::usage_today(&sqlite, clock.as_ref()).unwrap();
        println!("usage: {usage:?}");
        assert_eq!((usage.requests, usage.cache_hits), (1, 1), "one window served both ranges");
    }

    #[test]
    fn etf_holdings_keep_weight_value_and_their_report_date() {
        let (h, as_of) = map_etf_holdings(&fixture("etf_holdings"));
        assert_eq!(as_of.as_deref(), Some("2026-09-30"));
        assert_eq!(h[0].asset.as_deref(), Some("NVDA"));
        assert_eq!(h[0].weight, Some(8.380082966176));
        assert_eq!(h[0].market_value, Some(67812984164.3));
        assert_eq!(h[0].shares, Some(296930485.0));
    }
}
