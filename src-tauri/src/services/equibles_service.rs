//! Equibles for the app: cache first, then the day's budget, then the API.
//!
//! Every Equibles lookup goes through [`Equibles::get`], which
//! 1. answers from `provider_cache` while a stored answer is alive (free),
//! 2. sends nothing once Equibles has said the day is used up (a 429), until
//!    its reset at 00:00 UTC, so callers go straight to FMP,
//! 3. otherwise asks Equibles, counts the request in `provider_usage` with the
//!    allowance the answer reported, and stores a success for `ttl`.
//!
//! A "no data" answer (404) is remembered for a day too, so a symbol Equibles
//! does not cover is not paid for again on every view. The Free plan allows
//! 100 requests a day, and a 404 costs one like any answer.

use crate::clock::Clock;
use crate::db::sqlite::provider_cache::ProviderUsage;
use crate::db::sqlite::SqliteDb;
use crate::error::AppError;
use crate::providers::equibles::{EquiblesClient, EquiblesError};
use crate::state::AppState;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use std::sync::Arc;

/// The provider name in `provider_api_keys`, `provider_cache` and `provider_usage`.
pub const PROVIDER: &str = "equibles";

const NOT_FOUND_TTL: i64 = 24; // hours
const NOT_FOUND_MARKER: &str = "__equibles_not_found";

/// An Equibles answer and when it was fetched.
#[derive(Debug, Clone, PartialEq)]
pub struct Fetched {
    pub body: serde_json::Value,
    /// RFC 3339 UTC.
    pub fetched_at: String,
    /// Served from the cache, costing no request.
    pub cached: bool,
}

fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn day_of(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%d").to_string()
}

fn reset_at(epoch: Option<i64>) -> Option<String> {
    epoch.and_then(|e| DateTime::from_timestamp(e, 0)).map(ts)
}

/// The cache key: the path plus the query sorted by name, so the same question
/// finds the same answer whatever order its parameters were given in.
pub fn request_key(path: &str, query: &[(&str, String)]) -> String {
    let mut q: Vec<String> = query.iter().map(|(k, v)| format!("{}={}", k, v)).collect();
    q.sort();
    if q.is_empty() {
        path.to_string()
    } else {
        format!("{}?{}", path, q.join("&"))
    }
}

/// Equibles with the app's cache and daily budget.
#[derive(Clone)]
pub struct Equibles {
    client: EquiblesClient,
    sqlite: Arc<SqliteDb>,
    clock: Arc<dyn Clock>,
}

impl Equibles {
    pub fn new(client: EquiblesClient, sqlite: Arc<SqliteDb>, clock: Arc<dyn Clock>) -> Self {
        Self { client, sqlite, clock }
    }

    /// Equibles for the app, or `None` when no key is saved in Data Providers.
    pub fn from_state(state: &AppState) -> Result<Option<Self>, AppError> {
        let Some(key) = state.sqlite.get_provider_key(PROVIDER, &state.security)? else {
            return Ok(None);
        };
        Ok(Some(Self::new(
            EquiblesClient::new((*state.http_client).clone(), key),
            state.sqlite.clone(),
            state.clock.clone(),
        )))
    }

    /// `GET path` with `query`, kept for `ttl` once fetched.
    pub async fn get(&self, path: &str, query: &[(&str, String)], ttl: Duration) -> Result<Fetched, EquiblesError> {
        let key = request_key(path, query);
        let now = self.clock.now();
        let (now_s, day) = (ts(now), day_of(now));

        match self.sqlite.provider_cache_get(PROVIDER, &key, &now_s) {
            Ok(Some((body, fetched_at))) => {
                self.note(|db| db.provider_usage_record_cache_hit(PROVIDER, &day));
                let value: serde_json::Value =
                    serde_json::from_str(&body).map_err(|e| EquiblesError::Parse(format!("cached {key}: {e}")))?;
                if let Some(msg) = value.get(NOT_FOUND_MARKER).and_then(|m| m.as_str()) {
                    return Err(EquiblesError::NotFound(msg.to_string()));
                }
                return Ok(Fetched { body: value, fetched_at, cached: true });
            }
            Ok(None) => {}
            Err(e) => tracing::warn!("Equibles cache read failed for {key}: {e}"),
        }

        let usage = self.usage_on(&day);
        if usage.exhausted {
            return Err(EquiblesError::OutForToday {
                message: "today's requests were used up earlier".to_string(),
                reset_epoch: usage
                    .reset_at
                    .as_deref()
                    .and_then(|r| r.parse::<DateTime<Utc>>().ok())
                    .map(|r| r.timestamp()),
            });
        }

        let reply = self.client.get(path, query).await;
        let reset = reset_at(reply.rate.reset_epoch);
        if reply.charged {
            self.note(|db| {
                db.provider_usage_record_request(PROVIDER, &day, reply.rate.remaining, reply.rate.limit, reset.as_deref())
            });
        }

        match reply.result {
            Ok(body) => {
                if let Err(e) = self.sqlite.provider_cache_put(PROVIDER, &key, &body.to_string(), &now_s, &ts(now + ttl)) {
                    tracing::warn!("Equibles cache write failed for {key}: {e}");
                }
                if reply.rate.remaining == Some(0) {
                    self.note(|db| db.provider_usage_mark_exhausted(PROVIDER, &day, reset.as_deref()));
                }
                Ok(Fetched { body, fetched_at: now_s, cached: false })
            }
            Err(EquiblesError::OutForToday { message, reset_epoch }) => {
                let reset = reset_at(reset_epoch);
                self.note(|db| db.provider_usage_mark_exhausted(PROVIDER, &day, reset.as_deref()));
                Err(EquiblesError::OutForToday { message, reset_epoch })
            }
            Err(EquiblesError::NotFound(msg)) => {
                let marker = serde_json::json!({ NOT_FOUND_MARKER: msg }).to_string();
                let until = ts(now + Duration::hours(NOT_FOUND_TTL));
                if let Err(e) = self.sqlite.provider_cache_put(PROVIDER, &key, &marker, &now_s, &until) {
                    tracing::warn!("Equibles cache write failed for {key}: {e}");
                }
                Err(EquiblesError::NotFound(msg))
            }
            Err(e) => Err(e),
        }
    }

