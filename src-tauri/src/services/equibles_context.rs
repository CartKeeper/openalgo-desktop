//! Equibles facts for the AI features that are handed their data in the
//! prompt instead of calling tools: Fundamentals "AI Analysis & Strategy",
//! Run full analysis (the staged analyzer's dossier), the Goldman Sax &
//! Violins briefs, and the Scenario Comparison Report.
//!
//! Per symbol: short interest and insider sentiment, plus the last earnings
//! call's brief and the buyback status for a single-symbol analysis. Requests
//! are built by the AI tools' own plans, so an answer cached by one is free
//! for the other. A report over many holdings fetches for its five largest and
//! uses only what is already cached for the rest, to keep within the Free
//! plan's 100 requests a day.

use crate::services::equibles_service::{Equibles, Fetched};
use crate::services::equibles_tools::{plan, Plan, EARNINGS_TOOL, EVENTS_TOOL, OWNERSHIP_TOOL, SHORT_TOOL};
use serde_json::{json, Value};

/// Holdings a multi-holding report fetches for; the rest come from the cache only.
pub const FETCHED_HOLDINGS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fetch {
    /// Ask Equibles when the cache has nothing.
    Network,
    /// Use the cache only; send nothing.
    CacheOnly,
}

/// What the AI is told about one symbol, with the oldest fetch date behind it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SymbolFacts {
    pub symbol: String,
    pub lines: Vec<String>,
    pub fetched_at: Option<String>,
}

/// `143471087` → `143.5M`.
fn count(n: f64) -> String {
    let a = n.abs();
    let (v, unit) = if a >= 1e9 { (n / 1e9, "B") } else if a >= 1e6 { (n / 1e6, "M") } else if a >= 1e3 { (n / 1e3, "K") } else { (n, "") };
    if unit.is_empty() { format!("{v:.0}") } else { format!("{v:.1}{unit}") }
}

fn dollars(n: f64) -> String {
    format!("{}${}", if n < 0.0 { "-" } else { "" }, count(n.abs()))
}

fn first(body: &Value) -> Option<&Value> {
    body["data"].as_array().and_then(|r| r.first())
}

/// The newest FINRA short-interest settlement.
pub fn short_interest_line(body: &Value) -> Option<String> {
    let r = first(body)?;
    let shares = r["shortPosition"].as_f64()?;
    let mut s = format!("short interest {} shares", count(shares));
    if let Some(change) = r["changeInShortPosition"].as_f64() {
        s.push_str(&format!(" ({}{} vs the prior report)", if change >= 0.0 { "+" } else { "" }, count(change)));
    }
    if let Some(dtc) = r["daysToCover"].as_f64() {
        s.push_str(&format!(", {dtc:.1} days to cover"));
    }
    if let Some(date) = r["settlementDate"].as_str() {
        s.push_str(&format!(" (settled {date})"));
    }
    Some(s)
}

