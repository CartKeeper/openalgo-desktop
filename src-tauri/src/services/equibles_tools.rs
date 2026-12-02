//! The four Equibles tools of the AI tool loop (AI Research, Briefing, the
//! Analyze-with-Claude chat): short selling, ownership, earnings & filings
//! intelligence, corporate events. FMP has none of this data, so these tools
//! have no backup: when Equibles cannot answer, the tool says why.
//!
//! Each call names one `dataset` and costs at most one Equibles request
//! (the congress net-worth lookup costs two: name, then member), nothing when
//! cached. Answers are trimmed to fit the tool loop's 4,000-byte result cut
//! whole, so the cut never drops a field.

use crate::error::{AppError, Result};
use crate::providers::anthropic::ToolDefinition;
use crate::providers::equibles::EquiblesError;
use crate::services::equibles_service::{Equibles, Fetched};
use crate::state::AppState;
use chrono::Duration;
use serde_json::{json, Value};

pub const SHORT_TOOL: &str = "get_short_selling_data";
pub const OWNERSHIP_TOOL: &str = "get_ownership_data";
pub const EARNINGS_TOOL: &str = "get_earnings_intelligence";
pub const EVENTS_TOOL: &str = "get_corporate_events";

/// Whether `name` is one of these tools.
pub fn is_equibles_tool(name: &str) -> bool {
    matches!(name, SHORT_TOOL | OWNERSHIP_TOOL | EARNINGS_TOOL | EVENTS_TOOL)
}

pub fn tool_definitions() -> Vec<ToolDefinition> {
    let limit = json!({"type": "integer", "description": "Rows to return (default depends on the dataset, max 20)"});
    let symbol = json!({"type": "string", "description": "US stock or ETF ticker (e.g., \"NVDA\")"});
    vec![
        ToolDefinition {
            name: SHORT_TOOL.to_string(),
            description: "Short-selling data for a US stock or ETF (Equibles, from FINRA and the SEC). Datasets: short_interest (shares short and days to cover, twice a month), short_volume (daily short share of volume), fails_to_deliver (shares sold but not delivered), off_exchange_volume (weekly dark-pool and other off-exchange volume), squeeze_score (0-100 short-squeeze score with its rank among all scored stocks and the inputs behind it). One dataset per call.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "symbol": symbol,
                    "dataset": {"type": "string", "enum": ["short_interest", "short_volume", "fails_to_deliver", "off_exchange_volume", "squeeze_score"], "description": "Which data (default: short_interest)"},
                    "limit": limit
                },
                "required": ["symbol"]
            }),
        },
        ToolDefinition {
            name: OWNERSHIP_TOOL.to_string(),
            description: "Who owns a US stock and how that is changing (Equibles, from 13F, 13D/13G, Forms 3/4/5/144 and congressional disclosures). Datasets: summary (institutions, insiders and funds as a share of shares outstanding), institutional_trend (13F shares and holder count by quarter), institutional_activity (the biggest 13F buyers and sellers last quarter), activist_stakes (13D/13G holders of 5% or more), insider_sentiment (insider buying score over 90 days, ranked against every scored stock), planned_insider_sales (Form 144 notices of intended insider sales), congress_member_net_worth (a member of Congress's reported net worth by year; give member_name, no symbol). For individual insider buys and sells use get_insider_trading.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "symbol": symbol,
                    "dataset": {"type": "string", "enum": ["summary", "institutional_trend", "institutional_activity", "activist_stakes", "insider_sentiment", "planned_insider_sales", "congress_member_net_worth"], "description": "Which data"},
                    "member_name": {"type": "string", "description": "Member of Congress, for congress_member_net_worth (e.g., \"Nancy Pelosi\")"},
                    "limit": limit
                },
                "required": ["dataset"]
            }),
        },
        ToolDefinition {
            name: EARNINGS_TOOL.to_string(),
            description: "Earnings-call and SEC-filing intelligence for a US company (Equibles). Datasets: latest_brief (the last earnings call: summary, bullish and bearish points, guidance against what was reported, quotes), call_tone (tone and hedging scores and the call's themes), guidance (what the company guided, with what it later reported), search_filings (passages from the company's filings and call transcripts about `query`), read_filing (passages inside one document, by document_id from search_filings or recent_filings, about `query`), recent_filings (the company's latest SEC filings and call transcripts, newest first: form, date, 8-K items, a one-line summary and the document_id; `form` narrows it, e.g. \"8-K\"), press_releases (the company's latest press releases, newest first: date and title). For a raw transcript use get_earnings_transcript.".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "symbol": symbol,
                    "dataset": {"type": "string", "enum": ["latest_brief", "call_tone", "guidance", "search_filings", "read_filing", "recent_filings", "press_releases"], "description": "Which data"},
                    "form": {"type": "string", "description": "Only this form, for recent_filings (e.g., \"8-K\", \"10-Q\")"},
                    "query": {"type": "string", "description": "Words to find, for search_filings and read_filing (e.g., \"data center revenue\")"},
                    "document_id": {"type": "string", "description": "Document id from search_filings, for read_filing"},
                    "limit": limit
                },
                "required": ["dataset"]
            }),
        },
        ToolDefinition {
            name: EVENTS_TOOL.to_string(),
            description: "Corporate events from a US company's filings (Equibles). Datasets: buybacks (authorizations, the amount left, shares bought by year and quarter), atm_programs (at-the-market programs selling new shares), executive_changes (8-K appointments, resignations, retirements), executive_pay (proxy compensation by executive, latest year), government_contracts (US federal awards, largest first), debt_profile (stated debt balances and the company's notes and credit facilities), fda_catalysts (upcoming FDA advisory-committee meetings, market-wide: no symbol).".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "symbol": symbol,
                    "dataset": {"type": "string", "enum": ["buybacks", "atm_programs", "executive_changes", "executive_pay", "government_contracts", "debt_profile", "fda_catalysts"], "description": "Which data"},
                    "limit": limit
                },
                "required": ["dataset"]
            }),
        },
    ]
}

