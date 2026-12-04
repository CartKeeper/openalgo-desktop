//! The ladder: Jason's strategy (decided 2026-12-02). Get on a stock that fell
//! and has just turned back up, ride it back to its old high, sell, and move the
//! money to the next riser. This search finds those stocks for the AI, so it
//! never picks names from memory or settles for today's movers.
//!
//! A riser (the rules Jason chose):
//! - it fell at least 15% from its 6-month high (the high close to the lowest
//!   close after it),
//! - it climbed back above its 20-day average within the last 2 weeks
//!   (10 sessions) and is above it now,
//! - it is still at least 10% below that old high.
//!
//! The sell point is the old high. The stop follows the app's ride rule
//! (`ride_report::trail_percent`: 2× the stock's usual daily move, 3× when the
//! old high is 15% or more away, kept within 3–15%), set below today's price.
//! Every pick passes the stock rule, judged from the same price history.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::America::New_York;
use chrono_tz::Tz;
use futures_util::stream::{self, StreamExt};
use serde::Serialize;

use crate::providers::fmp::FmpClient;
use crate::providers::types::ScreenerFilters;
use crate::providers::ProviderError;
use crate::services::ride_report::{daily_swing_pct, trail_percent, TrailReason};
use crate::services::stock_rule::{self, average_of_last, StockFacts, AVERAGE_DAYS};

/// Smallest fall from the 6-month high that counts, in percent of the high.
pub const MIN_FALL_PCT: f64 = 15.0;
/// How far below the old high it must still be, in percent of the high.
pub const MIN_ROOM_PCT: f64 = 10.0;
/// The average it has to climb back above.
pub const AVERAGE_SESSIONS: usize = 20;
/// "Within the last 2 weeks", in trading sessions.
pub const TURN_WINDOW_SESSIONS: usize = 10;
/// The 6-month window, in calendar days.
pub const HIGH_WINDOW_DAYS: i64 = 182;

/// How many companies one search checks: the largest US-listed ones. Each costs
/// one FMP call, and the Starter plan allows 300 a minute shared by the whole
/// app, so this leaves room for everything else.
pub const UNIVERSE_SIZE: i32 = 250;
/// Price history fetched per company: enough for the 6-month high plus the
/// stock rule's 200-day average.
const HISTORY_CALENDAR_DAYS: i64 = 300;
/// Picks returned, best first.
pub const MAX_PICKS: usize = 8;
/// A search is reused this long, so follow-up questions are instant.
const REUSE_FOR: Duration = Duration::from_secs(15 * 60);
/// Price requests in flight at once (each still waits its turn in the FMP pacing).
const CONCURRENT_REQUESTS: usize = 16;

/// One day's closing price.
#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    pub date: NaiveDate,
    pub close: f64,
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// What one stock's price history says, measured against the ladder's rules.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reading {
    pub price: f64,
    pub price_date: String,
    /// Today's price against the previous close, in percent.
    pub today_change_pct: Option<f64>,
    /// Highest close in the last 6 months (its latest occurrence).
    pub old_high: f64,
    pub old_high_date: String,
    /// Lowest close after the old high.
    pub low_since_high: f64,
    pub low_date: String,
    /// Old high to the low, in percent of the high.
    pub fell_pct: f64,
    /// Today's price below the old high, in percent of the high.
    pub below_old_high_pct: f64,
    /// The rise from today's price back to the old high, in percent of today's price.
    pub rise_to_old_high_pct: f64,
    pub average_20d: f64,
    /// The first session back above the 20-day average, when it climbed back
    /// within the last 2 weeks and is above it now. None otherwise.
    pub back_above_20d_on: Option<String>,
    /// True when it is above its 20-day average today.
    pub above_20d_now: bool,
    /// Average size of a day's move over the last 30 sessions, in percent.
    pub daily_swing_pct: Option<f64>,
}

fn average_ending_at(closes: &[f64], i: usize, n: usize) -> Option<f64> {
    if i + 1 < n {
        return None;
    }
    Some(closes[i + 1 - n..=i].iter().sum::<f64>() / n as f64)
}

