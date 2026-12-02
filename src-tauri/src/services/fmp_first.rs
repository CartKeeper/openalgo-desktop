//! Data FMP has more of, read FMP first with Equibles as its backup (decided
//! 2026-12-02; docs/superpowers/specs/2026-12-01-equibles-provider-design.md):
//! company profile, the three statements, key metrics and ratios, analyst
//! estimates, earnings transcripts, ETF info, the economic, earnings and IPO
//! calendars, index lists and the screener.
//!
//! Equibles answers only when FMP fails or has nothing, and only when it can
//! honor the whole request. Where an empty answer is a real one (a stock is
//! not an ETF, a date range has no events, a screen has no matches), FMP's
//! empty answer is final and Equibles is asked only when FMP fails (a screen filtering by beta, which Equibles cannot,
//! is left to FMP's error). Its answers are converted to FMP's types and keys
//! with the fields Equibles has; the rest stay empty, never guessed.

use crate::providers::equibles::EquiblesError;
use crate::providers::fmp::FmpClient;
use crate::providers::types::{
    AnalystEstimate, CompanyProfile, EarningsCalendarEvent, EarningsCallTranscript, EconomicEvent, EtfInfo,
    IndexConstituent, IpoCalendarEvent, ScreenerFilters, ScreenerResult,
};
use crate::providers::ProviderError;
use crate::services::equibles_service::Equibles;
use crate::services::market_data::{opt_str, rows, warn_equibles, Source, Sourced};
use chrono::{Duration, NaiveDate};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::future::Future;
use tracing::{info, warn};

/// FMP's answer if usable, else Equibles' (`Ok(None)`: it cannot answer this
/// request), else FMP's empty answer or its error.
async fn fmp_first<'a, T, B>(
    eq: Option<&'a Equibles>,
    what: &str,
    subject: &str,
    fmp_result: Option<Result<T, ProviderError>>,
    usable: impl Fn(&T) -> bool,
    backup: impl FnOnce(&'a Equibles) -> B,
) -> Result<Sourced<T>, ProviderError>
where
    B: Future<Output = Result<Option<T>, EquiblesError>>,
{
    let (mut fmp_empty, mut fmp_err) = (None, None);
    match fmp_result {
        Some(Ok(data)) if usable(&data) => return Ok(Sourced { data, source: Source::Fmp }),
        Some(Ok(data)) => fmp_empty = Some(data),
        Some(Err(e)) => {
            warn!("{what} for {subject}: FMP failed: {e}");
            fmp_err = Some(e);
        }
        None => {}
    }
    if let Some(eq) = eq {
        match backup(eq).await {
            Ok(Some(data)) => {
                info!("{what} for {subject}: Equibles answered (FMP could not)");
                return Ok(Sourced { data, source: Source::Equibles });
            }
            Ok(None) => info!("{what} for {subject}: Equibles cannot answer this request"),
            Err(e) => warn_equibles(what, subject, &e),
        }
    }
    if let Some(data) = fmp_empty {
        return Ok(Sourced { data, source: Source::Fmp });
    }
    Err(fmp_err.unwrap_or_else(|| ProviderError::NoApiKey("FMP".to_string())))
}

/// The ticker for an Equibles path, or `None` when it is not a plain ticker.
fn ticker(symbol: &str) -> Option<String> {
    let t = symbol.trim().to_uppercase();
    (!t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))).then_some(t)
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn date10(v: &Value) -> Option<String> {
    v.as_str().and_then(|s| s.get(..10)).map(str::to_string)
}

// ---------- Company profile ----------

/// Equibles `/stocks/{t}` as a profile: name, sector, industry, website,
/// description and currency. It has no market cap, price, beta, CEO,
/// employees, IPO date or logo.
pub fn map_profile(body: &Value) -> Option<CompanyProfile> {
    Some(CompanyProfile {
        symbol: opt_str(&body["ticker"])?,
        company_name: opt_str(&body["companyName"])?,
        exchange: opt_str(&body["market"]).unwrap_or_default(),
        industry: opt_str(&body["industry"]),
        sector: opt_str(&body["sector"]),
        country: None,
        market_cap: None,
        description: opt_str(&body["description"]),
        website: opt_str(&body["website"]),
        ceo: None,
        employees: None,
        ipo_date: None,
        currency: opt_str(&body["currency"]),
        price: None,
        beta: None,
        volume_avg: None,
        last_dividend: None,
        image: None,
    })
}

pub async fn company_profile(
    eq: Option<&Equibles>,
    fmp: Option<&FmpClient>,
    symbol: &str,
) -> Result<Sourced<Option<CompanyProfile>>, ProviderError> {
    let fmp_result = match fmp {
        Some(f) => Some(f.get_company_profile(symbol).await),
        None => None,
    };
    fmp_first(eq, "company profile", symbol, fmp_result, |p| p.is_some(), |eq| async move {
        let Some(t) = ticker(symbol) else { return Ok(None) };
        let f = eq.get(&format!("/stocks/{t}"), &[], Duration::days(7)).await?;
        Ok(map_profile(&f.body).map(Some))
    })
    .await
}

