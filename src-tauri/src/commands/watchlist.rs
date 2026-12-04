use crate::db::sqlite::WatchlistItem;
use crate::error::AppError;
use crate::state::AppState;
use tauri::State;

#[tauri::command]
pub async fn add_watchlist_symbol(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<WatchlistItem, AppError> {
    state.sqlite.add_watchlist_symbol(&symbol.to_uppercase())
}

#[tauri::command]
pub async fn remove_watchlist_symbol(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<bool, AppError> {
    state.sqlite.remove_watchlist_symbol(&symbol.to_uppercase())
}

#[tauri::command]
pub async fn get_watchlist_symbols(
    state: State<'_, AppState>,
) -> Result<Vec<WatchlistItem>, AppError> {
    state.sqlite.get_watchlist_symbols()
}

// ---- Ladder Watch's own list (2026-12-04), separate from the watchlist ----

#[tauri::command]
pub async fn add_ladder_watch_symbol(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<WatchlistItem, AppError> {
    let symbol = symbol.trim().to_uppercase();
    if symbol.is_empty() {
        return Err(AppError::Validation("Type a stock symbol.".to_string()));
    }
    state.sqlite.add_ladder_watch_symbol(&symbol)
}

#[tauri::command]
pub async fn remove_ladder_watch_symbol(
    state: State<'_, AppState>,
    symbol: String,
) -> Result<bool, AppError> {
    state.sqlite.remove_ladder_watch_symbol(&symbol.trim().to_uppercase())
}

#[tauri::command]
pub async fn get_ladder_watch_symbols(
    state: State<'_, AppState>,
) -> Result<Vec<WatchlistItem>, AppError> {
    state.sqlite.get_ladder_watch_symbols()
}