/// Reads one stock's bars (oldest first). None when there is too little history.
pub fn read(bars: &[Bar]) -> Option<Reading> {
    if bars.len() < AVERAGE_SESSIONS + TURN_WINDOW_SESSIONS {
        return None;
    }
    let closes: Vec<f64> = bars.iter().map(|b| b.close).collect();
    let t = bars.len() - 1;
    let price = closes[t];
    let last_date = bars[t].date;

    // The old high: the highest close in the last 6 months, its latest occurrence.
    let window_start = last_date - chrono::Duration::days(HIGH_WINDOW_DAYS);
    let first = bars.iter().position(|b| b.date >= window_start)?;
    let mut high_i = first;
    for i in first..=t {
        if closes[i] >= closes[high_i] {
            high_i = i;
        }
    }
    let old_high = closes[high_i];

    let mut low_i = high_i;
    for i in high_i..=t {
        if closes[i] <= closes[low_i] {
            low_i = i;
        }
    }
    let low = closes[low_i];

    let average_20d = average_ending_at(&closes, t, AVERAGE_SESSIONS)?;
    let above_20d_now = price > average_20d;
    // The last session at or below its own 20-day average, before today.
    let last_at_or_below = (AVERAGE_SESSIONS - 1..t)
        .rev()
        .find(|&i| average_ending_at(&closes, i, AVERAGE_SESSIONS).is_some_and(|a| closes[i] <= a));
    let back_above_20d_on = match last_at_or_below {
        Some(j) if above_20d_now && t - j <= TURN_WINDOW_SESSIONS => {
            Some(bars[j + 1].date.format("%Y-%m-%d").to_string())
        }
        _ => None,
    };

    Some(Reading {
        price: round2(price),
        price_date: last_date.format("%Y-%m-%d").to_string(),
        today_change_pct: Some(closes[t - 1])
            .filter(|prev| *prev > 0.0)
            .map(|prev| round1((price - prev) / prev * 100.0)),
        old_high: round2(old_high),
        old_high_date: bars[high_i].date.format("%Y-%m-%d").to_string(),
        low_since_high: round2(low),
        low_date: bars[low_i].date.format("%Y-%m-%d").to_string(),
        fell_pct: round1((old_high - low) / old_high * 100.0),
        below_old_high_pct: round1((old_high - price) / old_high * 100.0),
        rise_to_old_high_pct: round1((old_high - price) / price * 100.0),
        average_20d: round2(average_20d),
        back_above_20d_on,
        above_20d_now,
        daily_swing_pct: daily_swing_pct(&closes),
    })
}

/// Which ladder rules a reading meets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RulesMet {
    pub fell_enough: bool,
    pub room_left: bool,
    pub turned_up: bool,
}

impl RulesMet {
    pub fn all(&self) -> bool {
        self.fell_enough && self.room_left && self.turned_up
    }
}

pub fn rules_met(r: &Reading) -> RulesMet {
    RulesMet {
        fell_enough: r.fell_pct >= MIN_FALL_PCT,
        room_left: r.below_old_high_pct >= MIN_ROOM_PCT,
        turned_up: r.back_above_20d_on.is_some(),
    }
}

/// The sell point and the stop for a buy at today's price.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Exits {
    /// The old high: where the sell is placed.
    pub sell_at: f64,
    pub stop_price: f64,
    pub stop_pct: f64,
    /// Why the stop sits where it does, in plain words.
    pub stop_reason: String,
    /// Dollars made at the sell point per dollar lost at the stop.
    pub reward_to_risk: f64,
}

pub fn exits(r: &Reading) -> Exits {
    let (pct, reason) = trail_percent(r.daily_swing_pct, Some(r.rise_to_old_high_pct));
    let stop_price = round2(r.price * (1.0 - pct / 100.0));
    let sell_at = r.old_high;
    let stop_reason = match (reason, r.daily_swing_pct) {
        (TrailReason::UnknownSwingFloor, _) | (_, None) => {
            "3.0% below today's price, the lowest allowed, because its usual daily move couldn't be read".to_string()
        }
        (reason, Some(swing)) => {
            let times = if reason == TrailReason::ThreeTimesSwingHighUpside { 3.0 } else { 2.0 };
            let raw = round1(swing * times);
            let base = if times == 3.0 {
                format!(
                    "3× its usual daily move of {swing:.1}%, widened because its old high is 15% or more away"
                )
            } else {
                format!("2× its usual daily move of {swing:.1}%")
            };
            if raw < pct {
                format!("{base}, raised to the 3.0% minimum")
            } else if raw > pct {
                format!("{base}, capped at the 15.0% maximum")
            } else {
                base
            }
        }
    };
    let risk = r.price - stop_price;
    Exits {
        sell_at,
        stop_price,
        stop_pct: pct,
        stop_reason,
        reward_to_risk: if risk > 0.0 { round1((sell_at - r.price) / risk) } else { 0.0 },
    }
}

/// What a budget buys: whole shares at today's price, and the dollars at each exit.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sizing {
    pub shares: u64,
    pub cost: f64,
    pub gain_at_sell: f64,
    pub loss_at_stop: f64,
}

pub fn size(price: f64, exits: &Exits, budget: f64) -> Sizing {
    let shares = if price > 0.0 && budget > 0.0 { (budget / price).floor() as u64 } else { 0 };
    let n = shares as f64;
    Sizing {
        shares,
        cost: round2(n * price),
        gain_at_sell: round2(n * (exits.sell_at - price)),
        loss_at_stop: round2(n * (price - exits.stop_price)),
    }
}

