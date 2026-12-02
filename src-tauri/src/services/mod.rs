//! Services Layer
//!
//! Business logic shared between Tauri IPC commands and REST API handlers.
//! This architecture matches the Flask OpenAlgo pattern where services
//! contain the core logic and are called by both internal routes and external APIs.
//!
//! # Architecture
//!
//! ```text
//! Frontend UI  --> Tauri Commands ──┐
//!                                   ├──> Services --> Broker/DB
//! External SDK --> REST API ────────┘
//! ```
//!
//! # Services
//!
//! - `OrderService` - Place, modify, cancel orders
//! - `PositionService` - Get positions, close positions
//! - `HoldingsService` - Get holdings
//! - `FundsService` - Get funds/margin
//! - `QuotesService` - Get quotes, market depth
//! - `OrderbookService` - Get order book, trade book
//! - `SmartOrderService` - Smart orders, split orders, basket orders
//! - `SymbolService` - Symbol search, lookup, master contract
//! - `AnalyzerService` - Analyze mode (sandbox) management
//! - `OptionsService` - Option chain, Greeks, option orders
//! - `HistoryService` - Historical data

pub mod order_service;
pub mod position_service;
pub mod holdings_service;
pub mod funds_service;
pub mod quotes_service;
pub mod orderbook_service;
pub mod smart_order_service;
pub mod strategy_basket_service;
pub mod symbol_service;
pub mod analyzer_service;
pub mod options_service;
pub mod history_service;
pub mod ride_report;
pub mod portfolio_service;
pub mod quant_service;
pub mod copilot_service;
pub mod client_brief_service;
pub mod scenario_comparison;
pub mod greeks;
pub mod indicators_service;
pub mod alert_service;
pub mod activities_service;
pub mod market_status_service;
pub mod broker_watchlist_service;
pub mod backtest_service;

// Re-export commonly used types and services
pub use activities_service::ActivitiesService;
pub use market_status_service::MarketStatusService;
pub use broker_watchlist_service::BrokerWatchlistService;
pub use order_service::{OrderService, PlaceOrderResult, ModifyOrderResult, CancelOrderResult};
pub use position_service::{PositionService, PositionResult, ClosePositionResult};
pub use holdings_service::{HoldingsService, HoldingsResult};
pub use funds_service::{FundsService, FundsResult};
pub use quotes_service::{QuotesService, QuoteResult, DepthResult};
pub use orderbook_service::{OrderbookService, OrderbookResult, TradebookResult, OrderStatusResult};
pub use smart_order_service::{SmartOrderService, SmartOrderResult, SplitOrderResult};
pub use strategy_basket_service::{StrategyLeg, LegRole, LegResult};
pub use symbol_service::{SymbolService, SymbolSearchResult, ExpiryResult};
pub use analyzer_service::{AnalyzerService, AnalyzerStatus};
pub use options_service::{OptionsService, OptionChainResult, OptionGreeks, OptionSymbolResult, SyntheticFutureResult};
pub use history_service::{HistoryService, HistoryResult, IntervalsResult, CandleData};
// [wp-anchor] WP2 analytics
pub mod portfolio_analytics_service;
//
// [wp-anchor] WP3 staged-analysis
pub mod staged_analysis;
//
// [wp-anchor] WP4 report-metrics
pub mod report_metrics;
pub mod portfolio_health;
//
// [wp-anchor] WP5 american-options
pub mod american_pricing;
//
// [wp-anchor] WP6 talib-indicators
pub mod indicator_catalog;
//
// [wp-anchor] WP7 symbol-metadata
pub mod symbol_metadata_service;
//
// Equibles (2026-12-01): cached, budget-aware Equibles access, and its AI tools
pub mod equibles_service;
pub mod equibles_tools;
pub mod market_data;
pub mod fmp_first;
pub mod equibles_context;
pub mod stock_rule;
pub mod ladder;