/// One Equibles request a dataset makes.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub path: String,
    pub query: Vec<(&'static str, String)>,
    pub ttl: Duration,
}

/// What a tool call asks Equibles for.
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    /// One request.
    One(Request),
    /// Find a member of Congress by name, then read the member's net worth.
    CongressNetWorth { member_query: String, limit: i64 },
}

fn req(path: String, query: Vec<(&'static str, String)>, ttl: Duration) -> Plan {
    Plan::One(Request { path, query, ttl })
}

/// The ticker, upper-cased, and safe to put in a path.
fn ticker(input: &Value) -> Result<String> {
    let s = input["symbol"].as_str().map(str::trim).unwrap_or_default().to_uppercase();
    if s.is_empty() {
        return Err(AppError::Validation("symbol is required for this dataset".to_string()));
    }
    if !s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':')) {
        return Err(AppError::Validation(format!("not a ticker: {}", s)));
    }
    Ok(s)
}

fn text<'a>(input: &'a Value, key: &str) -> Result<&'a str> {
    input[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::Validation(format!("{} is required for this dataset", key)))
}

/// The tool call's dataset and the request(s) it costs.
pub fn plan(tool: &str, input: &Value) -> Result<(String, Plan)> {
    let lim = |default: i64| input["limit"].as_i64().unwrap_or(default).clamp(1, 20);
    let day = Duration::days(1);
    let dataset = input["dataset"].as_str().map(str::to_string);

    let (dataset, plan) = match tool {
        SHORT_TOOL => {
            let ds = dataset.unwrap_or_else(|| "short_interest".to_string());
            let t = ticker(input)?;
            let p = match ds.as_str() {
                "short_interest" => req(format!("/stocks/{t}/short-interest"), vec![("limit", lim(6).to_string())], Duration::days(3)),
                "short_volume" => req(format!("/stocks/{t}/short-volume"), vec![("limit", lim(10).to_string())], Duration::hours(12)),
                "fails_to_deliver" => req(format!("/stocks/{t}/fails-to-deliver"), vec![("limit", lim(6).to_string())], Duration::days(3)),
                "off_exchange_volume" => req(format!("/stocks/{t}/off-exchange-volume"), vec![("limit", lim(6).to_string())], Duration::days(3)),
                "squeeze_score" => req("/short-squeeze-scores".to_string(), vec![("ticker", t)], day),
                other => return Err(unknown(tool, other)),
            };
            (ds, p)
        }
        OWNERSHIP_TOOL => {
            let ds = dataset.ok_or_else(|| AppError::Validation("dataset is required".to_string()))?;
            let p = match ds.as_str() {
                "congress_member_net_worth" => Plan::CongressNetWorth { member_query: text(input, "member_name")?.to_string(), limit: lim(6) },
                "summary" => req(format!("/stocks/{}/ownership-summary", ticker(input)?), vec![], Duration::days(7)),
                "institutional_trend" => req(format!("/stocks/{}/institutional-ownership", ticker(input)?), vec![("periods", lim(8).to_string())], Duration::days(7)),
                "institutional_activity" => req(format!("/stocks/{}/institutional-activity", ticker(input)?), vec![("limit", lim(5).to_string())], Duration::days(7)),
                "activist_stakes" => req(format!("/stocks/{}/beneficial-ownership", ticker(input)?), vec![("limit", lim(5).to_string())], Duration::days(3)),
                "insider_sentiment" => req("/insider-sentiment-scores".to_string(), vec![("ticker", ticker(input)?)], day),
                "planned_insider_sales" => req(format!("/stocks/{}/proposed-sales", ticker(input)?), vec![("limit", lim(5).to_string())], day),
                other => return Err(unknown(tool, other)),
            };
            (ds, p)
        }
        EARNINGS_TOOL => {
            let ds = dataset.ok_or_else(|| AppError::Validation("dataset is required".to_string()))?;
            let p = match ds.as_str() {
                "latest_brief" => req(format!("/stocks/{}/earnings-briefs", ticker(input)?), vec![("limit", "1".to_string())], day),
                "call_tone" => req(format!("/stocks/{}/call-insights", ticker(input)?), vec![("limit", lim(1).min(8).to_string())], day),
                "guidance" => req(format!("/stocks/{}/guidance", ticker(input)?), vec![("maxReleases", "2".to_string())], day),
                "search_filings" => req(
                    format!("/stocks/{}/filings/search", ticker(input)?),
                    vec![("query", text(input, "query")?.to_string()), ("limit", lim(3).to_string())],
                    day,
                ),
                "recent_filings" => {
                    let mut query = vec![("limit", lim(5).to_string())];
                    if let Some(form) = input["form"].as_str().map(str::trim).filter(|f| !f.is_empty()) {
                        if !form.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                            return Err(AppError::Validation(format!("not a form type: {}", form)));
                        }
                        query.push(("documentType", form.to_string()));
                    }
                    req(format!("/stocks/{}/filings", ticker(input)?), query, Duration::hours(6))
                }
                "press_releases" => req(format!("/stocks/{}/ir-news", ticker(input)?), vec![("limit", lim(5).to_string())], Duration::hours(6)),
                "read_filing" => {
                    let id = text(input, "document_id")?;
                    if !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                        return Err(AppError::Validation(format!("not a document id: {}", id)));
                    }
                    req(
                        format!("/filings/{id}/search"),
                        vec![("query", text(input, "query")?.to_string()), ("limit", lim(3).to_string())],
                        Duration::days(30),
                    )
                }
                other => return Err(unknown(tool, other)),
            };
            (ds, p)
        }
        EVENTS_TOOL => {
            let ds = dataset.ok_or_else(|| AppError::Validation("dataset is required".to_string()))?;
            let p = match ds.as_str() {
                "fda_catalysts" => req("/fda/catalysts".to_string(), vec![("limit", lim(10).to_string())], day),
                "buybacks" => req(format!("/stocks/{}/buyback-programs", ticker(input)?), vec![], Duration::days(7)),
                "atm_programs" => req(format!("/stocks/{}/atm-programs", ticker(input)?), vec![], Duration::days(7)),
                "executive_changes" => req(format!("/stocks/{}/executive-changes", ticker(input)?), vec![("limit", lim(8).to_string())], day),
                "executive_pay" => req(format!("/stocks/{}/executive-compensation", ticker(input)?), vec![("years", "1".to_string())], Duration::days(30)),
                "government_contracts" => req(format!("/stocks/{}/government-contracts", ticker(input)?), vec![("limit", lim(5).to_string())], Duration::days(7)),
                "debt_profile" => req(
                    format!("/stocks/{}/debt-profile", ticker(input)?),
                    vec![("instrumentLimit", "5".to_string()), ("reportedTotalLimit", "5".to_string())],
                    Duration::days(7),
                ),
                other => return Err(unknown(tool, other)),
            };
            (ds, p)
        }
        other => return Err(AppError::Provider(format!("Unknown tool: {}", other))),
    };
    Ok((dataset, plan))
}

