//! Jason's stock rule (decided 2026-12-02). The AI never suggests, and the
//! Review Recommendations popup removes, a buy of:
//! - a stock worth under $300 million (a micro cap; ETFs are exempt from this part), or
//! - a stock or ETF at $50 a share or less, unless its 200-day average price is
//!   $100 or more (a normally pricey name that is temporarily down).
//!
//! Positions he already holds are exempt; the popup decides that, since it
//! knows the holdings. When the facts can't be read the buy is removed, never
//! waved through: the rule exists to keep these out.

use futures_util::future::join_all;
use serde::Serialize;

use crate::providers::fmp::FmpClient;
use crate::providers::yahoo::YahooClient;

/// Smallest company the AI may suggest, in dollars of market value.
pub const MIN_MARKET_CAP: f64 = 300_000_000.0;
/// At or below this share price a name needs a high average to qualify.
pub const LOW_PRICE: f64 = 50.0;
/// The 200-day average that lets a low-priced name through.
pub const HIGH_AVERAGE: f64 = 100.0;
/// Trading days in the average.
pub const AVERAGE_DAYS: usize = 200;

/// The rule as the AI is told it, in the system prompt every AI feature shares.
pub fn prompt_rule() -> String {
    format!(
        "## The user's stock rule (always applies)\n\
- Never suggest, list as an idea, or recommend buying a stock whose market value is under ${cap} million (a micro cap).\n\
- Never suggest, list as an idea, or recommend buying a stock or ETF priced ${low:.0} a share or less, unless its {days}-day average price is ${high:.0} or more (a normally pricey name that is temporarily down).\n\
- This covers every new idea, every pick and every BUY in ACTIONS_JSON, including names you pass on from the screener. It doesn't cover positions the user already holds: you can still discuss, protect, sell or add to those.\n\
- If the user asks about a stock that breaks the rule, answer the question, say plainly that it is outside their stock rule, and don't include a buy for it.\n\
- The app checks every buy against this rule and removes any that break it.",
        cap = (MIN_MARKET_CAP / 1_000_000.0) as i64,
        low = LOW_PRICE,
        days = AVERAGE_DAYS,
        high = HIGH_AVERAGE,
    )
}

/// What the rule needs to know about one symbol.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StockFacts {
    pub symbol: String,
    pub price: Option<f64>,
    /// Average close over the last `average_days` trading days.
    pub average: Option<f64>,
    /// Closes in the average: 200, or fewer for a recently listed name.
    pub average_days: usize,
    pub market_cap: Option<f64>,
    /// Yahoo's instrument type says ETF. None = unknown, judged as a stock.
    pub is_etf: Option<bool>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StockRuleVerdict {
    pub symbol: String,
    pub allowed: bool,
    /// Why it was removed, in plain words, e.g. "$18.40 a share, 200-day average $22.10".
    pub reason: Option<String>,
    pub facts: StockFacts,
}

fn money(n: f64) -> String {
    let cents = format!("{:.2}", n);
    let (whole, frac) = cents.split_once('.').unwrap_or((&cents, "00"));
    let mut grouped = String::new();
    for (i, c) in whole.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("${}.{}", grouped.chars().rev().collect::<String>(), frac)
}

fn company_size(cap: f64) -> String {
    if cap >= 1_000_000_000.0 {
        format!("${:.1} billion", cap / 1_000_000_000.0)
    } else {
        format!("${:.0} million", cap / 1_000_000.0)
    }
}

/// Applies the rule to one symbol's facts.
pub fn judge(facts: StockFacts) -> StockRuleVerdict {
    let verdict = |allowed: bool, reason: Option<String>| StockRuleVerdict {
        symbol: facts.symbol.clone(),
        allowed,
        reason,
        facts: facts.clone(),
    };

    let (Some(price), Some(average)) = (facts.price, facts.average) else {
        return verdict(false, Some("couldn't read its price history to check it".to_string()));
    };
    let is_etf = facts.is_etf == Some(true);

    // The price part first: it needs no company size, so its reason stays exact
    // even when the size can't be read.
    if price <= LOW_PRICE && average < HIGH_AVERAGE {
        let what = if is_etf { "fund" } else { "share" };
        return verdict(
            false,
            Some(format!(
                "{} a {}, {}-day average {}",
                money(price),
                what,
                facts.average_days,
                money(average)
            )),
        );
    }

    if !is_etf {
        match facts.market_cap {
            None => {
                return verdict(
                    false,
                    Some(format!(
                        "couldn't confirm the company is worth ${} million or more",
                        (MIN_MARKET_CAP / 1_000_000.0) as i64
                    )),
                )
            }
            Some(cap) if cap < MIN_MARKET_CAP => {
                return verdict(false, Some(format!("a micro cap, worth {}", company_size(cap))))
            }
            Some(_) => {}
        }
    }

    verdict(true, None)
}

/// Average of the last `n` closes (fewer if that's all there is), with the count used.
pub fn average_of_last(closes: &[f64], n: usize) -> Option<(f64, usize)> {
    let tail: Vec<f64> = closes.iter().rev().take(n).copied().filter(|c| *c > 0.0).collect();
    if tail.is_empty() {
        return None;
    }
    Some((tail.iter().sum::<f64>() / tail.len() as f64, tail.len()))
}

