//! Ladder Watch's own stock list (decided 2026-12-04). Separate from the
//! watchlist, which drives the price-move alerts.

use super::watchlist::WatchlistItem;
use crate::error::Result;
use rusqlite::Connection;

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WatchlistItem> {
    Ok(WatchlistItem { id: r.get(0)?, symbol: r.get(1)?, added_at: r.get(2)? })
}

/// Add a symbol (already upper-cased); adding one already there changes nothing.
pub fn add_symbol(conn: &Connection, symbol: &str) -> Result<WatchlistItem> {
    conn.execute("INSERT OR IGNORE INTO ladder_watch (symbol) VALUES (?1)", [symbol])?;
    Ok(conn.query_row(
        "SELECT id, symbol, added_at FROM ladder_watch WHERE symbol = ?1",
        [symbol],
        row,
    )?)
}

/// Remove a symbol from the list. False when it wasn't there.
pub fn remove_symbol(conn: &Connection, symbol: &str) -> Result<bool> {
    Ok(conn.execute("DELETE FROM ladder_watch WHERE symbol = ?1", [symbol])? > 0)
}

/// The list, newest first (the order the watchlist used).
pub fn get_symbols(conn: &Connection) -> Result<Vec<WatchlistItem>> {
    let mut stmt = conn.prepare("SELECT id, symbol, added_at FROM ladder_watch ORDER BY added_at DESC, id DESC")?;
    let items = stmt.query_map([], row)?.collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::sqlite::migrations::CREATE_LADDER_WATCH_TABLE;

    #[test]
    fn starts_from_the_watchlist_and_then_keeps_its_own_list() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE user_watchlist (id INTEGER PRIMARY KEY AUTOINCREMENT, symbol TEXT NOT NULL UNIQUE,
                 added_at TEXT NOT NULL DEFAULT (datetime('now')));
             INSERT INTO user_watchlist (symbol, added_at) VALUES ('NVDA', '2026-11-01 10:00:00'), ('AMD', '2026-11-02 10:00:00');",
        )
        .unwrap();
        conn.execute_batch(CREATE_LADDER_WATCH_TABLE).unwrap();

        let symbols = |c: &Connection| get_symbols(c).unwrap().into_iter().map(|i| i.symbol).collect::<Vec<_>>();
        assert_eq!(symbols(&conn), vec!["AMD", "NVDA"]);

        add_symbol(&conn, "CMI").unwrap();
        add_symbol(&conn, "CMI").unwrap();
        assert!(remove_symbol(&conn, "AMD").unwrap());
        assert!(!remove_symbol(&conn, "AMD").unwrap());
        let mut now = symbols(&conn);
        now.sort();
        assert_eq!(now, vec!["CMI", "NVDA"]);

        // The watchlist itself is untouched.
        let watch: i64 = conn.query_row("SELECT COUNT(*) FROM user_watchlist", [], |r| r.get(0)).unwrap();
        assert_eq!(watch, 2);
    }
}