// ---------- Statements ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Statement {
    Income,
    Balance,
    CashFlow,
}

impl Statement {
    fn path(&self) -> &'static str {
        match self {
            Statement::Income => "income",
            Statement::Balance => "balance",
            Statement::CashFlow => "cashflow",
        }
    }

    /// Equibles line item → FMP key, and whether FMP reports it as an outflow
    /// (a negative number) where Equibles states it as a positive amount.
    fn keys(&self) -> &'static [(&'static str, &'static str, bool)] {
        match self {
            Statement::Income => &[
                ("Revenue", "revenue", false),
                ("Cost of Revenue", "costOfRevenue", false),
                ("Gross Profit", "grossProfit", false),
                ("Research & Development", "researchAndDevelopmentExpenses", false),
                ("Selling, General & Administrative", "sellingGeneralAndAdministrativeExpenses", false),
                ("Total Operating Expenses", "operatingExpenses", false),
                ("Operating Income", "operatingIncome", false),
                ("Interest Expense", "interestExpense", false),
                ("Interest Income", "interestIncome", false),
                ("Pretax Income", "incomeBeforeTax", false),
                ("Income Tax", "incomeTaxExpense", false),
                ("Net Income", "netIncome", false),
                ("EPS (Basic)", "eps", false),
                ("EPS (Diluted)", "epsDiluted", false),
                ("Shares Outstanding (Basic Avg)", "weightedAverageShsOut", false),
                ("Shares Outstanding (Diluted Avg)", "weightedAverageShsOutDil", false),
            ],
            Statement::Balance => &[
                ("Cash & Cash Equivalents", "cashAndCashEquivalents", false),
                ("Accounts Receivable", "accountsReceivables", false),
                ("Inventory", "inventory", false),
                ("Total Current Assets", "totalCurrentAssets", false),
                ("Property, Plant & Equipment (Net)", "propertyPlantEquipmentNet", false),
                ("Goodwill", "goodwill", false),
                ("Intangible Assets (Net)", "intangibleAssets", false),
                ("Total Assets", "totalAssets", false),
                ("Accounts Payable", "accountPayables", false),
                ("Short-Term Debt", "shortTermDebt", false),
                ("Total Current Liabilities", "totalCurrentLiabilities", false),
                ("Long-Term Debt", "longTermDebt", false),
                ("Total Liabilities", "totalLiabilities", false),
                ("Retained Earnings", "retainedEarnings", false),
                ("Total Stockholders' Equity", "totalStockholdersEquity", false),
                ("Total Liabilities & Equity", "totalLiabilitiesAndTotalEquity", false),
            ],
            Statement::CashFlow => &[
                ("Net Income", "netIncome", false),
                ("Depreciation & Amortization", "depreciationAndAmortization", false),
                ("Share-Based Compensation", "stockBasedCompensation", false),
                ("Operating Cash Flow", "operatingCashFlow", false),
                ("Capital Expenditures", "capitalExpenditure", true),
                ("Investing Cash Flow", "netCashProvidedByInvestingActivities", false),
                ("Share Repurchases", "commonStockRepurchased", true),
                ("Dividends Paid", "netDividendsPaid", true),
                ("Financing Cash Flow", "netCashProvidedByFinancingActivities", false),
                ("Net Change in Cash", "netChangeInCash", false),
            ],
        }
    }
}

/// One Equibles statement (one fiscal period) as an FMP-keyed row.
pub fn statement_row(kind: Statement, body: &Value) -> Option<Value> {
    let items = rows(body);
    let date = items.iter().find_map(|r| date10(&r["periodEnd"]))?;
    let mut row = Map::new();
    row.insert("date".into(), json!(date));
    row.insert("symbol".into(), body["ticker"].clone());
    row.insert("period".into(), body["fiscalPeriod"].clone());
    row.insert("fiscalYear".into(), json!(body["fiscalYear"].as_i64().map(|y| y.to_string())));
    row.insert("source".into(), json!("equibles"));
    for (line, key, outflow) in kind.keys() {
        if let Some(v) = items.iter().find(|r| r["lineItem"].as_str() == Some(line)).and_then(|r| num(&r["value"])) {
            row.insert((*key).into(), json!(if *outflow { -v.abs() } else { v }));
        }
    }
    if kind == Statement::CashFlow {
        // FMP's free cash flow: operating cash flow plus (negative) capital expenditure.
        if let (Some(ocf), Some(capex)) = (row.get("operatingCashFlow").and_then(Value::as_f64), row.get("capitalExpenditure").and_then(Value::as_f64)) {
            row.insert("freeCashFlow".into(), json!(ocf + capex));
        }
    }
    Some(Value::Object(row))
}

