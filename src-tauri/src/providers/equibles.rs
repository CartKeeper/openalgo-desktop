//! Equibles REST API client (`https://api.equibles.com/v1`)
//!
//! US company data from primary sources: SEC filings and fundamentals, 13F
//! holdings, insider and congressional trades, short data, earnings-call
//! intelligence and corporate events. Bearer API key.
//!
//! Requests are counted per account per day (Free: 100, REST and MCP together,
//! reset at 00:00 UTC). A 400, 403 or 404 answer is charged like a success;
//! a 5xx or a failed connection is not. Each counted answer carries the day's
//! allowance in `X-RateLimit-Limit`, `X-RateLimit-Remaining` and
//! `X-RateLimit-Reset`. This client only speaks HTTP; caching and the daily
//! budget live in `services::equibles_service`.

use super::ProviderError;
use reqwest::header::HeaderMap;
use reqwest::Client;

pub const EQUIBLES_BASE_URL: &str = "https://api.equibles.com/v1";

/// The day's allowance as the last answer reported it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RateInfo {
    pub limit: Option<i64>,
    pub remaining: Option<i64>,
    /// Unix seconds of the next reset (the next UTC midnight).
    pub reset_epoch: Option<i64>,
}

impl RateInfo {
    fn from_headers(headers: &HeaderMap) -> Self {
        let num = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<i64>().ok())
        };
        Self {
            limit: num("x-ratelimit-limit"),
            remaining: num("x-ratelimit-remaining"),
            reset_epoch: num("x-ratelimit-reset"),
        }
    }
}

/// Why an Equibles request did not return data.
#[derive(Debug, Clone, PartialEq)]
pub enum EquiblesError {
    /// No Equibles key saved in Data Providers.
    NoKey,
    /// 401: the key is missing, wrong or revoked.
    BadKey(String),
    /// 403: the plan does not include this data, or the action is not allowed.
    PlanGated(String),
    /// 404: no such symbol, period or record.
    NotFound(String),
    /// 429: the day's requests are used up (or the answer would cost more than
    /// the day has left).
    OutForToday { message: String, reset_epoch: Option<i64> },
    /// 5xx or a request that failed before an answer: nothing was charged.
    Unavailable(String),
    /// Any other refusal (a 400 names the bad parameter).
    Rejected { status: u16, message: String },
    /// A 2xx whose body was not JSON.
    Parse(String),
}

impl std::fmt::Display for EquiblesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EquiblesError::NoKey => write!(f, "No Equibles API key saved (Data Providers)"),
            EquiblesError::BadKey(m) => write!(f, "Equibles rejected the API key: {}", m),
            EquiblesError::PlanGated(m) => write!(f, "Not included in the Equibles plan: {}", m),
            EquiblesError::NotFound(m) => write!(f, "Equibles has no data for this: {}", m),
            EquiblesError::OutForToday { message, .. } => {
                write!(f, "Equibles daily requests used up: {}", message)
            }
            EquiblesError::Unavailable(m) => write!(f, "Equibles unavailable: {}", m),
            EquiblesError::Rejected { status, message } => {
                write!(f, "Equibles refused the request (HTTP {}): {}", status, message)
            }
            EquiblesError::Parse(m) => write!(f, "Unreadable Equibles answer: {}", m),
        }
    }
}

impl From<EquiblesError> for ProviderError {
    fn from(err: EquiblesError) -> Self {
        match err {
            EquiblesError::NoKey => ProviderError::NoApiKey("Equibles".to_string()),
            EquiblesError::OutForToday { .. } => ProviderError::RateLimited(err.to_string()),
            EquiblesError::Parse(m) => ProviderError::Parse(m),
            other => ProviderError::ApiError(other.to_string()),
        }
    }
}

/// One answer: what it cost and what it held.
#[derive(Debug)]
pub struct Reply {
    /// The allowance the answer reported (empty when it carried no headers).
    pub rate: RateInfo,
    /// Whether Equibles counted the request against the day.
    pub charged: bool,
    pub result: Result<serde_json::Value, EquiblesError>,
}

/// The `message` of Equibles' error envelope, else the start of the body.
fn error_message(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(str::to_string))
        .unwrap_or_else(|| body.chars().take(200).collect())
}

/// Turn an HTTP status and body into a result, and say whether it was charged.
fn classify(status: u16, body: &str, rate: &RateInfo) -> (bool, Result<serde_json::Value, EquiblesError>) {
    match status {
        200..=299 => (
            true,
            serde_json::from_str(body).map_err(|e| {
                EquiblesError::Parse(format!("{} (body starts: {})", e, body.chars().take(100).collect::<String>()))
            }),
        ),
        401 => (false, Err(EquiblesError::BadKey(error_message(body)))),
        403 => (true, Err(EquiblesError::PlanGated(error_message(body)))),
        404 => (true, Err(EquiblesError::NotFound(error_message(body)))),
        429 => (
            false,
            Err(EquiblesError::OutForToday { message: error_message(body), reset_epoch: rate.reset_epoch }),
        ),
        500..=599 => (false, Err(EquiblesError::Unavailable(format!("HTTP {}: {}", status, error_message(body))))),
        _ => (true, Err(EquiblesError::Rejected { status, message: error_message(body) })),
    }
}

/// Equibles REST client
#[derive(Clone)]
pub struct EquiblesClient {
    client: Client,
    api_key: String,
    base_url: String,
}

impl EquiblesClient {
    pub fn new(client: Client, api_key: String) -> Self {
        Self::with_base_url(client, api_key, EQUIBLES_BASE_URL)
    }

    /// For tests: point the client at a local server.
    pub fn with_base_url(client: Client, api_key: String, base_url: &str) -> Self {
        Self { client, api_key, base_url: base_url.trim_end_matches('/').to_string() }
    }