/// Reads one symbol's facts: price, type and closes from Yahoo's daily chart,
/// market value from FMP's quote (skipped for ETFs).
async fn read_facts(yahoo: &YahooClient, fmp: Option<&FmpClient>, symbol: &str) -> StockFacts {
    let mut facts = StockFacts {
        symbol: symbol.to_string(),
        price: None,
        average: None,
        average_days: 0,
        market_cap: None,
        is_etf: None,
    };

    match yahoo.get_chart_facts(symbol).await {
        Ok(chart) => {
            facts.price = chart.price;
            facts.is_etf = chart.instrument_type.map(|t| t.eq_ignore_ascii_case("ETF"));
            if let Some((avg, days)) = average_of_last(&chart.closes, AVERAGE_DAYS) {
                facts.average = Some(avg);
                facts.average_days = days;
            }
        }
        Err(e) => tracing::warn!("stock rule: Yahoo chart failed for {}: {}", symbol, e),
    }

    if facts.is_etf != Some(true) {
        if let Some(fmp) = fmp {
            match fmp.get_fmp_quote(symbol).await {
                Ok(quotes) => {
                    facts.market_cap = quotes
                        .iter()
                        .find(|q| q.symbol.eq_ignore_ascii_case(symbol))
                        .and_then(|q| q.market_cap)
                        .filter(|c| *c > 0.0);
                }
                Err(e) => tracing::warn!("stock rule: FMP quote failed for {}: {}", symbol, e),
            }
        }
    }

    facts
}

/// Checks every symbol (in parallel), one verdict each, in the order given.
pub async fn check(yahoo: &YahooClient, fmp: Option<&FmpClient>, symbols: &[String]) -> Vec<StockRuleVerdict> {
    join_all(symbols.iter().map(|s| async move { judge(read_facts(yahoo, fmp, s).await) })).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(price: f64, average: f64, cap: Option<f64>, etf: bool) -> StockFacts {
        StockFacts {
            symbol: "XYZ".to_string(),
            price: Some(price),
            average: Some(average),
            average_days: 200,
            market_cap: cap,
            is_etf: Some(etf),
        }
    }

    #[test]
    fn a_large_company_over_fifty_dollars_passes() {
        assert!(judge(facts(180.0, 150.0, Some(4.4e12), false)).allowed);
    }

    #[test]
    fn a_micro_cap_is_removed_whatever_its_price() {
        let v = judge(facts(120.0, 130.0, Some(120e6), false));
        assert!(!v.allowed);
        assert_eq!(v.reason.as_deref(), Some("a micro cap, worth $120 million"));
    }

    #[test]
    fn fifty_dollars_or_less_needs_a_hundred_dollar_average() {
        let v = judge(facts(18.4, 22.1, Some(2e9), false));
        assert_eq!(v.reason.as_deref(), Some("$18.40 a share, 200-day average $22.10"));
        assert!(!judge(facts(50.0, 99.99, Some(2e9), false)).allowed);
        // A pricey name that's temporarily down qualifies.
        assert!(judge(facts(48.0, 104.0, Some(2e9), false)).allowed);
        // Just over $50 is fine whatever the average.
        assert!(judge(facts(50.01, 30.0, Some(2e9), false)).allowed);
    }

    #[test]
    fn etfs_follow_the_price_rule_but_not_the_size_rule() {
        let v = judge(facts(27.1, 26.0, None, true));
        assert_eq!(v.reason.as_deref(), Some("$27.10 a fund, 200-day average $26.00"));
        assert!(judge(facts(520.0, 480.0, None, true)).allowed);
    }

    #[test]
    fn missing_facts_remove_the_buy() {
        let mut f = facts(180.0, 150.0, None, false);
        assert_eq!(
            judge(f.clone()).reason.as_deref(),
            Some("couldn't confirm the company is worth $300 million or more")
        );
        f.price = None;
        assert_eq!(judge(f).reason.as_deref(), Some("couldn't read its price history to check it"));
    }

    #[test]
    fn the_average_uses_the_last_200_closes_or_all_there_are() {
        let closes: Vec<f64> = (1..=250).map(|i| i as f64).collect();
        let (avg, days) = average_of_last(&closes, 200).unwrap();
        assert_eq!(days, 200);
        assert!((avg - 150.5).abs() < 1e-9); // mean of 51..=250
        assert_eq!(average_of_last(&[10.0, 20.0], 200), Some((15.0, 2)));
        assert_eq!(average_of_last(&[], 200), None);
    }

    #[test]
    fn the_prompt_states_the_same_numbers_the_check_uses() {
        let p = prompt_rule();
        assert!(p.contains("under $300 million (a micro cap)"));
        assert!(p.contains("priced $50 a share or less, unless its 200-day average price is $100 or more"));
        // The client full analysis has its own instructions, written out by hand.
        let staged = crate::services::staged_analysis::stages::SYSTEM_COMMON;
        assert!(staged.contains("worth under $300 million (a micro cap)"));
        assert!(staged.contains("$50 a share or less unless its 200-day average price is $100 or more"));
        assert_eq!((MIN_MARKET_CAP, LOW_PRICE, HIGH_AVERAGE, AVERAGE_DAYS), (300e6, 50.0, 100.0, 200));
    }

    /// Live (free, Yahoo only): `cargo test --lib live_stock_rule -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_stock_rule_yahoo_facts() {
        let yahoo = YahooClient::new(reqwest::Client::new());
        for (symbol, etf) in [("NVDA", false), ("SCHD", true), ("F", false)] {
            let facts = read_facts(&yahoo, None, symbol).await;
            println!("{:?} -> {:?}", facts, judge(facts.clone()).reason);
            assert!(facts.price.unwrap_or(0.0) > 0.0, "{symbol} price");
            assert_eq!(facts.average_days, 200, "{symbol} has a year of closes");
            assert_eq!(facts.is_etf, Some(etf), "{symbol} type");
        }
    }

    #[test]
    fn money_groups_thousands() {
        assert_eq!(money(1234.5), "$1,234.50");
        assert_eq!(money(18.4), "$18.40");
    }
}