/// The fiscal period before `(year, period)`: annual steps a year, quarterly a quarter.
fn previous_period(year: i64, period: &str, annual: bool) -> (i64, String) {
    if annual {
        return (year - 1, "FY".to_string());
    }
    match period {
        "Q4" | "FY" => (year, "Q3".to_string()),
        "Q3" => (year, "Q2".to_string()),
        "Q2" => (year, "Q1".to_string()),
        _ => (year - 1, "Q4".to_string()),
    }
}

/// Most Equibles requests one statement backup spends (one per period).
const MAX_BACKUP_PERIODS: i32 = 5;

async fn equibles_statements(eq: &Equibles, kind: Statement, symbol: &str, period: &str, limit: i32) -> Result<Option<Vec<Value>>, EquiblesError> {
    let Some(t) = ticker(symbol) else { return Ok(None) };
    let annual = period != "quarter";
    let path = format!("/stocks/{t}/financial-statements/{}", kind.path());
    let ttl = Duration::days(7);
    let mut out = Vec::new();
    let mut next: Option<(i64, String)> = None;
    while (out.len() as i32) < limit.clamp(1, MAX_BACKUP_PERIODS) {
        let query: Vec<(&str, String)> = match &next {
            None if annual => vec![("period", "FY".to_string())],
            None => vec![],
            Some((y, p)) => vec![("year", y.to_string()), ("period", p.clone())],
        };
        let body = match eq.get(&path, &query, ttl).await {
            Ok(f) => f.body,
            Err(EquiblesError::NotFound(_)) if !out.is_empty() => break,
            Err(e) if !out.is_empty() => {
                warn_equibles("statement history", symbol, &e);
                break;
            }
            Err(e) => return Err(e),
        };
        let (year, fp) = (body["fiscalYear"].as_i64().unwrap_or(0), body["fiscalPeriod"].as_str().unwrap_or("").to_string());
        if !annual && next.is_none() && fp == "FY" {
            // The newest period is a full year; the quarterly view starts at its Q4.
            next = Some((year, "Q4".to_string()));
            continue;
        }
        match statement_row(kind, &body) {
            Some(row) => out.push(row),
            None => break,
        }
        if year == 0 {
            break;
        }
        next = Some(previous_period(year, &fp, annual));
    }
    Ok((!out.is_empty()).then_some(out))
}

pub async fn statements(
    eq: Option<&Equibles>,
    fmp: Option<&FmpClient>,
    kind: Statement,
    symbol: &str,
    period: &str,
    limit: i32,
) -> Result<Sourced<Vec<Value>>, ProviderError> {
    let fmp_result = match fmp {
        Some(f) => Some(match kind {
            Statement::Income => f.get_income_statement(symbol, period, limit).await,
            Statement::Balance => f.get_balance_sheet(symbol, period, limit).await,
            Statement::CashFlow => f.get_cash_flow(symbol, period, limit).await,
        }),
        None => None,
    };
    fmp_first(eq, "statements", symbol, fmp_result, |v| !v.is_empty(), |eq| equibles_statements(eq, kind, symbol, period, limit)).await
}

// ---------- Key metrics and ratios ----------