    /// `GET {base}{path}` with `query`. `path` starts with `/`, e.g.
    /// `/stocks/AAPL/short-interest`.
    pub async fn get(&self, path: &str, query: &[(&str, String)]) -> Reply {
        let url = format!("{}{}", self.base_url, path);
        let sent = self
            .client
            .get(&url)
            .bearer_auth(&self.api_key)
            .query(query)
            .send()
            .await;
        let response = match sent {
            Ok(r) => r,
            Err(e) => {
                return Reply {
                    rate: RateInfo::default(),
                    charged: false,
                    result: Err(EquiblesError::Unavailable(format!("request failed: {}", e))),
                }
            }
        };
        let status = response.status().as_u16();
        let rate = RateInfo::from_headers(response.headers());
        let body = match response.text().await {
            Ok(b) => b,
            Err(e) => {
                return Reply {
                    rate,
                    charged: (200..300).contains(&status),
                    result: Err(EquiblesError::Unavailable(format!("could not read the answer: {}", e))),
                }
            }
        };
        let (charged, result) = classify(status, &body, &rate);
        Reply { rate, charged, result }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A local server answering every request with `status`, `headers` and
    /// `body`, logging each request head.
    async fn server(status: &'static str, headers: &'static str, body: &'static str) -> (String, Arc<parking_lot::Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
        let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let log = log.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let mut head = Vec::new();
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        let Ok(n) = sock.read(&mut buf).await else { return };
                        if n == 0 {
                            return;
                        }
                        head.extend_from_slice(&buf[..n]);
                    }
                    log.lock().push(String::from_utf8_lossy(&head).into_owned());
                    let response = format!(
                        "HTTP/1.1 {}\r\n{}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        status, headers, body.len(), body
                    );
                    let _ = sock.write_all(response.as_bytes()).await;
                });
            }
        });
        (base, seen)
    }

    const RATE: &str = "X-RateLimit-Limit: 100\r\nX-RateLimit-Remaining: 92\r\nX-RateLimit-Reset: 1796256000\r\n";

    #[tokio::test]
    async fn sends_the_key_and_query_and_reads_the_allowance() {
        let (base, seen) = server("200 OK", RATE, r#"{"data":[{"daysToCover":2.8}],"meta":{"count":1}}"#).await;
        let client = EquiblesClient::with_base_url(Client::new(), "eq_test".into(), &base);
        let reply = client.get("/stocks/AAPL/short-interest", &[("limit", "3".into())]).await;

        assert!(reply.charged);
        assert_eq!(reply.rate, RateInfo { limit: Some(100), remaining: Some(92), reset_epoch: Some(1796256000) });
        assert_eq!(reply.result.unwrap()["data"][0]["daysToCover"], 2.8);
        let head = seen.lock()[0].to_lowercase();
        assert!(head.starts_with("get /v1/stocks/aapl/short-interest?limit=3 "), "{head}");
        assert!(head.contains("authorization: bearer eq_test"), "{head}");
    }

    #[tokio::test]
    async fn a_429_is_out_for_today_with_the_reset_and_not_charged() {
        let (base, _) = server(
            "429 Too Many Requests",
            "X-RateLimit-Limit: 100\r\nX-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: 1796256000\r\nRetry-After: 3600\r\n",
            r#"{"error":{"code":"rate_limited","message":"Daily call limit exceeded: 100 of 100","status":429}}"#,
        )
        .await;
        let reply = EquiblesClient::with_base_url(Client::new(), "k".into(), &base).get("/stocks/X/prices", &[]).await;
        assert!(!reply.charged);
        assert_eq!(
            reply.result.unwrap_err(),
            EquiblesError::OutForToday { message: "Daily call limit exceeded: 100 of 100".into(), reset_epoch: Some(1796256000) }
        );
    }

    #[test]
    fn statuses_map_to_what_equibles_documents() {
        let env = |code: &str, msg: &str, st: u16| format!(r#"{{"error":{{"code":"{code}","message":"{msg}","status":{st}}}}}"#);
        let rate = RateInfo::default();

        let (charged, r) = classify(404, &env("not_found", "Stock not found.", 404), &rate);
        assert!(charged);
        assert_eq!(r.unwrap_err(), EquiblesError::NotFound("Stock not found.".into()));

        let (charged, r) = classify(403, &env("forbidden", "Option chains need Plus.", 403), &rate);
        assert!(charged);
        assert_eq!(r.unwrap_err(), EquiblesError::PlanGated("Option chains need Plus.".into()));

        let (charged, r) = classify(401, &env("unauthorized", "Invalid API key.", 401), &rate);
        assert!(!charged);
        assert_eq!(r.unwrap_err(), EquiblesError::BadKey("Invalid API key.".into()));

        let (charged, r) = classify(400, &env("invalid_parameter", "year must be a number", 400), &rate);
        assert!(charged);
        assert_eq!(r.unwrap_err(), EquiblesError::Rejected { status: 400, message: "year must be a number".into() });

        let (charged, r) = classify(503, "upstream down", &rate);
        assert!(!charged);
        assert!(matches!(r.unwrap_err(), EquiblesError::Unavailable(_)));

        let (charged, r) = classify(200, "<html>", &rate);
        assert!(charged);
        assert!(matches!(r.unwrap_err(), EquiblesError::Parse(_)));
    }

    #[tokio::test]
    async fn a_dead_server_is_unavailable_and_not_charged() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let reply = EquiblesClient::with_base_url(Client::new(), "k".into(), &format!("http://127.0.0.1:{port}/v1"))
            .get("/stocks/X", &[])
            .await;
        assert!(!reply.charged);
        assert!(matches!(reply.result.unwrap_err(), EquiblesError::Unavailable(_)));
    }
}
