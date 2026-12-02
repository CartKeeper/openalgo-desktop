//! Cached provider answers and per-day provider request counts
//!
//! Times are RFC 3339 UTC strings with whole seconds (`2026-12-02T01:30:00Z`),
//! so comparing them as text compares them in time. `day` is the UTC date the
//! provider's daily count belongs to (Equibles resets at 00:00 UTC).

use crate::error::Result;
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

/// A cached answer still inside its lifetime at `now`: `(body, fetched_at)`.
pub fn get_cached(conn: &Connection, provider: &str, request_key: &str, now: &str) -> Result<Option<(String, String)>> {
    let row = conn
        .query_row(
            "SELECT body, fetched_at FROM provider_cache
             WHERE provider = ?1 AND request_key = ?2 AND expires_at > ?3",
            rusqlite::params![provider, request_key, now],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(row)
}

/// Store (or replace) an answer until `expires_at`.
pub fn put_cached(
    conn: &Connection,
    provider: &str,
    request_key: &str,
    body: &str,
    fetched_at: &str,
    expires_at: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO provider_cache (provider, request_key, body, fetched_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(provider, request_key) DO UPDATE SET
             body = excluded.body, fetched_at = excluded.fetched_at, expires_at = excluded.expires_at",
        rusqlite::params![provider, request_key, body, fetched_at, expires_at],
    )?;
    Ok(())
}

/// One provider's counts for one UTC day.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ProviderUsage {
    pub provider: String,
    pub day: String,
    /// Requests the app sent that the provider counted.
    pub requests: i64,
    /// What the provider last said was left today.
    pub remaining: Option<i64>,
    pub daily_limit: Option<i64>,
    /// When the provider's count resets.
    pub reset_at: Option<String>,
    /// The provider said the day's requests are used up.
    pub exhausted: bool,
    /// Lookups the backup provider answered instead.
    pub fallbacks: i64,
    /// Lookups answered from the cache, costing nothing.
    pub cache_hits: i64,
}

fn ensure_row(conn: &Connection, provider: &str, day: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO provider_usage (provider, day) VALUES (?1, ?2)",
        rusqlite::params![provider, day],
    )?;
    Ok(())
}

/// Count one request, keeping the allowance the answer reported.
pub fn record_request(
    conn: &Connection,
    provider: &str,
    day: &str,
    remaining: Option<i64>,
    daily_limit: Option<i64>,
    reset_at: Option<&str>,
) -> Result<()> {
    ensure_row(conn, provider, day)?;
    conn.execute(
        "UPDATE provider_usage SET
             requests = requests + 1,
             remaining = COALESCE(?3, remaining),
             daily_limit = COALESCE(?4, daily_limit),
             reset_at = COALESCE(?5, reset_at)
         WHERE provider = ?1 AND day = ?2",
        rusqlite::params![provider, day, remaining, daily_limit, reset_at],
    )?;
    Ok(())
}

/// The provider said the day's requests are used up.
pub fn mark_exhausted(conn: &Connection, provider: &str, day: &str, reset_at: Option<&str>) -> Result<()> {
    ensure_row(conn, provider, day)?;
    conn.execute(
        "UPDATE provider_usage SET exhausted = 1, remaining = 0, reset_at = COALESCE(?3, reset_at)
         WHERE provider = ?1 AND day = ?2",
        rusqlite::params![provider, day, reset_at],
    )?;
    Ok(())
}

/// The backup provider answered a lookup this provider could not.
pub fn record_fallback(conn: &Connection, provider: &str, day: &str) -> Result<()> {
    ensure_row(conn, provider, day)?;
    conn.execute(
        "UPDATE provider_usage SET fallbacks = fallbacks + 1 WHERE provider = ?1 AND day = ?2",
        rusqlite::params![provider, day],
    )?;
    Ok(())
}

/// A lookup was answered from the cache.
pub fn record_cache_hit(conn: &Connection, provider: &str, day: &str) -> Result<()> {
    ensure_row(conn, provider, day)?;
    conn.execute(
        "UPDATE provider_usage SET cache_hits = cache_hits + 1 WHERE provider = ?1 AND day = ?2",
        rusqlite::params![provider, day],
    )?;
    Ok(())
}