/// Equibles' current valuation multiples as one FMP-keyed row, used for both
/// key metrics and ratios (the Fundamentals page merges the two). Margins,
/// returns and leverage have no Equibles field and stay empty.
pub fn valuation_row(body: &Value) -> Option<Value> {
    let mut row = Map::new();
    row.insert("symbol".into(), json!(opt_str(&body["ticker"])?));
    row.insert("date".into(), json!(opt_str(&body["marketCapCloseDate"])));
    row.insert("source".into(), json!("equibles"));
    for (from, to) in [
        ("marketCap", "marketCap"),
        ("enterpriseValue", "enterpriseValue"),
        ("evToEbitda", "evToEBITDA"),
        ("evToRevenue", "evToSales"),
        ("peRatio", "priceToEarningsRatio"),
        ("priceToBook", "priceToBookRatio"),
        ("priceToSales", "priceToSalesRatio"),
    ] {
        if let Some(v) = num(&body[from]) {
            row.insert(to.into(), json!(v));
        }
    }
    Some(Value::Object(row))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Valuation {
    KeyMetrics,
    Ratios,
}

pub async fn valuation(
    eq: Option<&Equibles>,
    fmp: Option<&FmpClient>,
    which: Valuation,
    symbol: &str,
    period: &str,
    limit: i32,
) -> Result<Sourced<Vec<Value>>, ProviderError> {
    let fmp_result = match fmp {
        Some(f) => Some(match which {
            Valuation::KeyMetrics => f.get_key_metrics(symbol, period, limit).await,
            Valuation::Ratios => f.get_ratios(symbol, period, limit).await,
        }),
        None => None,
    };
    fmp_first(eq, "valuation", symbol, fmp_result, |v| !v.is_empty(), |eq| async move {
        let Some(t) = ticker(symbol) else { return Ok(None) };
        let f = eq.get(&format!("/stocks/{t}/valuation-multiples"), &[], Duration::days(1)).await?;
        Ok(valuation_row(&f.body).map(|r| vec![r]))
    })
    .await
}

// ---------- Analyst estimates ----------

/// Equibles estimate rows for the fiscal years ahead ("FY ending yyyy-mm-dd"),
/// newest year first, as FMP's annual estimates.
pub fn map_estimates(body: &Value, symbol: &str) -> Vec<AnalystEstimate> {
    let mut by_year: BTreeMap<String, AnalystEstimate> = BTreeMap::new();
    for r in rows(body) {
        let Some(date) = r["period"].as_str().and_then(|p| p.strip_prefix("FY ending ")) else { continue };
        let e = by_year.entry(date.to_string()).or_insert_with(|| AnalystEstimate {
            symbol: symbol.to_uppercase(),
            date: date.to_string(),
            estimated_revenue_avg: None,
            estimated_revenue_high: None,
            estimated_revenue_low: None,
            estimated_eps_avg: None,
            estimated_eps_high: None,
            estimated_eps_low: None,
            number_of_analysts: None,
        });
        let v = num(&r["value"]);
        match (r["metric"].as_str().unwrap_or(""), r["statistic"].as_str().unwrap_or("")) {
            ("Revenue", "Average") => e.estimated_revenue_avg = v,
            ("Revenue", "High") => e.estimated_revenue_high = v,
            ("Revenue", "Low") => e.estimated_revenue_low = v,
            ("EPS", "Average") => e.estimated_eps_avg = v,
            ("EPS", "High") => e.estimated_eps_high = v,
            ("EPS", "Low") => e.estimated_eps_low = v,
            ("Revenue", "Analyst count") => e.number_of_analysts = v.map(|n| n as i32),
            ("EPS", "Analyst count") if e.number_of_analysts.is_none() => e.number_of_analysts = v.map(|n| n as i32),
            _ => {}
        }
    }
    by_year.into_values().rev().collect()
}

pub async fn analyst_estimates(
    eq: Option<&Equibles>,
    fmp: Option<&FmpClient>,
    symbol: &str,
    limit: i32,
) -> Result<Sourced<Vec<AnalystEstimate>>, ProviderError> {
    let fmp_result = match fmp {
        Some(f) => Some(f.get_analyst_estimates(symbol, limit).await),
        None => None,
    };
    fmp_first(eq, "analyst estimates", symbol, fmp_result, |v| !v.is_empty(), |eq| async move {
        let Some(t) = ticker(symbol) else { return Ok(None) };
        let f = eq.get(&format!("/stocks/{t}/analyst-estimates"), &[("limit", "100".to_string())], Duration::days(1)).await?;
        let est = map_estimates(&f.body, symbol);
        Ok((!est.is_empty()).then_some(est))
    })
    .await
}

// ---------- Earnings transcript ----------

/// A transcript document's lines as one text.
pub fn transcript_text(body: &Value) -> String {
    body["lines"].as_array().map(|ls| ls.iter().filter_map(|l| l["text"].as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default()
}

pub async fn earnings_transcript(
    eq: Option<&Equibles>,
    fmp: Option<&FmpClient>,
    symbol: &str,
    year: i32,
    quarter: Option<i32>,
) -> Result<Sourced<Vec<EarningsCallTranscript>>, ProviderError> {
    let fmp_result = match fmp {
        Some(f) => Some(f.get_earnings_call_transcript(symbol, year, quarter).await),
        None => None,
    };
    fmp_first(eq, "earnings transcript", symbol, fmp_result, |v| !v.is_empty(), |eq| async move {
        // Equibles reads one call at a time, by fiscal year and quarter.
        let (Some(t), Some(q)) = (ticker(symbol), quarter.filter(|q| (1..=4).contains(q))) else { return Ok(None) };
        let call = eq.get(&format!("/stocks/{t}/earnings-calls/{year}/{q}"), &[], Duration::days(30)).await?;
        let Some(doc) = opt_str(&call.body["transcriptDocumentId"]).filter(|d| d.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')) else {
            return Ok(None);
        };
        let lines = eq
            .get(&format!("/filings/{doc}/lines"), &[("startLine", "1".to_string()), ("endLine", "500".to_string())], Duration::days(30))
            .await?;
        let content = transcript_text(&lines.body);
        Ok((!content.trim().is_empty()).then(|| {
            vec![EarningsCallTranscript { symbol: t, quarter: Some(q), year: Some(year), date: date10(&call.body["callDate"]), content: Some(content) }]
        }))
    })
    .await
}

// ---------- ETF info ----------

/// Equibles `/etfs/{t}` as ETF info. It states no expense ratio, inception
/// date, asset class or NAV.
pub fn map_etf_info(body: &Value) -> Option<EtfInfo> {
    Some(EtfInfo {
        symbol: opt_str(&body["ticker"])?,
        name: opt_str(&body["name"]),
        asset_class: None,
        avg_volume: body["averageVolume30Day"].as_i64(),
        description: None,
        etf_company: opt_str(&body["sponsor"]),
        expense_ratio: None,
        inception_date: None,
        holdings_count: body["holdingCount"].as_i64().map(|n| n as i32),
        nav: None,
        net_assets: num(&body["netAssets"]),
    })
}

pub async fn etf_info(eq: Option<&Equibles>, fmp: Option<&FmpClient>, symbol: &str) -> Result<Sourced<Vec<EtfInfo>>, ProviderError> {
    let fmp_result = match fmp {
        Some(f) => Some(f.get_etf_info(symbol).await),
        None => None,
    };
    fmp_first(eq, "ETF info", symbol, fmp_result, |_| true, |eq| async move {
        let Some(t) = ticker(symbol) else { return Ok(None) };
        let f = eq.get(&format!("/etfs/{t}"), &[], Duration::days(1)).await?;
        Ok(map_etf_info(&f.body).map(|i| vec![i]))
    })
    .await
}

// ---------- Calendars ----------

/// Equibles `/fred/calendar` as economic events: the release and its
/// importance. It has no actual, estimate or previous values.
pub fn map_economic_events(body: &Value) -> Vec<EconomicEvent> {
    rows(body)
        .iter()
        .filter_map(|r| {
            Some(EconomicEvent {
                date: date10(&r["date"])?,
                country: opt_str(&r["countryCode"]),
                event: opt_str(&r["release"])?,
                impact: opt_str(&r["importance"]),
                actual: None,
                estimate: None,
                previous: None,
                currency: None,
            })
        })
        .collect()
}

pub async fn economic_calendar(eq: Option<&Equibles>, fmp: Option<&FmpClient>, from: &str, to: &str) -> Result<Sourced<Vec<EconomicEvent>>, ProviderError> {
    let fmp_result = match fmp {
        Some(f) => Some(f.get_economic_calendar(from, to).await),
        None => None,
    };
    fmp_first(eq, "economic calendar", from, fmp_result, |_| true, |eq| async move {
        let query = [("startDate", from.to_string()), ("endDate", to.to_string()), ("limit", "200".to_string())];
        let f = eq.get("/fred/calendar", &query, Duration::hours(12)).await?;
        Ok(Some(map_economic_events(&f.body)))
    })
    .await
}

/// Equibles' upcoming earnings calls as calendar events: who and when, with
/// no EPS or revenue estimates.
pub fn map_earnings_events(body: &Value) -> Vec<EarningsCalendarEvent> {
    rows(body)
        .iter()
        .filter_map(|r| {
            Some(EarningsCalendarEvent {
                symbol: opt_str(&r["ticker"])?,
                date: date10(&r["callDate"])?,
                eps_estimated: None,
                eps_actual: None,
                revenue_estimated: None,
                revenue_actual: None,
                fiscal_date_ending: None,
                updated_from_date: None,
            })
        })
        .collect()
}

pub async fn earnings_calendar(eq: Option<&Equibles>, fmp: Option<&FmpClient>, from: &str, to: &str) -> Result<Sourced<Vec<EarningsCalendarEvent>>, ProviderError> {
    let fmp_result = match fmp {
        Some(f) => Some(f.get_earnings_calendar(from, to).await),
        None => None,
    };
    fmp_first(eq, "earnings calendar", from, fmp_result, |_| true, |eq| async move {
        let (Ok(start), Ok(end)) = (NaiveDate::parse_from_str(from, "%Y-%m-%d"), NaiveDate::parse_from_str(to, "%Y-%m-%d")) else {
            return Ok(None);
        };
        // `until` is the day after the last one, at most 31 days after `since`.
        let until = (end + Duration::days(1)).min(start + Duration::days(31));
        let query = [
            ("since", from.to_string()),
            ("until", until.format("%Y-%m-%d").to_string()),
            ("eventType", "EarningsCall".to_string()),
            ("limit", "100".to_string()),
        ];
        let f = eq.get("/investor-events/upcoming", &query, Duration::hours(12)).await?;
        Ok(Some(map_earnings_events(&f.body)))
    })
    .await
}

/// Equibles' S-1/F-1 registrations, newest activity first. These are filing
/// dates and statuses (Filed, Priced, Listed, Withdrawn), not scheduled IPO dates.
pub fn map_ipos(body: &Value) -> Vec<IpoCalendarEvent> {
    rows(body)
        .iter()
        .filter_map(|r| {
            let (low, high) = (num(&r["offerPriceLow"]), num(&r["offerPriceHigh"]));
            Some(IpoCalendarEvent {
                symbol: opt_str(&r["listedTicker"]).or_else(|| opt_str(&r["proposedTicker"])),
                company: opt_str(&r["companyName"]),
                date: date10(&r["latestFilingDate"])?,
                exchange: opt_str(&r["exchange"]),
                actions: opt_str(&r["status"]),
                shares: num(&r["sharesOffered"]),
                price_range: match (low, high) {
                    (Some(l), Some(h)) if l == h => Some(format!("{l:.2}")),
                    (Some(l), Some(h)) => Some(format!("{l:.2}-{h:.2}")),
                    _ => None,
                },
                market_cap: None,
            })
        })
        .collect()
}

pub async fn ipo_calendar(eq: Option<&Equibles>, fmp: Option<&FmpClient>, from: &str, to: &str) -> Result<Sourced<Vec<IpoCalendarEvent>>, ProviderError> {
    let fmp_result = match fmp {
        Some(f) => Some(f.get_ipo_calendar(from, to).await),
        None => None,
    };
    fmp_first(eq, "IPO calendar", from, fmp_result, |_| true, |eq| async move {
        let f = eq.get("/ipos", &[("limit", "50".to_string())], Duration::hours(12)).await?;
        Ok(Some(map_ipos(&f.body)))
    })
    .await
}

// ---------- Index lists ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Index {
    Sp500,
    Nasdaq100,
    DowJones,
}

impl Index {
    fn slug(&self) -> &'static str {
        match self {
            Index::Sp500 => "sp-500",
            Index::Nasdaq100 => "nasdaq-100",
            Index::DowJones => "dow-jones",
        }
    }
}

/// Equibles index members, heaviest first: symbol and name only.
pub fn map_constituents(body: &Value) -> Vec<IndexConstituent> {
    rows(body)
        .iter()
        .filter_map(|r| {
            Some(IndexConstituent {
                symbol: opt_str(&r["ticker"])?,
                name: opt_str(&r["name"]),
                sector: None,
                sub_sector: None,
                head_quarter: None,
                date_first_added: None,
                cik: None,
                founded: None,
            })
        })
        .collect()
}

pub async fn index_constituents(eq: Option<&Equibles>, fmp: Option<&FmpClient>, index: Index) -> Result<Sourced<Vec<IndexConstituent>>, ProviderError> {
    let fmp_result = match fmp {
        Some(f) => Some(match index {
            Index::Sp500 => f.get_sp500_constituents().await,
            Index::Nasdaq100 => f.get_nasdaq_constituents().await,
            Index::DowJones => f.get_dowjones_constituents().await,
        }),
        None => None,
    };
    fmp_first(eq, "index list", index.slug(), fmp_result, |v| !v.is_empty(), |eq| async move {
        let f = eq.get(&format!("/indexes/{}", index.slug()), &[("limit", "500".to_string())], Duration::days(7)).await?;
        let list = map_constituents(&f.body);
        Ok((!list.is_empty()).then_some(list))
    })
    .await
}

// ---------- Screener ----------

/// The Equibles screener query for `filters`, or `None` when a filter has no
/// Equibles equivalent (beta, volume, exchange, ETFs only).
pub fn screener_query(filters: &ScreenerFilters) -> Option<Vec<(&'static str, String)>> {
    if filters.beta_min.is_some() || filters.beta_max.is_some() || filters.volume_min.is_some() || filters.exchange.is_some() || filters.is_etf == Some(true) {
        return None;
    }
    let mut q = Vec::new();
    let mut put = |k: &'static str, v: Option<String>| {
        if let Some(v) = v {
            q.push((k, v));
        }
    };
    put("minMarketCap", filters.market_cap_min.map(|v| v.to_string()));
    put("maxMarketCap", filters.market_cap_max.map(|v| v.to_string()));
    put("minPrice", filters.price_min.map(|v| v.to_string()));
    put("maxPrice", filters.price_max.map(|v| v.to_string()));
    put("minPe", filters.pe_min.map(|v| v.to_string()));
    put("maxPe", filters.pe_max.map(|v| v.to_string()));
    put("minDividendYield", filters.dividend_yield_min.map(|v| v.to_string()));
    put("sector", filters.sector.clone());
    put("industry", filters.industry.clone());
    put("market", filters.country.clone());
    put("limit", Some(filters.limit.unwrap_or(50).clamp(1, 100).to_string()));
    Some(q)
}