/// The stock rule, judged from the search's own data: price and 200-day
/// average from the history, company size from the screener.
pub fn stock_rule_verdict(symbol: &str, closes: &[f64], price: f64, market_cap: Option<f64>) -> stock_rule::StockRuleVerdict {
    let (average, average_days) = match average_of_last(closes, AVERAGE_DAYS) {
        Some((a, d)) => (Some(a), d),
        None => (None, 0),
    };
    stock_rule::judge(StockFacts {
        symbol: symbol.to_string(),
        price: Some(price),
        average,
        average_days,
        market_cap,
        is_etf: Some(false),
    })
}

/// A stock that met the ladder's rules.
#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    pub symbol: String,
    pub name: String,
    pub sector: Option<String>,
    pub market_cap: Option<f64>,
    #[serde(flatten)]
    pub reading: Reading,
    #[serde(flatten)]
    pub exits: Exits,
}

/// How many stocks got through each rule.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Funnel {
    pub checked: usize,
    pub unreadable: usize,
    pub fell_15pct: usize,
    pub still_10pct_below_old_high: usize,
    pub back_above_20d_in_last_2_weeks: usize,
    pub removed_by_stock_rule: usize,
    pub qualified: usize,
}

/// One search's result, before a budget is applied.
#[derive(Debug, Clone)]
pub struct Scan {
    pub taken_at: DateTime<Tz>,
    pub funnel: Funnel,
    /// Best reward-to-risk first.
    pub candidates: Vec<Candidate>,
    pub removed_by_stock_rule: Vec<(String, String)>,
}

/// One company's history, as the scan received it.
pub struct Checked {
    pub symbol: String,
    pub name: String,
    pub sector: Option<String>,
    pub market_cap: Option<f64>,
    /// None when its prices couldn't be read.
    pub bars: Option<Vec<Bar>>,
}