/// A provider's counts for a UTC day; all zero when nothing happened that day.
pub fn get_usage(conn: &Connection, provider: &str, day: &str) -> Result<ProviderUsage> {
    let row = conn
        .query_row(
            "SELECT requests, remaining, daily_limit, reset_at, exhausted, fallbacks, cache_hits
             FROM provider_usage WHERE provider = ?1 AND day = ?2",
            rusqlite::params![provider, day],
            |r| {
                Ok(ProviderUsage {
                    provider: provider.to_string(),
                    day: day.to_string(),
                    requests: r.get(0)?,
                    remaining: r.get(1)?,
                    daily_limit: r.get(2)?,
                    reset_at: r.get(3)?,
                    exhausted: r.get::<_, i64>(4)? != 0,
                    fallbacks: r.get(5)?,
                    cache_hits: r.get(6)?,
                })
            },
        )
        .optional()?;
    Ok(row.unwrap_or_else(|| ProviderUsage { provider: provider.to_string(), day: day.to_string(), ..Default::default() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        super::super::migrations::run_migrations(&conn).unwrap();
        conn
    }

    #[test]
    fn a_cached_answer_is_served_until_it_expires() {
        let conn = db();
        put_cached(&conn, "equibles", "/stocks/AAPL/short-interest", "{\"a\":1}", "2026-12-01T10:00:00Z", "2026-12-15T10:00:00Z").unwrap();
        assert_eq!(
            get_cached(&conn, "equibles", "/stocks/AAPL/short-interest", "2026-12-14T23:59:59Z").unwrap(),
            Some(("{\"a\":1}".to_string(), "2026-12-01T10:00:00Z".to_string()))
        );
        assert_eq!(get_cached(&conn, "equibles", "/stocks/AAPL/short-interest", "2026-12-15T10:00:00Z").unwrap(), None);
        assert_eq!(get_cached(&conn, "fmp", "/stocks/AAPL/short-interest", "2026-12-02T00:00:00Z").unwrap(), None);
    }

    #[test]
    fn storing_again_replaces_the_answer_and_its_lifetime() {
        let conn = db();
        put_cached(&conn, "equibles", "k", "old", "2026-12-01T00:00:00Z", "2026-12-02T00:00:00Z").unwrap();
        put_cached(&conn, "equibles", "k", "new", "2026-12-03T00:00:00Z", "2026-12-04T00:00:00Z").unwrap();
        assert_eq!(get_cached(&conn, "equibles", "k", "2026-12-03T12:00:00Z").unwrap().unwrap().0, "new");
    }

    #[test]
    fn usage_counts_requests_hits_and_fallbacks_per_day() {
        let conn = db();
        assert_eq!(get_usage(&conn, "equibles", "2026-12-01").unwrap().requests, 0);

        record_request(&conn, "equibles", "2026-12-01", Some(91), Some(100), Some("2026-12-02T00:00:00Z")).unwrap();
        record_request(&conn, "equibles", "2026-12-01", None, None, None).unwrap();
        record_cache_hit(&conn, "equibles", "2026-12-01").unwrap();
        record_fallback(&conn, "equibles", "2026-12-01").unwrap();

        let u = get_usage(&conn, "equibles", "2026-12-01").unwrap();
        assert_eq!(
            u,
            ProviderUsage {
                provider: "equibles".into(),
                day: "2026-12-01".into(),
                requests: 2,
                remaining: Some(91),
                daily_limit: Some(100),
                reset_at: Some("2026-12-02T00:00:00Z".into()),
                exhausted: false,
                fallbacks: 1,
                cache_hits: 1,
            }
        );
        assert_eq!(get_usage(&conn, "equibles", "2026-12-02").unwrap().requests, 0);
    }

    #[test]
    fn exhaustion_belongs_to_its_day() {
        let conn = db();
        mark_exhausted(&conn, "equibles", "2026-12-01", Some("2026-12-02T00:00:00Z")).unwrap();
        let u = get_usage(&conn, "equibles", "2026-12-01").unwrap();
        assert!(u.exhausted);
        assert_eq!(u.remaining, Some(0));
        assert!(!get_usage(&conn, "equibles", "2026-12-02").unwrap().exhausted);
    }
}