fn unknown(tool: &str, dataset: &str) -> AppError {
    AppError::Validation(format!("{} has no dataset \"{}\"", tool, dataset))
}

/// A filing list names each document `id`, which the trimmer drops as noise;
/// read_filing needs it, so it is kept as `document_id`.
fn name_document_ids(body: &mut Value) {
    if let Some(rows) = body["data"].as_array_mut() {
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            if let Some(id) = row.remove("id") {
                row.insert("document_id".to_string(), id);
            }
        }
    }
}

/// Fields that cost bytes and tell the model nothing.
fn dropped(key: &str) -> bool {
    key == "url"
        || key.ends_with("Url")
        || key == "cik"
        || key.ends_with("Cik")
        || matches!(
            key,
            "meta" | "coverage" | "accessionNumber" | "personId" | "rules" | "startSeconds" | "chunkIndex"
                | "startLineNumber" | "splitUnresolved" | "splitUnresolvedRows" | "splitBasisUnresolved"
                | "mayIncludeCaseFoldedSiblingVolume" | "exactListing" | "confidentialFilers" | "id"
        )
}

/// Five significant digits: `9.9097e-05` stays readable, `3775746999999.9995` loses its noise.
fn round_sig(f: f64) -> f64 {
    if f == 0.0 || !f.is_finite() || f.fract() == 0.0 {
        return f;
    }
    let exp = 4 - f.abs().log10().floor() as i32;
    // Only exact powers of ten (10^k, k >= 0) are used, so 37757 * 1e8 is
    // exactly 3775700000000 and 15667 / 100 is exactly the double for 156.67.
    if exp >= 0 {
        let factor = 10f64.powi(exp);
        (f * factor).round() / factor
    } else {
        let factor = 10f64.powi(-exp);
        (f / factor).round() * factor
    }
}