    /// A stored answer still alive, without sending anything: `None` when the
    /// cache has none (or only a remembered "no data").
    pub fn peek(&self, path: &str, query: &[(&str, String)]) -> Option<Fetched> {
        let key = request_key(path, query);
        let now = self.clock.now();
        let (body, fetched_at) = self.sqlite.provider_cache_get(PROVIDER, &key, &ts(now)).ok().flatten()?;
        let value: serde_json::Value = serde_json::from_str(&body).ok()?;
        if value.get(NOT_FOUND_MARKER).is_some() {
            return None;
        }
        self.note(|db| db.provider_usage_record_cache_hit(PROVIDER, &day_of(now)));
        Some(Fetched { body: value, fetched_at, cached: true })
    }

    /// The UTC date Equibles counts by.
    pub fn today(&self) -> chrono::NaiveDate {
        self.clock.now().date_naive()
    }

    /// Count a lookup FMP answered because Equibles could not.
    pub fn record_fallback(&self) {
        let day = day_of(self.clock.now());
        self.note(|db| db.provider_usage_record_fallback(PROVIDER, &day));
    }

    fn usage_on(&self, day: &str) -> ProviderUsage {
        self.sqlite.provider_usage(PROVIDER, day).unwrap_or_default()
    }

    /// Bookkeeping never fails a lookup; a failure is only logged.
    fn note(&self, f: impl FnOnce(&SqliteDb) -> crate::error::Result<()>) {
        if let Err(e) = f(&self.sqlite) {
            tracing::warn!("Equibles usage bookkeeping failed: {e}");
        }
    }
}

