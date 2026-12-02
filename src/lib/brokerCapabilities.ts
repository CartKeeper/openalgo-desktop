export type OrderType = 'MARKET' | 'LIMIT' | 'SL' | 'SL-M' | 'TRAILING_STOP'
export type Validity = 'DAY' | 'GTC' | 'IOC' | 'FOK'

export interface BrokerCapabilities {
  orderTypes: OrderType[]
  validity: Validity[]
  extendedHours: boolean
  /**
   * Takes a stop attached to a buy (order class "oto"): the broker holds the
   * stop and switches it on once the buy fills. Only Alpaca's adapter sends it.
   */
  attachedStop: boolean
}

export const BROKER_CAPABILITIES: Record<string, BrokerCapabilities> = {
  alpaca: {
    orderTypes: ['MARKET', 'LIMIT', 'SL', 'SL-M', 'TRAILING_STOP'],
    validity: ['DAY', 'GTC', 'IOC', 'FOK'],
    extendedHours: true,
    attachedStop: true,
  },
  tradier: {
    orderTypes: ['MARKET', 'LIMIT', 'SL', 'SL-M', 'TRAILING_STOP'],
    validity: ['DAY', 'GTC'],
    extendedHours: false,
    attachedStop: false,
  },
  schwab: {
    orderTypes: ['MARKET', 'LIMIT', 'SL', 'SL-M', 'TRAILING_STOP'],
    validity: ['DAY', 'GTC'],
    extendedHours: true,
    attachedStop: false,
  },
  ibkr: {
    orderTypes: ['MARKET', 'LIMIT', 'SL', 'SL-M', 'TRAILING_STOP'],
    validity: ['DAY', 'GTC', 'IOC'],
    extendedHours: true,
    attachedStop: false,
  },
  angel: {
    orderTypes: ['MARKET', 'LIMIT', 'SL', 'SL-M'],
    validity: ['DAY'],
    extendedHours: true,
    attachedStop: false,
  },
  zerodha: {
    orderTypes: ['MARKET', 'LIMIT', 'SL', 'SL-M'],
    validity: ['DAY', 'IOC'],
    extendedHours: true,
    attachedStop: false,
  },
  fyers: {
    orderTypes: ['MARKET', 'LIMIT', 'SL', 'SL-M'],
    validity: ['DAY', 'IOC'],
    extendedHours: true,
    attachedStop: false,
  },
}

export const DEFAULT_CAPABILITIES: BrokerCapabilities = {
  orderTypes: ['MARKET', 'LIMIT', 'SL', 'SL-M', 'TRAILING_STOP'],
  validity: ['DAY', 'GTC', 'IOC', 'FOK'],
  extendedHours: true,
  attachedStop: false,
}

/** The signed-in broker's capabilities; unknown or missing brokers get the defaults. */
export function capabilitiesFor(brokerId: string | null | undefined): BrokerCapabilities {
  return (brokerId && BROKER_CAPABILITIES[brokerId]) || DEFAULT_CAPABILITIES
}