/// `value` with noise fields dropped, strings cut to `max_str` characters,
/// arrays to their first `max_items` rows and floats to five significant digits.
pub fn compact(value: &Value, max_str: usize, max_items: usize) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(k, v)| !dropped(k) && !v.is_null())
                .map(|(k, v)| (k.clone(), compact(v, max_str, max_items)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().take(max_items).map(|v| compact(v, max_str, max_items)).collect()),
        Value::String(s) if s.chars().count() > max_str => {
            Value::String(format!("{}…", s.chars().take(max_str).collect::<String>()))
        }
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(_), _) => value.clone(),
            (None, Some(f)) => json!(round_sig(f)),
            _ => value.clone(),
        },
        _ => value.clone(),
    }
}

/// The tool loop cuts results at 4,000 bytes; leave room for its own wrapping.
pub const RESULT_BUDGET: usize = 3600;

/// Compact `value` just enough to fit [`RESULT_BUDGET`], tightening step by step.
pub fn fit(value: &Value) -> Value {
    const STEPS: [(usize, usize); 7] = [(600, 10), (400, 8), (240, 6), (160, 5), (100, 4), (60, 3), (40, 2)];
    let mut last = value.clone();
    for (max_str, max_items) in STEPS {
        last = compact(value, max_str, max_items);
        if last.to_string().len() <= RESULT_BUDGET {
            break;
        }
    }
    last
}

/// The tool result: the trimmed answer, where it came from, and when.
fn answer(dataset: &str, subject: &str, fetched: &Fetched, extra: Option<(&str, Value)>) -> Value {
    let mut out = json!({
        "source": "equibles",
        "dataset": dataset,
        "subject": subject,
        "fetched_at": fetched.fetched_at,
        "data": fetched.body,
    });
    if let Some((k, v)) = extra {
        out[k] = v;
    }
    fit(&out)
}

/// What to tell the model when Equibles cannot answer. There is no backup for
/// these datasets, so it should say so rather than guess.
fn explain(err: EquiblesError) -> AppError {
    let reason = match &err {
        EquiblesError::OutForToday { reset_epoch, .. } => {
            let when = reset_epoch
                .and_then(|e| chrono::DateTime::from_timestamp(e, 0))
                .map(|t| t.with_timezone(&chrono_tz::America::New_York).format("%-I:%M %p ET").to_string())
                .unwrap_or_else(|| "00:00 UTC".to_string());
            format!("Equibles' daily requests are used up until {when}; this data has no other source in the app.")
        }
        EquiblesError::NotFound(m) => format!("Equibles has no such data ({m})."),
        EquiblesError::PlanGated(m) => format!("Not included in the Equibles Free plan ({m})."),
        _ => err.to_string(),
    };
    AppError::Provider(reason)
}