/// Runs the rules over every checked company. Pure, so the funnel is testable.
pub fn assemble(taken_at: DateTime<Tz>, checked: Vec<Checked>) -> Scan {
    let mut funnel = Funnel { checked: checked.len(), ..Default::default() };
    let mut candidates = Vec::new();
    let mut removed = Vec::new();

    for c in checked {
        let Some(reading) = c.bars.as_deref().and_then(read) else {
            funnel.unreadable += 1;
            continue;
        };
        let met = rules_met(&reading);
        if met.fell_enough {
            funnel.fell_15pct += 1;
            if met.room_left {
                funnel.still_10pct_below_old_high += 1;
                if met.turned_up {
                    funnel.back_above_20d_in_last_2_weeks += 1;
                }
            }
        }
        if !met.all() {
            continue;
        }
        let closes: Vec<f64> = c.bars.as_deref().unwrap_or_default().iter().map(|b| b.close).collect();
        let verdict = stock_rule_verdict(&c.symbol, &closes, reading.price, c.market_cap);
        if !verdict.allowed {
            funnel.removed_by_stock_rule += 1;
            removed.push((c.symbol, verdict.reason.unwrap_or_else(|| "breaks the rule".to_string())));
            continue;
        }
        let exits = exits(&reading);
        candidates.push(Candidate {
            symbol: c.symbol,
            name: c.name,
            sector: c.sector,
            market_cap: c.market_cap,
            reading,
            exits,
        });
    }

    candidates.sort_by(|a, b| {
        b.exits
            .reward_to_risk
            .partial_cmp(&a.exits.reward_to_risk)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    funnel.qualified = candidates.len();
    Scan { taken_at, funnel, candidates, removed_by_stock_rule: removed }
}

/// More than a quarter of the companies couldn't be read (FMP busy or refusing):
/// the result says so, and the search isn't reused.
pub fn is_partial(f: &Funnel) -> bool {
    f.unreadable * 4 > f.checked
}

/// The search's result for the AI, with the budget applied when given.
pub fn to_json(scan: &Scan, budget: Option<f64>, reused_minutes: Option<u64>) -> serde_json::Value {
    let picks: Vec<serde_json::Value> = scan
        .candidates
        .iter()
        .take(MAX_PICKS)
        .map(|c| {
            let mut v = serde_json::to_value(c).unwrap_or_default();
            if let (Some(b), Some(obj)) = (budget, v.as_object_mut()) {
                let s = size(c.reading.price, &c.exits, b);
                if s.shares == 0 {
                    obj.insert("budget_note".into(), "one share costs more than the budget".into());
                }
                obj.insert("shares".into(), s.shares.into());
                obj.insert("cost".into(), s.cost.into());
                obj.insert("gain_at_sell".into(), s.gain_at_sell.into());
                obj.insert("loss_at_stop".into(), s.loss_at_stop.into());
            }
            v
        })
        .collect();

    serde_json::json!({
        "source": "Financial Modeling Prep: company screener and daily prices",
        "searched_at": scan.taken_at.format("%-I:%M %p ET, %A, %B %-d, %Y").to_string(),
        "reused_search_from_minutes_ago": reused_minutes,
        "universe": format!("the {} largest US-listed companies (NYSE, NASDAQ, AMEX); no ETFs or funds", UNIVERSE_SIZE),
        "rules": [
            format!("fell at least {MIN_FALL_PCT:.0}% from its 6-month high"),
            format!("climbed back above its {AVERAGE_SESSIONS}-day average within the last 2 weeks and is above it now"),
            format!("still at least {MIN_ROOM_PCT:.0}% below that old high"),
            "passes the user's stock rule".to_string(),
        ],
        "sell_point": "the old high: the highest close in the last 6 months",
        "stop_rule": "below today's price by 2× the stock's usual daily move, 3× when the old high is 15% or more away, kept within 3–15%",
        "ranked_by": "reward_to_risk: dollars made at the sell point per dollar lost at the stop",
        "funnel": scan.funnel,
        "partial_search": is_partial(&scan.funnel),
        "budget": budget,
        "picks": picks,
        "removed_by_stock_rule": scan
            .removed_by_stock_rule
            .iter()
            .map(|(s, why)| serde_json::json!({ "symbol": s, "reason": why }))
            .collect::<Vec<_>>(),
    })
}

fn parse_bars(closes: Vec<crate::providers::types::DailyClose>) -> Vec<Bar> {
    closes
        .into_iter()
        .filter_map(|c| {
            NaiveDate::parse_from_str(&c.date, "%Y-%m-%d").ok().map(|date| Bar { date, close: c.close })
        })
        .collect()
}

/// Runs a fresh search: the screener's largest companies, then each one's prices.
async fn scan(fmp: &FmpClient) -> Result<Scan, ProviderError> {
    let companies = fmp
        .screen_stocks(&ScreenerFilters {
            market_cap_min: Some(stock_rule::MIN_MARKET_CAP),
            country: Some("US".to_string()),
            exchange: Some("NASDAQ,NYSE,AMEX".to_string()),
            is_etf: Some(false),
            is_fund: Some(false),
            limit: Some(UNIVERSE_SIZE),
            ..Default::default()
        })
        .await?;

    let now = Utc::now().with_timezone(&New_York);
    let today = now.date_naive();
    let from = (today - chrono::Duration::days(HISTORY_CALENDAR_DAYS)).format("%Y-%m-%d").to_string();
    let to = today.format("%Y-%m-%d").to_string();
    let stale_before = today - chrono::Duration::days(7);

    let checked: Vec<Checked> = stream::iter(companies)
        .map(|c| {
            let (from, to) = (from.clone(), to.clone());
            async move {
                let bars = match fmp.get_daily_closes(&c.symbol, &from, &to).await {
                    Ok(closes) => {
                        if closes.is_empty() {
                            tracing::warn!("ladder: FMP sent no prices for {}", c.symbol);
                        }
                        Some(parse_bars(closes))
                    }
                    Err(e) => {
                        tracing::warn!("ladder: prices for {} failed: {}", c.symbol, e);
                        None
                    }
                }
                // A last price over a week old (halted, delisted) can't be judged.
                .filter(|bars| bars.last().is_some_and(|b| b.date >= stale_before));
                Checked {
                    symbol: c.symbol,
                    name: c.company_name,
                    sector: c.sector,
                    market_cap: c.market_cap,
                    bars,
                }
            }
        })
        .buffer_unordered(CONCURRENT_REQUESTS)
        .collect()
        .await;

    let scan = assemble(now, checked);
    tracing::info!("ladder: {:?}", scan.funnel);
    Ok(scan)
}

fn last_scan() -> &'static tokio::sync::Mutex<Option<(Instant, Scan)>> {
    static LAST: OnceLock<tokio::sync::Mutex<Option<(Instant, Scan)>>> = OnceLock::new();
    LAST.get_or_init(|| tokio::sync::Mutex::new(None))
}

/// The search the AI's find_ladder_risers tool runs. A search from the last
/// 15 minutes is reused; the budget is applied fresh each time.
pub async fn find_risers(fmp: &FmpClient, budget: Option<f64>) -> Result<serde_json::Value, ProviderError> {
    let budget = budget.filter(|b| *b > 0.0);
    let mut last = last_scan().lock().await;
    if let Some((at, scan)) = last.as_ref() {
        if at.elapsed() < REUSE_FOR {
            let minutes = at.elapsed().as_secs() / 60;
            return Ok(to_json(scan, budget, Some(minutes)));
        }
    }
    let fresh = scan(fmp).await?;
    let json = to_json(&fresh, budget, None);
    *last = if is_partial(&fresh.funnel) { None } else { Some((Instant::now(), fresh)) };
    Ok(json)
}

/// One stock's suggestion for the Dashboard's Ladder Watch card (decided
/// 2026-12-04): the stop by the same rule as the search, and the old high as
/// the sell, set from the broker's latest trade when there is one.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Suggestion {
    pub symbol: String,
    /// The price the stop is set from.
    pub price: f64,
    /// True when `price` is the broker's latest trade, false when it is the
    /// last close in the price history.
    pub price_is_live: bool,
    pub old_high: f64,
    pub old_high_date: String,
    pub fell_pct: f64,
    pub below_old_high_pct: f64,
    pub rise_to_old_high_pct: f64,
    pub back_above_20d_on: Option<String>,
    /// The old high, when the price is below it; None at or above it.
    pub sell_at: Option<f64>,
    pub stop_price: f64,
    pub stop_pct: f64,
    /// Why the stop sits where it does, in plain words.
    pub stop_reason: String,
    pub fell_enough: bool,
    pub room_left: bool,
    pub turned_up: bool,
    /// What the budget buys at `price`; None without a budget.
    pub sizing: Option<Sizing>,
    /// The exchange the broker's symbol list gives it, for placing an order;
    /// filled by the command, None when the list doesn't have it.
    pub exchange: Option<String>,
    /// When the broker's latest trade (`price` when `price_is_live`) happened,
    /// as the broker sent it; filled by the command.
    pub price_at: Option<String>,
}