/// Today's Equibles counts (the UTC day Equibles counts by).
pub fn usage_today(sqlite: &SqliteDb, clock: &dyn Clock) -> Result<ProviderUsage, AppError> {
    sqlite.provider_usage(PROVIDER, &day_of(clock.now()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A local Equibles answering the scripted `(status line, headers, body)`
    /// replies in order (the last one repeats), counting requests.
    async fn equibles_stub(script: Vec<(&'static str, &'static str, &'static str)>) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        let script = Arc::new(script);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let n = counter.fetch_add(1, Ordering::SeqCst);
                let (status, headers, body) = script[n.min(script.len() - 1)];
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let mut head = Vec::new();
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        let Ok(read) = sock.read(&mut buf).await else { return };
                        if read == 0 {
                            return;
                        }
                        head.extend_from_slice(&buf[..read]);
                    }
                    let response = format!(
                        "HTTP/1.1 {status}\r\n{headers}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(response.as_bytes()).await;
                });
            }
        });
        (base, hits)
    }

    const OK: (&str, &str, &str) = (
        "200 OK",
        "X-RateLimit-Limit: 100\r\nX-RateLimit-Remaining: 91\r\nX-RateLimit-Reset: 1796256000\r\n",
        r#"{"data":[{"settlementDate":"2026-11-13","daysToCover":2.8}]}"#,
    );
    const OUT: (&str, &str, &str) = (
        "429 Too Many Requests",
        "X-RateLimit-Limit: 100\r\nX-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: 1796256000\r\n",
        r#"{"error":{"code":"rate_limited","message":"Daily call limit exceeded","status":429}}"#,
    );
    const MISSING: (&str, &str, &str) = (
        "404 Not Found",
        "X-RateLimit-Limit: 100\r\nX-RateLimit-Remaining: 90\r\nX-RateLimit-Reset: 1796256000\r\n",
        r#"{"error":{"code":"not_found","message":"Stock not found.","status":404}}"#,
    );

    struct Harness {
        equibles: Equibles,
        sqlite: Arc<SqliteDb>,
        clock: Arc<ManualClock>,
        hits: Arc<AtomicUsize>,
        _dir: tempfile::TempDir,
    }

    async fn harness(script: Vec<(&'static str, &'static str, &'static str)>) -> Harness {
        let dir = tempfile::tempdir().unwrap();
        let sqlite = Arc::new(SqliteDb::new(&dir.path().join("t.db")).unwrap());
        let clock = ManualClock::new("2026-12-02T01:00:00Z".parse().unwrap());
        let (base, hits) = equibles_stub(script).await;
        let client = EquiblesClient::with_base_url(reqwest::Client::new(), "eq_test".into(), &base);
        let equibles = Equibles::new(client, sqlite.clone(), clock.clone());
        Harness { equibles, sqlite, clock, hits, _dir: dir }
    }

    const PATH: &str = "/stocks/AAPL/short-interest";

    #[tokio::test]
    async fn a_fetched_answer_is_counted_then_served_from_the_cache_until_it_expires() {
        let h = harness(vec![OK]).await;
        let first = h.equibles.get(PATH, &[], Duration::days(14)).await.unwrap();
        assert!(!first.cached);
        assert_eq!(first.body["data"][0]["daysToCover"], 2.8);

        h.clock.advance(Duration::days(13));
        let again = h.equibles.get(PATH, &[], Duration::days(14)).await.unwrap();
        assert!(again.cached);
        assert_eq!(again.fetched_at, "2026-12-02T01:00:00Z");
        assert_eq!(h.hits.load(Ordering::SeqCst), 1, "the cached answer cost nothing");

        let day1 = h.sqlite.provider_usage(PROVIDER, "2026-12-02").unwrap();
        assert_eq!((day1.requests, day1.remaining, day1.daily_limit), (1, Some(91), Some(100)));
        assert_eq!(day1.reset_at.as_deref(), Some("2026-12-03T00:00:00Z"));
        assert_eq!(h.sqlite.provider_usage(PROVIDER, "2026-12-15").unwrap().cache_hits, 1);

        h.clock.advance(Duration::days(2));
        assert!(!h.equibles.get(PATH, &[], Duration::days(14)).await.unwrap().cached);
        assert_eq!(h.hits.load(Ordering::SeqCst), 2, "an expired answer is fetched again");
    }

    #[tokio::test]
    async fn once_out_for_today_nothing_is_sent_until_the_next_utc_day() {
        let h = harness(vec![OUT, OK]).await;
        let err = h.equibles.get(PATH, &[], Duration::days(1)).await.unwrap_err();
        assert!(matches!(err, EquiblesError::OutForToday { reset_epoch: Some(1796256000), .. }));

        let err = h.equibles.get("/stocks/MSFT/prices", &[], Duration::days(1)).await.unwrap_err();
        assert!(matches!(err, EquiblesError::OutForToday { reset_epoch: Some(1796256000), .. }), "{err:?}");
        assert_eq!(h.hits.load(Ordering::SeqCst), 1, "no request after the 429");

        let usage = h.sqlite.provider_usage(PROVIDER, "2026-12-02").unwrap();
        assert!(usage.exhausted);
        assert_eq!(usage.requests, 0, "a 429 is not charged");

        h.clock.set("2026-12-03T00:00:01Z".parse().unwrap());
        assert!(h.equibles.get(PATH, &[], Duration::days(1)).await.is_ok());
        assert_eq!(h.hits.load(Ordering::SeqCst), 2, "a new day sends again");
    }

    #[tokio::test]
    async fn a_symbol_equibles_does_not_cover_is_paid_for_once_a_day() {
        let h = harness(vec![MISSING]).await;
        for _ in 0..3 {
            let err = h.equibles.get("/stocks/ZZZZ/short-interest", &[], Duration::days(14)).await.unwrap_err();
            assert_eq!(err, EquiblesError::NotFound("Stock not found.".into()));
        }
        assert_eq!(h.hits.load(Ordering::SeqCst), 1);
        assert_eq!(h.sqlite.provider_usage(PROVIDER, "2026-12-02").unwrap().requests, 1);

        h.clock.advance(Duration::hours(25));
        let _ = h.equibles.get("/stocks/ZZZZ/short-interest", &[], Duration::days(14)).await;
        assert_eq!(h.hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn fallbacks_are_counted_for_today() {
        let h = harness(vec![OK]).await;
        h.equibles.record_fallback();
        h.equibles.record_fallback();
        assert_eq!(usage_today(&h.sqlite, h.clock.as_ref()).unwrap().fallbacks, 2);
    }

    #[test]
    fn the_cache_key_ignores_parameter_order() {
        let a = request_key("/stocks/AAPL/prices", &[("to", "2026-12-01".into()), ("from", "2026-11-01".into())]);
        let b = request_key("/stocks/AAPL/prices", &[("from", "2026-11-01".into()), ("to", "2026-12-01".into())]);
        assert_eq!(a, b);
        assert_eq!(a, "/stocks/AAPL/prices?from=2026-11-01&to=2026-12-01");
        assert_eq!(request_key("/stocks/AAPL", &[]), "/stocks/AAPL");
    }
}
