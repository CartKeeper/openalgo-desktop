/**
 * Trading API for OpenAlgo Desktop
 *
 * Uses Tauri IPC commands for trading operations.
 */

import type {
  Funds,
  Holding,
  MarketDepth,
  ModifyOrderRequest,
  Order,
  OrderRequest,
  OrderResponse,
  Position,
  Quote,
} from './client'
import {
  fundsCommands,
  holdingsCommands,
  orderCommands,
  positionCommands,
  quoteCommands,
} from './client'

// Re-export types
export type {
  Order,
  OrderRequest,
  OrderResponse,
  ModifyOrderRequest,
  Position,
  Holding,
  Funds,
  Quote,
  MarketDepth,
}

// Legacy types for compatibility with existing pages
export interface QuotesData {
  ask: number
  bid: number
  high: number
  low: number
  ltp: number
  oi: number
  open: number
  prev_close: number
  volume: number
}

export interface MultiQuotesSymbol {
  symbol: string
  exchange: string
}

export interface MultiQuotesResult {
  symbol: string
  exchange: string
  data: QuotesData
}

export interface ApiResponse<T> {
  status: 'success' | 'error' | 'info'
  data?: T
  message?: string
}

export interface MarginData {
  availablecash: number
  collateral: number
  m2mrealized: number
  m2munrealized: number
  utiliseddebits: number
}

export interface Trade {
  symbol: string
  exchange: string
  action: 'BUY' | 'SELL'
  quantity: number
  average_price: number
  trade_value: number
  product: string
  orderid: string
  timestamp: string
  trade_id?: string
}

export interface OrderStats {
  total_buy_orders: number
  total_sell_orders: number
  total_completed_orders: number
  total_open_orders: number
  total_rejected_orders: number
}

export interface PortfolioStats {
  totalholdingvalue: number
  totalinvvalue: number
  totalprofitandloss: number
  totalpnlpercentage: number
}

export interface PlaceOrderRequest {
  apikey?: string // Not needed for desktop but kept for compatibility
  symbol: string
  exchange: string
  action: string
  product: string
  pricetype: string
  price: number
  quantity: number
  trigger_price?: number
  disclosed_quantity?: number
  validity?: string
  amo?: boolean
  trail_price?: number
  trail_percent?: number
  /** Dollar-amount (notional) order. When set, a market-day notional order is placed. */
  notional?: number
  /** Order class: "simple" (default), "bracket", "oco", "oto". */
  order_class?: string
  /** Take-profit limit price (bracket). */
  take_profit_price?: number
  /** Stop-loss stop price (bracket). */
  stop_loss_price?: number
  /** Optional stop-loss limit price (stop-limit exit). */
  stop_loss_limit_price?: number
}

// Convert Quote to QuotesData format
function toQuotesData(quote: Quote): QuotesData {
  return {
    ask: quote.ask,
    bid: quote.bid,
    high: quote.high,
    low: quote.low,
    ltp: quote.ltp,
    oi: quote.oi,
    open: quote.open,
    prev_close: quote.close,
    volume: quote.volume,
  }
}

// Convert Position to legacy format if needed
function toMarginData(funds: Funds): MarginData {
  return {
    availablecash: funds.available_cash,
    collateral: funds.collateral,
    m2mrealized: 0,
    m2munrealized: 0,
    utiliseddebits: funds.used_margin,
  }
}