/// The reading at a newer price (the broker's latest trade), keeping what the
/// history decided: the old high, the 20-day average and the usual daily move.
/// Before the open the history ends at yesterday's close, and a stop set from
/// it can sit above where the stock trades now (2026-12-04: a $141 stop on
/// NVDA while it traded at $139.46, which Alpaca refused).
pub fn at_price(r: &Reading, price: f64, on: &str) -> Reading {
    if !(price > 0.0) || r.old_high <= 0.0 {
        return r.clone();
    }
    let mut out = r.clone();
    out.price = round2(price);
    out.price_date = on.to_string();
    out.today_change_pct = None;
    out.below_old_high_pct = round1((r.old_high - price) / r.old_high * 100.0);
    out.rise_to_old_high_pct = round1((r.old_high - price) / price * 100.0);
    if price < r.low_since_high {
        out.low_since_high = round2(price);
        out.low_date = on.to_string();
        out.fell_pct = round1((r.old_high - price) / r.old_high * 100.0);
    }
    out.above_20d_now = price > r.average_20d;
    if !out.above_20d_now {
        out.back_above_20d_on = None;
    }
    out
}

/// The suggestion for a reading. Pure, so it is testable.
pub fn suggestion(symbol: &str, r: &Reading, price_is_live: bool, budget: Option<f64>) -> Suggestion {
    let ex = exits(r);
    let met = rules_met(r);
    Suggestion {
        symbol: symbol.to_string(),
        price: r.price,
        price_is_live,
        old_high: r.old_high,
        old_high_date: r.old_high_date.clone(),
        fell_pct: r.fell_pct,
        below_old_high_pct: r.below_old_high_pct,
        rise_to_old_high_pct: r.rise_to_old_high_pct,
        back_above_20d_on: r.back_above_20d_on.clone(),
        sell_at: (ex.sell_at > r.price).then_some(ex.sell_at),
        stop_price: ex.stop_price,
        stop_pct: ex.stop_pct,
        stop_reason: ex.stop_reason.clone(),
        fell_enough: met.fell_enough,
        room_left: met.room_left,
        turned_up: met.turned_up,
        sizing: budget.filter(|b| *b > 0.0).map(|b| size(r.price, &ex, b)),
        exchange: None,
        price_at: None,
    }
}