/// Insider buying score against every scored stock.
pub fn insider_line(body: &Value) -> Option<String> {
    let r = first(body)?;
    let score = r["score"].as_f64()?;
    let mut s = format!("insider sentiment {score:.0}/100");
    if let (Some(rank), Some(total)) = (r["rank"].as_i64(), body["totalScored"].as_i64()) {
        s.push_str(&format!(" (rank {rank} of {total}"));
        if let Some(days) = body["windowDays"].as_i64() {
            s.push_str(&format!(", last {days} days"));
        }
        s.push(')');
    }
    if let (Some(b), Some(sl)) = (r["distinctBuyers"].as_i64(), r["distinctSellers"].as_i64()) {
        s.push_str(&format!(": {b} insiders bought, {sl} sold"));
    }
    if let Some(net) = r["netBuyValue"].as_f64() {
        s.push_str(&format!(", net {}", dollars(net)));
    }
    if r["isClusterBuy"].as_bool() == Some(true) {
        s.push_str(", a cluster buy");
    }
    Some(s)
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_string()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

/// The last earnings call's brief: summary and the first bullish and bearish points.
pub fn brief_lines(body: &Value) -> Vec<String> {
    let Some(r) = first(body) else { return Vec::new() };
    let mut out = Vec::new();
    let call = match (r["fiscalYear"].as_i64(), r["fiscalQuarter"].as_i64()) {
        (Some(y), Some(q)) => format!("FY{y} Q{q} call"),
        _ => "last earnings call".to_string(),
    };
    let date = r["callDate"].as_str().and_then(|d| d.get(..10)).map(|d| format!(" ({d})")).unwrap_or_default();
    if let Some(tldr) = r["tldr"].as_str() {
        out.push(format!("{call}{date}: {}", cut(tldr, 400)));
    }
    for (key, label) in [("bullish", "positive"), ("bearish", "negative")] {
        let points: Vec<String> = r[key].as_array().map(|p| p.iter().filter_map(|x| x.as_str()).take(3).map(|x| cut(x, 160)).collect()).unwrap_or_default();
        if !points.is_empty() {
            out.push(format!("{call} {label} points: {}", points.join(" | ")));
        }
    }
    out
}

/// Buyback authorization left and what was bought this fiscal year.
pub fn buyback_line(body: &Value) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(left) = body["remainingAuthorizedAmount"].as_f64() {
        let asof = body["remainingAuthorizedAsOf"].as_str().map(|d| format!(" as of {d}")).unwrap_or_default();
        parts.push(format!("{} of buyback authorization left{asof}", dollars(left)));
    }
    let ytd = &body["yearToDate"];
    if let Some(spent) = ytd["dollarsRepurchased"].as_f64() {
        let shares = ytd["sharesRepurchased"].as_f64().map(|s| format!(" ({} shares)", count(s))).unwrap_or_default();
        let span = match (ytd["periodStart"].as_str(), ytd["periodEnd"].as_str()) {
            (Some(a), Some(b)) => format!(" from {a} to {b}"),
            _ => String::new(),
        };
        parts.push(format!("bought back {}{shares}{span}", dollars(spent)));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

async fn fetch(eq: &Equibles, tool: &str, input: Value, how: Fetch) -> Option<Fetched> {
    let Ok((_, Plan::One(r))) = plan(tool, &input) else { return None };
    match how {
        Fetch::CacheOnly => eq.peek(&r.path, &r.query),
        Fetch::Network => match eq.get(&r.path, &r.query, r.ttl).await {
            Ok(f) => Some(f),
            Err(e) => {
                tracing::info!("Equibles facts for {}: {} unavailable: {}", input["symbol"], input["dataset"], e);
                None
            }
        },
    }
}

/// Short interest and insider sentiment for `symbol`, and with `call_and_buybacks`
/// the last call's brief and the buyback status.
pub async fn symbol_facts(eq: &Equibles, symbol: &str, call_and_buybacks: bool, how: Fetch) -> SymbolFacts {
    let s = symbol.trim().to_uppercase();
    let mut facts = SymbolFacts { symbol: s.clone(), ..Default::default() };
    /// Add `lines`, keeping the oldest fetch date behind them.
    fn note(f: &Fetched, lines: Vec<String>, facts: &mut SymbolFacts) {
        if lines.is_empty() {
            return;
        }
        facts.lines.extend(lines);
        if facts.fetched_at.as_deref().map_or(true, |at| f.fetched_at.as_str() < at) {
            facts.fetched_at = Some(f.fetched_at.clone());
        }
    }
    if let Some(f) = fetch(eq, SHORT_TOOL, json!({"symbol": s, "dataset": "short_interest"}), how).await {
        note(&f, short_interest_line(&f.body).into_iter().collect(), &mut facts);
    }
    if let Some(f) = fetch(eq, OWNERSHIP_TOOL, json!({"symbol": s, "dataset": "insider_sentiment"}), how).await {
        note(&f, insider_line(&f.body).into_iter().collect(), &mut facts);
    }
    if call_and_buybacks {
        if let Some(f) = fetch(eq, EARNINGS_TOOL, json!({"symbol": s, "dataset": "latest_brief"}), how).await {
            note(&f, brief_lines(&f.body), &mut facts);
        }
        if let Some(f) = fetch(eq, EVENTS_TOOL, json!({"symbol": s, "dataset": "buybacks"}), how).await {
            note(&f, buyback_line(&f.body).into_iter().collect(), &mut facts);
        }
    }
    facts
}

/// One line per holding (largest first) with Equibles facts: the five largest
/// fetched, the rest from the cache only. Holdings with nothing are left out.
pub async fn holdings_lines(eq: Option<&Equibles>, symbols_largest_first: &[String]) -> Vec<String> {
    let Some(eq) = eq else { return Vec::new() };
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (i, symbol) in symbols_largest_first.iter().filter(|s| seen.insert(s.trim().to_uppercase())).enumerate() {
        let how = if i < FETCHED_HOLDINGS { Fetch::Network } else { Fetch::CacheOnly };
        let facts = symbol_facts(eq, symbol, false, how).await;
        if !facts.lines.is_empty() {
            let when = facts.fetched_at.as_deref().and_then(|t| t.get(..10)).map(|d| format!(" [fetched {d}]")).unwrap_or_default();
            out.push(format!("{}: {}{when}", facts.symbol, facts.lines.join("; ")));
        }
    }
    out
}

/// The prompt section for `lines` (empty when there are none).
pub fn section(lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "\n# Short interest and insider activity (Equibles: FINRA short-interest reports and SEC insider filings)\n",
    );
    for l in lines {
        s.push_str(&format!("- {l}\n"));
    }
    s.push_str("Cite these as Equibles figures with their dates; holdings not listed have no Equibles data here.\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/../tests/fixtures/equibles/{}.json", env!("CARGO_MANIFEST_DIR"), name);
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
    }

    #[test]
    fn short_interest_reads_as_a_sentence_with_its_date() {
        assert_eq!(
            short_interest_line(&fixture("short_interest")).unwrap(),
            "short interest 143.5M shares (-1.3M vs the prior report), 2.8 days to cover (settled 2026-11-13)"
        );
    }

    #[test]
    fn insider_sentiment_names_the_score_rank_and_net_value() {
        assert_eq!(
            insider_line(&fixture("insider_sentiment")).unwrap(),
            "insider sentiment 26/100 (rank 1557 of 2050, last 90 days): 0 insiders bought, 1 sold, net -$535.8M"
        );
    }

    #[test]
    fn the_brief_gives_the_summary_and_three_points_each_way() {
        let lines = brief_lines(&fixture("earnings_briefs"));
        assert!(lines[0].starts_with("FY2027 Q3 call (2026-11-17): Q3 revenue hit a record $115.8 billion"), "{}", lines[0]);
        assert!(lines[1].starts_with("FY2027 Q3 call positive points: "));
        assert_eq!(lines[1].matches(" | ").count(), 2);
        assert!(lines[2].starts_with("FY2027 Q3 call negative points: "));
    }

    #[test]
    fn buybacks_say_what_is_left_and_what_was_bought() {
        let line = buyback_line(&fixture("buyback_programs")).unwrap();
        assert!(line.starts_with("$227.3B of buyback authorization left as of 2026-10-25; bought back $39.0B (203.0M shares) from 2026-01-26 to 2026-07-26"), "{line}");
    }

    #[test]
    fn a_section_only_when_there_is_something_to_say() {
        assert_eq!(section(&[]), "");
        let s = section(&["NVDA: short interest 143.5M shares".to_string()]);
        assert!(s.contains("# Short interest and insider activity (Equibles"));
        assert!(s.contains("- NVDA: short interest 143.5M shares\n"));
    }

    /// Live: the report lines for one holding (two Equibles requests), then the
    /// same from the cache only.
    /// `EQUIBLES_API_KEY=eq_… cargo test --lib live_holdings_lines -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_holdings_lines() {
        let key = std::env::var("EQUIBLES_API_KEY").expect("EQUIBLES_API_KEY");
        let dir = tempfile::tempdir().unwrap();
        let sqlite = std::sync::Arc::new(crate::db::sqlite::SqliteDb::new(&dir.path().join("live.db")).unwrap());
        let clock: std::sync::Arc<dyn crate::clock::Clock> = std::sync::Arc::new(crate::clock::SystemClock);
        let eq = Equibles::new(crate::providers::equibles::EquiblesClient::new(reqwest::Client::new(), key), sqlite.clone(), clock.clone());

        let lines = holdings_lines(Some(&eq), &["AAPL".to_string()]).await;
        println!("{}", section(&lines));
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("AAPL: short interest ") && lines[0].contains("insider sentiment "), "{}", lines[0]);

        let cached = symbol_facts(&eq, "AAPL", false, Fetch::CacheOnly).await;
        assert_eq!(cached.lines.len(), 2, "both facts come back from the cache");
        let usage = crate::services::equibles_service::usage_today(&sqlite, clock.as_ref()).unwrap();
        println!("usage: {usage:?}");
        assert_eq!(usage.requests, 2);
    }

    #[test]
    fn counts_and_dollars_read_short() {
        assert_eq!(count(143471087.0), "143.5M");
        assert_eq!(count(-1320385.0), "-1.3M");
        assert_eq!(dollars(-535783962.811), "-$535.8M");
        assert_eq!(dollars(227300000000.0), "$227.3B");
        assert_eq!(count(950.0), "950");
    }
}