export const tradingApi = {
  /**
   * Get real-time quotes for a symbol
   */
  getQuotes: async (
    _apiKey: string, // Ignored in desktop - auth is session-based
    symbol: string,
    exchange: string
  ): Promise<ApiResponse<QuotesData>> => {
    try {
      const quotes = await quoteCommands.getQuote([{ exchange, symbol }])
      if (quotes.length > 0) {
        return {
          status: 'success',
          data: toQuotesData(quotes[0]),
        }
      }
      return {
        status: 'error',
        message: 'No quote data returned',
      }
    } catch (error) {
      return {
        status: 'error',
        message: error instanceof Error ? error.message : 'Unknown error',
      }
    }
  },

  /**
   * Get real-time quotes for multiple symbols
   */
  getMultiQuotes: async (
    _apiKey: string,
    symbols: MultiQuotesSymbol[]
  ): Promise<{ status: string; results?: MultiQuotesResult[]; message?: string }> => {
    try {
      const quotes = await quoteCommands.getQuote(
        symbols.map((s) => ({ exchange: s.exchange, symbol: s.symbol }))
      )
      return {
        status: 'success',
        results: quotes.map((q) => ({
          symbol: q.symbol,
          exchange: q.exchange,
          data: toQuotesData(q),
        })),
      }
    } catch (error) {
      return {
        status: 'error',
        message: error instanceof Error ? error.message : 'Unknown error',
      }
    }
  },

  /**
   * Get margin/funds data
   */
  getFunds: async (_apiKey: string): Promise<ApiResponse<MarginData>> => {
    try {
      const funds = await fundsCommands.getFunds()
      return {
        status: 'success',
        data: toMarginData(funds),
      }
    } catch (error) {
      return {
        status: 'error',
        message: error instanceof Error ? error.message : 'Unknown error',
      }
    }
  },

  /**
   * Get positions
   */
  getPositions: async (_apiKey: string): Promise<ApiResponse<Position[]>> => {
    try {
      const rawPositions = await positionCommands.getPositions()
      // Map: Rust doesn't send pnlpercent, calculate from pnl and cost basis
      const positions: Position[] = rawPositions.map((p) => ({
        ...p,
        pnlpercent: p.pnlpercent ?? (p.average_price && p.quantity
          ? (p.pnl / (p.average_price * Math.abs(p.quantity))) * 100
          : 0),
      }))
      return {
        status: 'success',
        data: positions,
      }
    } catch (error) {
      return {
        status: 'error',
        message: error instanceof Error ? error.message : 'Unknown error',
      }
    }
  },

  /**
   * Get order book
   */
  getOrders: async (
    _apiKey: string
  ): Promise<ApiResponse<{ orders: Order[]; statistics: OrderStats }>> => {
    try {
      const rawOrders = await orderCommands.getOrderBook()

      // Map Rust field names to frontend-expected field names
      const orders: Order[] = rawOrders.map((o) => ({
        ...o,
        action: (o.action || o.side || 'BUY') as 'BUY' | 'SELL',
        orderid: o.orderid || o.order_id,
        // Brokers emit OpenAlgo statuses in UPPERCASE (OPEN, COMPLETE, CANCELLED,
        // REJECTED, PENDING). The frontend compares against lowercase everywhere
        // (statusConfig keys, filter chips, canCancel gate, dashboard stats), so
        // normalise to lowercase as orders enter the frontend.
        order_status: (o.order_status || o.status || 'open').toLowerCase() as Order['order_status'],
        pricetype: (o.pricetype || o.order_type || 'MARKET') as Order['pricetype'],
        timestamp: o.timestamp || o.order_timestamp || '',
      }))

      // Calculate statistics
      const stats: OrderStats = {
        total_buy_orders: orders.filter((o) => o.action === 'BUY').length,
        total_sell_orders: orders.filter((o) => o.action === 'SELL').length,
        total_completed_orders: orders.filter((o) => o.order_status === 'complete').length,
        total_open_orders: orders.filter(
          (o) => o.order_status === 'pending' || o.order_status === 'open'
        ).length,
        total_rejected_orders: orders.filter((o) => o.order_status === 'rejected').length,
      }

      return {
        status: 'success',
        data: { orders, statistics: stats },
      }
    } catch (error) {
      return {
        status: 'error',
        message: error instanceof Error ? error.message : 'Unknown error',
      }
    }
  },

  /**
   * Get trade book
   */
  getTrades: async (_apiKey: string): Promise<ApiResponse<Trade[]>> => {
    try {
      const trades = await orderCommands.getTradeBook()
      return {
        status: 'success',
        data: trades.map(
          (t): Trade => ({
            symbol: t.symbol,
            exchange: t.exchange,
            action: t.action || (t.side === 'BUY' ? 'BUY' : 'SELL'),
            quantity: t.quantity,
            average_price: t.average_price,
            trade_value: t.average_price * t.quantity,
            product: t.product,
            orderid: t.orderid || t.order_id,
            timestamp: t.timestamp || t.order_timestamp,
            trade_id: t.exchange_order_id || t.order_id,
          })
        ),
      }
    } catch (error) {
      return {
        status: 'error',
        message: error instanceof Error ? error.message : 'Unknown error',
      }
    }
  },

  /**
   * Get holdings
   */
  getHoldings: async (
    _apiKey: string
  ): Promise<ApiResponse<{ holdings: Holding[]; statistics: PortfolioStats }>> => {
    try {
      const rawHoldings = await holdingsCommands.getHoldings()

      // Map Rust field names to frontend field names
      const holdings: Holding[] = rawHoldings.map((h) => ({
        ...h,
        pnlpercent: h.pnl_percentage ?? h.pnlpercent ?? 0,
        product: h.product || 'CNC',
      }))

      // Calculate statistics
      const totalInvestment = holdings.reduce((sum, h) => sum + (h.average_price ?? 0) * h.quantity, 0)
      const currentValue = rawHoldings.reduce((sum, h) => sum + (h.current_value ?? 0), 0)
      const totalPnl = holdings.reduce((sum, h) => sum + h.pnl, 0)
      const totalPnlPercent = totalInvestment > 0 ? (totalPnl / totalInvestment) * 100 : 0

      const stats: PortfolioStats = {
        totalholdingvalue: currentValue,
        totalinvvalue: totalInvestment,
        totalprofitandloss: totalPnl,
        totalpnlpercentage: totalPnlPercent,
      }

      return {
        status: 'success',
        data: { holdings, statistics: stats },
      }
    } catch (error) {
      return {
        status: 'error',
        message: error instanceof Error ? error.message : 'Unknown error',
      }
    }
  },

  /**
   * Place order
   */
  placeOrder: async (order: PlaceOrderRequest): Promise<ApiResponse<{ orderid: string }>> => {
    try {
      const response = await orderCommands.placeOrder({
        symbol: order.symbol,
        exchange: order.exchange,
        side: order.action,
        quantity: order.quantity,
        price: order.price,
        order_type: order.pricetype,
        product: order.product,
        validity: order.validity || 'DAY',
        trigger_price: order.trigger_price,
        disclosed_quantity: order.disclosed_quantity,
        amo: order.amo || false,
        trail_price: order.trail_price,
        trail_percent: order.trail_percent,
        notional: order.notional,
        order_class: order.order_class,
        take_profit_price: order.take_profit_price,
        stop_loss_price: order.stop_loss_price,
        stop_loss_limit_price: order.stop_loss_limit_price,
      })

      return {
        status: 'success',
        data: { orderid: response.order_id },
      }
    } catch (error) {
      return {
        status: 'error',
        message: error instanceof Error ? error.message : 'Unknown error',
      }
    }
  },

  /**
   * Modify order
   */
  modifyOrder: async (
    orderid: string,
    orderData: {
      symbol: string
      exchange: string
      action: string
      product: string
      pricetype: string
      price: number
      quantity: number
      trigger_price?: number
      disclosed_quantity?: number
    }
  ): Promise<ApiResponse<{ orderid: string }>> => {
    try {
      const response = await orderCommands.modifyOrder(orderid, {
        quantity: orderData.quantity,
        price: orderData.price,
        order_type: orderData.pricetype,
        trigger_price: orderData.trigger_price,
      })

      return {
        status: 'success',
        data: { orderid: response.order_id },
      }
    } catch (error) {
      return {
        status: 'error',
        message: error instanceof Error ? error.message : 'Unknown error',
      }
    }
  },

  /**
   * Cancel order
   */
  cancelOrder: async (orderid: string): Promise<ApiResponse<{ orderid: string }>> => {
    try {
      const response = await orderCommands.cancelOrder(orderid)
      return {
        status: 'success',
        data: { orderid: response.order_id },
      }
    } catch (error) {
      return {
        status: 'error',
        message: error instanceof Error ? error.message : 'Unknown error',
      }
    }
  },

  /**
   * Close a specific position
   */
  closePosition: async (
    symbol: string,
    exchange: string,
    product: string
  ): Promise<ApiResponse<void>> => {
    try {
      // Get current position to determine quantity and direction
      const positions = await positionCommands.getPositions()
      const position = positions.find(
        (p) => p.symbol === symbol && p.exchange === exchange && p.product === product
      )

      if (!position || position.quantity === 0) {
        return {
          status: 'error',
          message: 'Position not found or already closed',
        }
      }

      await positionCommands.closePosition({
        symbol,
        exchange,
        product,
        quantity: Math.abs(position.quantity),
        position_type: position.quantity > 0 ? 'long' : 'short',
      })

      return { status: 'success' }
    } catch (error) {
      return {
        status: 'error',
        message: error instanceof Error ? error.message : 'Unknown error',
      }
    }
  },

  /**
   * Close all positions
   */
  closeAllPositions: async (): Promise<ApiResponse<void>> => {
    try {
      await positionCommands.closeAllPositions()
      return { status: 'success' }
    } catch (error) {
      return {
        status: 'error',
        message: error instanceof Error ? error.message : 'Unknown error',
      }
    }
  },

  /**
   * Cancel all orders
   */
  cancelAllOrders: async (): Promise<ApiResponse<void>> => {
    try {
      const orders = await orderCommands.getOrderBook()
      const pendingOrders = orders.filter(
        (o) => o.status === 'pending' || o.status === 'open' || o.status === 'trigger_pending'
      )

      await Promise.all(pendingOrders.map((o) => orderCommands.cancelOrder(o.order_id)))

      return { status: 'success' }
    } catch (error) {
      return {
        status: 'error',
        message: error instanceof Error ? error.message : 'Unknown error',
      }
    }
  },

  /**
   * Get market depth
   */
  getMarketDepth: async (exchange: string, symbol: string): Promise<MarketDepth> => {
    return quoteCommands.getMarketDepth(exchange, symbol)
  },

  /**
   * Place a basket of orders
   */
  placeBasketOrder: async (
    orders: PlaceOrderRequest[],
    expectedAnalyzeMode?: boolean
  ): Promise<ApiResponse<{ symbol: string; exchange: string; orderId: string | null; success: boolean; message: string }[]>> => {
    try {
      const results = await orderCommands.placeBasketOrder(
        orders.map((o) => ({
          symbol: o.symbol,
          exchange: o.exchange,
          side: o.action,
          quantity: o.quantity,
          price: o.price,
          order_type: o.pricetype,
          product: o.product,
          validity: o.validity || 'DAY',
          trigger_price: o.trigger_price,
          disclosed_quantity: o.disclosed_quantity,
          amo: o.amo || false,
          trail_price: o.trail_price,
          trail_percent: o.trail_percent,
          // A buy's attached stop and sell ("oto" / "bracket"): without these they'd be dropped.
          order_class: o.order_class,
          take_profit_price: o.take_profit_price,
          stop_loss_price: o.stop_loss_price,
          stop_loss_limit_price: o.stop_loss_limit_price,
        })),
        expectedAnalyzeMode
      )
      return {
        status: 'success',
        data: results.map((r, i) => ({
          symbol: orders[i].symbol,
          exchange: orders[i].exchange,
          orderId: r.order_id,
          success: r.success,
          message: r.message,
        })),
      }
    } catch (error) {
      return {
        status: 'error',
        message: error instanceof Error ? error.message : 'Unknown error',
      }
    }
  },
}

export default tradingApi