/// The Ladder Watch suggestion for one stock: FMP's price history (the same
/// the search reads), moved to `live_price` when the caller has one.
pub async fn suggest(
    fmp: &FmpClient,
    symbol: &str,
    live_price: Option<f64>,
    budget: Option<f64>,
) -> Result<Suggestion, ProviderError> {
    let symbol = symbol.trim().to_uppercase();
    let today = Utc::now().with_timezone(&New_York).date_naive();
    let from = (today - chrono::Duration::days(HISTORY_CALENDAR_DAYS)).format("%Y-%m-%d").to_string();
    let to = today.format("%Y-%m-%d").to_string();
    let bars = parse_bars(fmp.get_daily_closes(&symbol, &from, &to).await?);
    // A last price over a week old (halted, delisted) can't be judged.
    if !bars.last().is_some_and(|b| b.date >= today - chrono::Duration::days(7)) {
        return Err(ProviderError::ApiError(format!("No recent prices for {symbol}.")));
    }
    let reading = read(&bars)
        .ok_or_else(|| ProviderError::ApiError(format!("Not enough price history for {symbol}.")))?;
    Ok(match live_price.filter(|p| *p > 0.0) {
        Some(p) => suggestion(&symbol, &at_price(&reading, p, &to), true, budget),
        None => suggestion(&symbol, &reading, false, budget),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(i: usize) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 3, 2).unwrap() + chrono::Duration::days(i as i64)
    }

    fn bars(closes: &[f64]) -> Vec<Bar> {
        closes.iter().enumerate().map(|(i, &c)| Bar { date: day(i), close: c }).collect()
    }

    // ---- Ladder Watch suggestions ----

    #[test]
    fn a_suggestion_sets_the_stop_below_the_price_and_sells_at_the_old_high() {
        let r = read(&bars(&fell_then_turned(8))).unwrap();
        let s = suggestion("ABC", &r, false, Some(1000.0));
        assert_eq!(s.price, 104.0);
        assert_eq!(s.sell_at, Some(120.0));
        assert!(s.stop_price < s.price);
        assert_eq!(s.stop_price, exits(&r).stop_price);
        assert!(s.fell_enough && s.room_left && s.turned_up);
        let sizing = s.sizing.expect("a budget sizes the buy");
        assert_eq!(sizing.shares, 9); // $1,000 / $104
        assert!(!s.price_is_live);
        assert!(suggestion("ABC", &r, false, None).sizing.is_none());
    }

    #[test]
    fn a_live_price_below_the_last_close_moves_the_stop_under_it() {
        // Yesterday's close was 104; before the open it trades at 95.
        let r = read(&bars(&fell_then_turned(8))).unwrap();
        let from_close = suggestion("ABC", &r, false, None);
        assert!(from_close.stop_price > 95.0, "a stop from yesterday's close sits above today's price");

        let live = at_price(&r, 95.0, "2026-12-04");
        let s = suggestion("ABC", &live, true, None);
        assert_eq!(s.price, 95.0);
        assert!(s.price_is_live);
        assert!(s.stop_price < 95.0);
        assert_eq!(s.rise_to_old_high_pct, 26.3); // 95 -> 120
        assert_eq!(s.below_old_high_pct, 20.8);
        // 95 is below the 96 low, so it is the new low, and below the 20-day average.
        assert_eq!(live.low_since_high, 95.0);
        assert_eq!(live.low_date, "2026-12-04");
        assert_eq!(s.fell_pct, 20.8);
        assert!(!live.above_20d_now);
        assert!(s.back_above_20d_on.is_none() && !s.turned_up);
        // The history's own numbers stay put.
        assert_eq!(live.old_high, r.old_high);
        assert_eq!(live.average_20d, r.average_20d);
        assert_eq!(live.daily_swing_pct, r.daily_swing_pct);
    }

    #[test]
    fn at_or_above_the_old_high_there_is_no_sell() {
        let r = read(&bars(&fell_then_turned(8))).unwrap();
        assert_eq!(suggestion("ABC", &at_price(&r, 120.0, "2026-12-04"), true, None).sell_at, None);
        assert_eq!(suggestion("ABC", &at_price(&r, 125.0, "2026-12-04"), true, None).sell_at, None);
        assert_eq!(suggestion("ABC", &at_price(&r, 119.99, "2026-12-04"), true, None).sell_at, Some(120.0));
    }

    #[test]
    fn a_missing_live_price_keeps_the_reading() {
        let r = read(&bars(&fell_then_turned(8))).unwrap();
        assert_eq!(at_price(&r, 0.0, "2026-12-04"), r);
        assert_eq!(at_price(&r, f64::NAN, "2026-12-04"), r);
    }

    /// Climbs to 120, falls 20% to 96, then turns up: the last `up` closes rise
    /// from 97 by 1 a day.
    fn fell_then_turned(up: usize) -> Vec<f64> {
        let mut v: Vec<f64> = (0..40).map(|i| 100.0 + i as f64 * 0.5).collect(); // to 119.5
        v.push(120.0);
        v.extend((1..=24).map(|i| 120.0 - i as f64)); // down to 96
        v.extend((0..up).map(|i| 97.0 + i as f64));
        v
    }

    #[test]
    fn a_stock_that_fell_and_just_turned_up_qualifies() {
        let b = bars(&fell_then_turned(8));
        let r = read(&b).unwrap();
        assert_eq!(r.old_high, 120.0);
        assert_eq!(r.low_since_high, 96.0);
        assert_eq!(r.fell_pct, 20.0);
        assert_eq!(r.price, 104.0);
        assert_eq!(r.today_change_pct, Some(1.0)); // 103 -> 104
        assert_eq!(r.below_old_high_pct, 13.3);
        assert_eq!(r.rise_to_old_high_pct, 15.4);
        assert!(r.above_20d_now);
        let turned = r.back_above_20d_on.clone().expect("turned up within 2 weeks");
        // It climbed back above its 20-day average partway into the rise.
        assert!(turned > r.low_date && turned <= r.price_date);
        assert!(rules_met(&r).all());
    }

    #[test]
    fn above_the_average_for_more_than_two_weeks_is_already_rebounded() {
        // 20 straight up-days after the low: back above the average long ago.
        let mut v = fell_then_turned(0);
        v.extend((0..20).map(|i| 97.0 + i as f64 * 0.6));
        let r = read(&bars(&v)).unwrap();
        assert!(r.above_20d_now);
        assert_eq!(r.back_above_20d_on, None);
        assert!(!rules_met(&r).turned_up);
    }

    #[test]
    fn still_falling_has_not_turned_up() {
        let v = fell_then_turned(0);
        let r = read(&bars(&v)).unwrap();
        assert!(!r.above_20d_now);
        assert_eq!(r.back_above_20d_on, None);
    }

    #[test]
    fn a_small_dip_is_not_a_fall() {
        // High 120, low 108 (10%): not enough of a fall.
        let mut v: Vec<f64> = (0..40).map(|i| 100.0 + i as f64 * 0.5).collect();
        v.push(120.0);
        v.extend((1..=12).map(|i| 120.0 - i as f64));
        v.extend((0..5).map(|i| 109.0 + i as f64 * 0.5));
        let r = read(&bars(&v)).unwrap();
        assert_eq!(r.fell_pct, 10.0);
        assert!(!rules_met(&r).fell_enough);
    }

    #[test]
    fn too_close_to_the_old_high_has_no_room_left() {
        // Falls 20% then climbs back to 110: only 8.3% below the high.
        let mut v = fell_then_turned(0);
        v.extend([100.0, 104.0, 108.0, 110.0]);
        let r = read(&bars(&v)).unwrap();
        assert!(rules_met(&r).fell_enough);
        assert_eq!(r.below_old_high_pct, 8.3);
        assert!(!rules_met(&r).room_left);
    }

    #[test]
    fn the_old_high_is_from_the_last_six_months_only() {
        // A 200 close eight months back is outside the window.
        let mut v = vec![200.0];
        v.extend(std::iter::repeat(100.0).take(239));
        v.extend(fell_then_turned(8));
        let r = read(&bars(&v)).unwrap();
        assert_eq!(r.old_high, 120.0);
    }

    #[test]
    fn too_little_history_reads_nothing() {
        assert_eq!(read(&bars(&[100.0; 29])), None);
    }

    fn reading(price: f64, old_high: f64, swing: Option<f64>) -> Reading {
        Reading {
            price,
            price_date: "2026-12-02".into(),
            today_change_pct: Some(0.5),
            old_high,
            old_high_date: "2026-09-01".into(),
            low_since_high: price * 0.9,
            low_date: "2026-11-10".into(),
            fell_pct: 25.0,
            below_old_high_pct: round1((old_high - price) / old_high * 100.0),
            rise_to_old_high_pct: round1((old_high - price) / price * 100.0),
            average_20d: price * 0.98,
            back_above_20d_on: Some("2026-11-25".into()),
            above_20d_now: true,
            daily_swing_pct: swing,
        }
    }

    #[test]
    fn the_stop_follows_the_ride_rule() {
        // Old high 12.5% away: 2× a 2.0% daily move = 4.0% below $100.
        let e = exits(&reading(100.0, 112.5, Some(2.0)));
        assert_eq!((e.stop_pct, e.stop_price, e.sell_at), (4.0, 96.0, 112.5));
        assert_eq!(e.stop_reason, "2× its usual daily move of 2.0%");
        assert_eq!(e.reward_to_risk, 3.1);

        // Old high 25% away: widened to 3×.
        let e = exits(&reading(100.0, 125.0, Some(2.0)));
        assert_eq!((e.stop_pct, e.stop_price), (6.0, 94.0));
        assert!(e.stop_reason.starts_with("3× its usual daily move of 2.0%, widened"));

        // A calm stock gets the 3% minimum; a wild one the 15% maximum.
        let e = exits(&reading(100.0, 112.5, Some(0.8)));
        assert_eq!(e.stop_pct, 3.0);
        assert!(e.stop_reason.ends_with("raised to the 3.0% minimum"));
        let e = exits(&reading(100.0, 140.0, Some(6.0)));
        assert_eq!(e.stop_pct, 15.0);
        assert!(e.stop_reason.ends_with("capped at the 15.0% maximum"));

        let e = exits(&reading(100.0, 112.5, None));
        assert_eq!(e.stop_pct, 3.0);
        assert!(e.stop_reason.contains("couldn't be read"));
    }

    #[test]
    fn the_budget_buys_whole_shares() {
        let r = reading(104.0, 120.0, Some(2.0));
        let e = exits(&r);
        let s = size(r.price, &e, 633.0);
        assert_eq!(s.shares, 6);
        assert_eq!(s.cost, 624.0);
        assert_eq!(s.gain_at_sell, 96.0);
        assert_eq!(s.loss_at_stop, round2(6.0 * (104.0 - e.stop_price)));
        assert_eq!(size(700.0, &e, 633.0).shares, 0);
    }

    #[test]
    fn the_stock_rule_comes_from_the_same_history() {
        // $40 now, 200-day average about $45: removed.
        let closes = vec![45.0; 200];
        let v = stock_rule_verdict("XYZ", &closes, 40.0, Some(5e9));
        assert!(!v.allowed);
        // $40 now but normally $120: a pricey name that's temporarily down.
        let closes = vec![120.0; 200];
        assert!(stock_rule_verdict("XYZ", &closes, 40.0, Some(5e9)).allowed);
    }

    fn checked(symbol: &str, closes: Option<Vec<f64>>, cap: f64) -> Checked {
        Checked {
            symbol: symbol.into(),
            name: format!("{symbol} Inc"),
            sector: None,
            market_cap: Some(cap),
            bars: closes.map(|c| bars(&c)),
        }
    }

    #[test]
    fn the_funnel_counts_each_rule_and_ranks_the_picks() {
        let at = Utc::now().with_timezone(&New_York);
        // Same shape at a higher price: same percentages, same ranking inputs.
        let scaled = |k: f64| fell_then_turned(8).iter().map(|c| c * k).collect::<Vec<_>>();
        // A deeper fall ranks first: more room to the old high per dollar of stop.
        let mut deep = vec![200.0; 41];
        deep.extend((1..=30).map(|i| 200.0 - i as f64 * 3.0)); // to 110 (45% fall)
        deep.extend((0..8).map(|i| 111.0 + i as f64 * 2.0));
        let c = vec![
            checked("AAA", Some(scaled(1.0)), 5e9),
            checked("BBB", Some(deep), 5e9),
            checked("CCC", Some(fell_then_turned(0)), 5e9), // still falling
            checked("DDD", None, 5e9),                      // prices unreadable
            checked("EEE", Some(scaled(0.4)), 5e9),         // $41.60: breaks the stock rule
        ];
        let scan = assemble(at, c);
        assert_eq!(
            scan.funnel,
            Funnel {
                checked: 5,
                unreadable: 1,
                fell_15pct: 4,
                still_10pct_below_old_high: 4,
                back_above_20d_in_last_2_weeks: 3,
                removed_by_stock_rule: 1,
                qualified: 2,
            }
        );
        let order: Vec<&str> = scan.candidates.iter().map(|c| c.symbol.as_str()).collect();
        assert_eq!(order, ["BBB", "AAA"]);
        assert_eq!(scan.removed_by_stock_rule[0].0, "EEE");

        let json = to_json(&scan, Some(633.0), None);
        let first = &json["picks"][0];
        assert_eq!(first["symbol"], "BBB");
        assert!(first["sell_at"].as_f64().unwrap() > first["price"].as_f64().unwrap());
        assert!(first["stop_price"].as_f64().unwrap() < first["price"].as_f64().unwrap());
        assert!(first["shares"].as_u64().unwrap() >= 1);
        assert!(first.get("gain_at_sell").is_some());
        assert_eq!(json["funnel"]["qualified"], 2);
        assert_eq!(json["removed_by_stock_rule"][0]["symbol"], "EEE");
        // 1 of 5 unreadable is fine; 2 of 5 means the search only partly ran.
        assert_eq!(json["partial_search"], false);
        assert!(is_partial(&Funnel { checked: 5, unreadable: 2, ..Default::default() }));
        // Without a budget, no share counts.
        assert!(to_json(&scan, None, None)["picks"][0].get("shares").is_none());
    }

    /// The app's own FMP key, read from its encrypted store (read-only).
    fn app_fmp_key() -> String {
        let dir = std::path::PathBuf::from(std::env::var("HOME").unwrap())
            .join("Library/Application Support/com.openalgo.desktop");
        let security = crate::security::SecurityManager::new(dir.clone()).unwrap();
        let conn = rusqlite::Connection::open_with_flags(
            dir.join("openalgo.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let (encrypted, nonce): (String, String) = conn
            .query_row(
                "SELECT api_key_encrypted, api_key_nonce FROM provider_api_keys WHERE provider = 'fmp'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("FMP key saved in the app");
        security.decrypt(&encrypted, &nonce).unwrap()
    }

    /// The real search with the app's FMP key (about 250 FMP calls):
    /// `cargo test --lib live_ladder_search -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_ladder_search() {
        let _ = tracing_subscriber::fmt().with_max_level(tracing::Level::WARN).try_init();
        let fmp = FmpClient::new(reqwest::Client::new(), app_fmp_key());
        let started = Instant::now();
        let json = find_risers(&fmp, Some(633.0)).await.unwrap();
        println!("took {:?}", started.elapsed());
        println!("{}", serde_json::to_string_pretty(&json).unwrap());
        assert!(json["funnel"]["checked"].as_u64().unwrap() > 100);
    }

    /// Ladder Watch suggestions with real FMP prices: NVDA at this morning's
    /// pre-market $139.46, and CMI from its last close.
    /// `cargo test --lib live_ladder_suggestion -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_ladder_suggestion() {
        let fmp = FmpClient::new(reqwest::Client::new(), app_fmp_key());
        let nvda = suggest(&fmp, "nvda", Some(139.46), Some(1000.0)).await.unwrap();
        println!("{}", serde_json::to_string_pretty(&nvda).unwrap());
        assert!(nvda.price_is_live && nvda.stop_price < 139.46);
        let cmi = suggest(&fmp, "CMI", None, None).await.unwrap();
        println!("{}", serde_json::to_string_pretty(&cmi).unwrap());
        assert!(!cmi.price_is_live && cmi.stop_price < cmi.price);
    }
}