/// Run one of the four tools.
pub async fn execute(tool: &str, input: &Value, state: &AppState) -> Result<Value> {
    let (dataset, plan) = plan(tool, input)?;
    let equibles = Equibles::from_state(state)?
        .ok_or_else(|| AppError::Provider("No Equibles API key saved; add one in Data Providers.".to_string()))?;
    run(&equibles, &dataset, plan, input).await
}

async fn run(equibles: &Equibles, dataset: &str, plan: Plan, input: &Value) -> Result<Value> {
    match plan {
        Plan::One(r) => {
            let mut fetched = equibles.get(&r.path, &r.query, r.ttl).await.map_err(explain)?;
            if dataset == "recent_filings" {
                name_document_ids(&mut fetched.body);
            }
            let subject = input["symbol"].as_str().map(str::to_uppercase).unwrap_or_else(|| "market".to_string());
            Ok(answer(dataset, &subject, &fetched, None))
        }
        Plan::CongressNetWorth { member_query, limit } => {
            let found = equibles
                .get("/congress/members", &[("query", member_query.clone()), ("limit", "5".to_string())], Duration::days(30))
                .await
                .map_err(explain)?;
            let members = found.body["data"].as_array().cloned().unwrap_or_default();
            let Some(member) = members.first() else {
                return Err(AppError::Provider(format!("No member of Congress matches \"{}\".", member_query)));
            };
            let id = member["id"].as_str().unwrap_or_default();
            if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                return Err(AppError::Provider("Equibles returned a member without a usable id.".to_string()));
            }
            let worth = equibles
                .get(&format!("/congress/members/{id}/net-worth"), &[("limit", limit.to_string())], Duration::days(30))
                .await
                .map_err(explain)?;
            let name = member["name"].as_str().unwrap_or(&member_query).to_string();
            let others: Vec<Value> = members.iter().skip(1).filter_map(|m| m["name"].as_str().map(|n| json!(n))).collect();
            let member_info = json!({
                "name": name,
                "position": member["position"],
                "party": member["party"],
                "other_matches": others,
            });
            Ok(answer(dataset, &name, &worth, Some(("member", member_info))))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/../tests/fixtures/equibles/{}.json", env!("CARGO_MANIFEST_DIR"), name);
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
    }

    fn fetched(body: Value) -> Fetched {
        Fetched { body, fetched_at: "2026-12-02T02:00:00Z".to_string(), cached: false }
    }

    #[test]
    fn four_tools_with_a_dataset_each() {
        let defs = tool_definitions();
        assert_eq!(defs.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), [SHORT_TOOL, OWNERSHIP_TOOL, EARNINGS_TOOL, EVENTS_TOOL]);
        for d in &defs {
            assert!(d.input_schema["properties"]["dataset"]["enum"].as_array().unwrap().len() >= 5, "{}", d.name);
            assert!(is_equibles_tool(&d.name));
        }
        assert!(!is_equibles_tool("get_insider_trading"));
    }

    #[test]
    fn each_dataset_is_one_request_to_the_documented_endpoint() {
        let one = |tool: &str, input: Value| match plan(tool, &input).unwrap().1 {
            Plan::One(r) => r,
            other => panic!("{other:?}"),
        };
        let r = one(SHORT_TOOL, json!({"symbol": "nvda"}));
        assert_eq!((r.path.as_str(), r.query.clone(), r.ttl), ("/stocks/NVDA/short-interest", vec![("limit", "6".to_string())], Duration::days(3)));

        let r = one(SHORT_TOOL, json!({"symbol": "NVDA", "dataset": "squeeze_score"}));
        assert_eq!((r.path.as_str(), r.query.clone()), ("/short-squeeze-scores", vec![("ticker", "NVDA".to_string())]));

        let r = one(OWNERSHIP_TOOL, json!({"symbol": "NVDA", "dataset": "institutional_trend", "limit": 99}));
        assert_eq!((r.path.as_str(), r.query.clone()), ("/stocks/NVDA/institutional-ownership", vec![("periods", "20".to_string())]));

        let r = one(EARNINGS_TOOL, json!({"symbol": "NVDA", "dataset": "search_filings", "query": "data center revenue"}));
        assert_eq!(r.path, "/stocks/NVDA/filings/search");
        assert_eq!(r.query, vec![("query", "data center revenue".to_string()), ("limit", "3".to_string())]);

        let r = one(EARNINGS_TOOL, json!({"dataset": "read_filing", "document_id": "94eb36a4-2d5d-4417-9005-75dd868a8e9f", "query": "margin"}));
        assert_eq!(r.path, "/filings/94eb36a4-2d5d-4417-9005-75dd868a8e9f/search");

        let r = one(EVENTS_TOOL, json!({"dataset": "fda_catalysts"}));
        assert_eq!(r.path, "/fda/catalysts");

        let r = one(EARNINGS_TOOL, json!({"symbol": "NVDA", "dataset": "recent_filings", "form": "8-K"}));
        assert_eq!((r.path.as_str(), r.query.clone(), r.ttl), ("/stocks/NVDA/filings", vec![("limit", "5".to_string()), ("documentType", "8-K".to_string())], Duration::hours(6)));

        let r = one(EARNINGS_TOOL, json!({"symbol": "NVDA", "dataset": "press_releases", "limit": 3}));
        assert_eq!((r.path.as_str(), r.query.clone()), ("/stocks/NVDA/ir-news", vec![("limit", "3".to_string())]));

        assert_eq!(
            plan(OWNERSHIP_TOOL, &json!({"dataset": "congress_member_net_worth", "member_name": "Nancy Pelosi"})).unwrap().1,
            Plan::CongressNetWorth { member_query: "Nancy Pelosi".into(), limit: 6 }
        );
    }

    #[test]
    fn bad_input_is_refused_before_any_request() {
        assert!(plan(OWNERSHIP_TOOL, &json!({"dataset": "summary"})).is_err(), "no symbol");
        assert!(plan(OWNERSHIP_TOOL, &json!({"symbol": "NVDA"})).is_err(), "no dataset");
        assert!(plan(SHORT_TOOL, &json!({"symbol": "NVDA", "dataset": "nope"})).is_err());
        assert!(plan(SHORT_TOOL, &json!({"symbol": "../admin"})).is_err(), "not a ticker");
        assert!(plan(EARNINGS_TOOL, &json!({"symbol": "NVDA", "dataset": "search_filings"})).is_err(), "no query");
        assert!(plan(EARNINGS_TOOL, &json!({"dataset": "read_filing", "document_id": "a/../b", "query": "x"})).is_err());
        assert!(plan(OWNERSHIP_TOOL, &json!({"dataset": "congress_member_net_worth"})).is_err(), "no member");
        assert!(plan(EARNINGS_TOOL, &json!({"symbol": "NVDA", "dataset": "recent_filings", "form": "8-K&x=1"})).is_err(), "not a form");
    }

    #[test]
    fn every_real_answer_fits_the_tool_cut_whole() {
        for name in [
            "short_interest", "short_volume", "fails_to_deliver", "off_exchange_volume", "squeeze_score",
            "ownership_summary", "institutional_ownership", "institutional_activity", "beneficial_ownership",
            "insider_sentiment", "proposed_sales", "earnings_briefs", "call_insights", "guidance", "filing_search",
            "buyback_programs", "atm_programs", "executive_changes", "executive_compensation",
            "government_contracts", "debt_profile", "fda_catalysts", "congress_net_worth",
            "recent_filings", "press_releases",
        ] {
            let out = answer("d", "NVDA", &fetched(fixture(name)), None);
            let size = out.to_string().len();
            assert!(size <= RESULT_BUDGET, "{name}: {size} bytes");
            assert_eq!(out["source"], "equibles", "{name}");
            assert_eq!(out["fetched_at"], "2026-12-02T02:00:00Z", "{name}");
        }
    }

    #[test]
    fn trimming_keeps_the_numbers_that_matter() {
        let out = answer("short_interest", "AAPL", &fetched(fixture("short_interest")), None);
        let row = &out["data"]["data"][0];
        assert_eq!(row["settlementDate"], "2026-11-13");
        assert_eq!(row["shortPosition"], 143471087);
        assert_eq!(row["daysToCover"], 2.8);
        assert!(out["data"].get("meta").is_none(), "paging metadata dropped");

        let brief = answer("latest_brief", "NVDA", &fetched(fixture("earnings_briefs")), None);
        let tldr = brief["data"]["data"][0]["tldr"].as_str().unwrap();
        assert!(tldr.starts_with("Q3 revenue hit a record $115.8 billion"), "{tldr}");
        assert!(!brief["data"]["data"][0]["bullish"].as_array().unwrap().is_empty());

        let search = answer("search_filings", "NVDA", &fetched(fixture("filing_search")), None);
        assert_eq!(search["data"]["data"][0]["documentId"], "94eb36a4-2d5d-4417-9005-75dd868a8e9f", "read_filing needs the id");
        assert!(search["data"]["data"][0].get("url").is_none());

        let sentiment = answer("insider_sentiment", "NVDA", &fetched(fixture("insider_sentiment")), None);
        assert_eq!(sentiment["data"]["data"][0]["netSharesBoughtPercentOfShares"], -9.9097e-05);
        assert_eq!(sentiment["data"]["data"][0]["score"], 26.44);
    }

    #[test]
    fn a_filing_list_keeps_the_ids_read_filing_needs() {
        let mut body = fixture("recent_filings");
        name_document_ids(&mut body);
        let out = answer("recent_filings", "NVDA", &fetched(body), None);
        let row = &out["data"]["data"][0];
        assert_eq!(row["document_id"], "9ed9f264-5613-4e4e-90a3-949f0fd981e8");
        assert_eq!((row["documentTypeName"].as_str(), row["filedDate"].as_str()), (Some("8-K"), Some("2026-11-23")));
        assert!(row["summary"].as_str().unwrap().starts_with("NVIDIA reinstated Jensen Huang"));
        assert!(row.get("url").is_none() && row.get("accessionNumber").is_none());

        let pr = answer("press_releases", "NVDA", &fetched(fixture("press_releases")), None);
        assert_eq!(pr["data"]["data"][0]["title"], "NVIDIA Open Models Advance Frontier for Enterprises and Industries");
        assert_eq!(pr["data"]["data"][0]["publishedAt"], "2026-12-01T10:00:00Z");
    }

    #[test]
    fn running_out_of_requests_tells_the_model_when_and_that_there_is_no_backup() {
        let msg = explain(EquiblesError::OutForToday { message: "x".into(), reset_epoch: Some(1796256000) }).to_string();
        assert!(msg.contains("until 7:00 PM ET"), "{msg}");
        assert!(msg.contains("no other source"), "{msg}");
    }

    /// Live: one real request through the cache and budget, then the same
    /// question answered from the cache. Costs one Equibles request.
    /// `EQUIBLES_API_KEY=eq_… cargo test --lib live_equibles_tool -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn live_equibles_tool() {
        let key = std::env::var("EQUIBLES_API_KEY").expect("EQUIBLES_API_KEY");
        let dir = tempfile::tempdir().unwrap();
        let sqlite = std::sync::Arc::new(crate::db::sqlite::SqliteDb::new(&dir.path().join("live.db")).unwrap());
        let clock: std::sync::Arc<dyn crate::clock::Clock> = std::sync::Arc::new(crate::clock::SystemClock);
        let equibles = Equibles::new(crate::providers::equibles::EquiblesClient::new(reqwest::Client::new(), key), sqlite.clone(), clock.clone());
        let input = json!({"symbol": "AAPL", "dataset": "squeeze_score"});
        let (dataset, p) = plan(SHORT_TOOL, &input).unwrap();

        let out = run(&equibles, &dataset, p.clone(), &input).await.unwrap();
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
        assert_eq!(out["source"], "equibles");
        assert_eq!(out["data"]["data"][0]["ticker"], "AAPL");
        assert!(out.to_string().len() <= RESULT_BUDGET);

        run(&equibles, &dataset, p, &input).await.unwrap();
        let usage = crate::services::equibles_service::usage_today(&sqlite, clock.as_ref()).unwrap();
        println!("usage: {usage:?}");
        assert_eq!((usage.requests, usage.cache_hits), (1, 1));
    }

    #[test]
    fn round_sig_keeps_five_significant_digits() {
        assert_eq!(round_sig(3775746999999.9995), 3775700000000.0);
        assert_eq!(round_sig(0.012669140497925311), 0.012669);
        assert_eq!(round_sig(2.8), 2.8);
        assert_eq!(round_sig(156.67), 156.67);
    }
}