/// Equibles screener rows as screener results.
pub fn map_screener(body: &Value) -> Vec<ScreenerResult> {
    rows(body)
        .iter()
        .filter_map(|r| {
            Some(ScreenerResult {
                symbol: opt_str(&r["ticker"])?,
                company_name: opt_str(&r["name"]).unwrap_or_default(),
                exchange: opt_str(&r["market"]).unwrap_or_default(),
                sector: opt_str(&r["sector"]),
                industry: opt_str(&r["industry"]),
                market_cap: num(&r["marketCap"]),
                price: num(&r["price"]),
                change_percent: None,
                volume: None,
                pe_ratio: num(&r["priceToEarnings"]),
                beta: None,
                dividend_yield: num(&r["dividendYieldPercent"]),
                country: opt_str(&r["market"]),
            })
        })
        .collect()
}

pub async fn screen_stocks(eq: Option<&Equibles>, fmp: Option<&FmpClient>, filters: &ScreenerFilters) -> Result<Sourced<Vec<ScreenerResult>>, ProviderError> {
    let fmp_result = match fmp {
        Some(f) => Some(f.screen_stocks(filters).await),
        None => None,
    };
    fmp_first(eq, "screener", "screen", fmp_result, |_| true, |eq| async move {
        let Some(query) = screener_query(filters) else { return Ok(None) };
        let f = eq.get("/screener/stocks", &query, Duration::hours(12)).await?;
        Ok(Some(map_screener(&f.body)))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/../tests/fixtures/equibles/{}.json", env!("CARGO_MANIFEST_DIR"), name);
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
    }

    #[test]
    fn a_profile_carries_what_equibles_has_and_nothing_invented() {
        let p = map_profile(&fixture("profile")).unwrap();
        assert_eq!((p.symbol.as_str(), p.company_name.as_str()), ("NVDA", "Nvidia Corp"));
        assert_eq!((p.sector.as_deref(), p.industry.as_deref()), (Some("Technology"), Some("Semiconductors")));
        assert_eq!(p.website.as_deref(), Some("https://www.nvidia.com"));
        assert_eq!((p.market_cap, p.price, p.beta, p.ceo.clone()), (None, None, None, None));
    }

    #[test]
    fn statements_use_the_keys_the_fundamentals_page_reads() {
        let inc = statement_row(Statement::Income, &fixture("statement_income")).unwrap();
        assert_eq!(inc["date"], "2026-07-26");
        assert_eq!((inc["period"].as_str(), inc["fiscalYear"].as_str()), (Some("Q2"), Some("2027")));
        assert_eq!(inc["revenue"], 96221000000.0);
        assert_eq!(inc["epsDiluted"], 2.46);
        assert_eq!(inc["source"], "equibles");
        assert!(inc.get("ebitda").is_none(), "Equibles has no EBITDA line; none invented");

        let bal = statement_row(Statement::Balance, &fixture("statement_balance")).unwrap();
        assert!(bal["totalAssets"].as_f64().unwrap() > 3.2e11);
        assert!(bal["totalStockholdersEquity"].as_f64().unwrap() > 2.2e11);

        let cf = statement_row(Statement::CashFlow, &fixture("statement_cashflow")).unwrap();
        let (ocf, capex) = (cf["operatingCashFlow"].as_f64().unwrap(), cf["capitalExpenditure"].as_f64().unwrap());
        assert!(capex < 0.0, "FMP states capex as a negative number");
        assert!(cf["netDividendsPaid"].as_f64().unwrap() < 0.0);
        assert_eq!(cf["freeCashFlow"].as_f64().unwrap(), ocf + capex);
    }

    #[test]
    fn periods_step_back_a_year_or_a_quarter() {
        assert_eq!(previous_period(2027, "FY", true), (2026, "FY".into()));
        assert_eq!(previous_period(2027, "Q2", false), (2027, "Q1".into()));
        assert_eq!(previous_period(2027, "Q1", false), (2026, "Q4".into()));
        assert_eq!(previous_period(2027, "Q4", false), (2027, "Q3".into()));
    }

    #[test]
    fn valuation_maps_to_fmp_ratio_keys() {
        let r = valuation_row(&fixture("valuation_multiples")).unwrap();
        assert_eq!(r["symbol"], "NVDA");
        for key in ["marketCap", "enterpriseValue", "priceToEarningsRatio", "priceToSalesRatio", "priceToBookRatio", "evToEBITDA"] {
            assert!(r[key].as_f64().is_some(), "{key}");
        }
        assert!(r.get("returnOnEquity").is_none());
    }

    #[test]
    fn estimates_are_the_fiscal_years_newest_first() {
        let e = map_estimates(&fixture("analyst_estimates"), "nvda");
        assert_eq!(e.iter().map(|x| x.date.as_str()).collect::<Vec<_>>(), ["2028-01-31", "2027-01-31"]);
        let fy27 = &e[1];
        assert_eq!((fy27.estimated_eps_avg, fy27.estimated_eps_low, fy27.estimated_eps_high), (Some(9.67246), Some(9.39), Some(10.52)));
        assert!(fy27.number_of_analysts.unwrap() > 0);
        assert!(fy27.estimated_revenue_avg.unwrap() > 1e11);
    }

    #[test]
    fn a_transcript_is_its_lines_in_order() {
        let text = transcript_text(&fixture("filing_lines"));
        assert!(text.starts_with("# Earnings Call Transcript - NVDA 2026-11-17\n\n**Operator**"), "{text}");
    }

    #[test]
    fn calendars_etfs_indexes_and_screens_map_what_equibles_has() {
        let econ = map_economic_events(&fixture("fred_calendar"));
        assert_eq!((econ[0].date.as_str(), econ[0].impact.as_deref()), ("2026-12-03", Some("Medium")));
        assert_eq!(econ[0].actual, None);

        let earn = map_earnings_events(&fixture("investor_events"));
        assert!(earn.iter().all(|e| e.date.len() == 10 && !e.symbol.is_empty()));

        let ipo = map_ipos(&fixture("ipos"));
        assert_eq!((ipo[0].company.as_deref(), ipo[0].actions.as_deref()), (Some("Dynamix Corp IV"), Some("Withdrawn")));
        assert_eq!((ipo[0].symbol.as_deref(), ipo[0].price_range.as_deref()), (Some("DYNXU"), Some("10.00")));

        let etf = map_etf_info(&fixture("etf")).unwrap();
        assert_eq!((etf.symbol.as_str(), etf.holdings_count), ("SPY", Some(504)));
        assert_eq!(etf.expense_ratio, None, "Equibles states no expense ratio");

        let idx = map_constituents(&fixture("index_constituents"));
        assert_eq!((idx[0].symbol.as_str(), idx[0].name.as_deref()), ("AAPL", Some("Apple Inc.")));

        let scr = map_screener(&fixture("screener"));
        assert_eq!(scr[0].symbol, "AAPL");
        assert!(scr[0].pe_ratio.is_some() && scr[0].market_cap.is_some());
    }

    #[test]
    fn a_screen_equibles_cannot_honor_is_left_to_fmp() {
        let mut f = ScreenerFilters { market_cap_min: Some(1e10), sector: Some("Technology".into()), limit: Some(20), ..Default::default() };
        let q = screener_query(&f).unwrap();
        assert!(q.contains(&("minMarketCap", "10000000000".to_string())));
        assert!(q.contains(&("sector", "Technology".to_string())));
        assert!(q.contains(&("limit", "20".to_string())));
        f.beta_max = Some(1.2);
        assert!(screener_query(&f).is_none());
    }

    /// Live: FMP with an invalid key (as when a saved FMP key has lapsed), so
    /// Equibles answers. Costs three Equibles requests.
    /// `EQUIBLES_API_KEY=eq_… cargo test --lib live_backup_when_fmp_fails -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_backup_when_fmp_fails() {
        let key = std::env::var("EQUIBLES_API_KEY").expect("EQUIBLES_API_KEY");
        let dir = tempfile::tempdir().unwrap();
        let sqlite = std::sync::Arc::new(crate::db::sqlite::SqliteDb::new(&dir.path().join("live.db")).unwrap());
        let clock: std::sync::Arc<dyn crate::clock::Clock> = std::sync::Arc::new(crate::clock::SystemClock);
        let eq = Equibles::new(crate::providers::equibles::EquiblesClient::new(reqwest::Client::new(), key), sqlite.clone(), clock.clone());
        let dead_fmp = FmpClient::new(reqwest::Client::new(), "not-a-valid-key".to_string());

        let profile = company_profile(Some(&eq), Some(&dead_fmp), "NVDA").await.unwrap();
        println!("profile from {}: {:?}", profile.source.as_str(), profile.data.as_ref().map(|p| (&p.company_name, &p.sector)));
        assert_eq!(profile.source, Source::Equibles);

        let income = statements(Some(&eq), Some(&dead_fmp), Statement::Income, "NVDA", "annual", 2).await.unwrap();
        for r in &income.data {
            println!("income {} {} FY{}: revenue {} netIncome {}", r["source"], r["date"], r["fiscalYear"], r["revenue"], r["netIncome"]);
        }
        assert_eq!(income.source, Source::Equibles);
        assert_eq!(income.data.len(), 2);
        assert!(income.data[0]["date"].as_str() > income.data[1]["date"].as_str(), "newest year first");
        let usage = crate::services::equibles_service::usage_today(&sqlite, clock.as_ref()).unwrap();
        println!("usage: {usage:?}");
    }

    #[test]
    fn only_plain_tickers_reach_an_equibles_path() {
        assert_eq!(ticker(" nvda "), Some("NVDA".into()));
        assert_eq!(ticker("BRK.B"), Some("BRK.B".into()));
        assert_eq!(ticker("../x"), None);
        assert_eq!(ticker(""), None);
    }
}
