import { invoke } from '@tauri-apps/api/core'
import { ArrowLeft, Check, Globe, Key, Loader2, Trash2, X } from 'lucide-react'
import { useEffect, useState } from 'react'
import { Link, useLocation, useNavigate } from 'react-router-dom'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'

interface ProviderConfig {
  id: string
  name: string
  description: string
  required: boolean
  configured: boolean
}

/** Today's Equibles usage (`get_equibles_usage`). */
export interface EquiblesUsage {
  configured: boolean
  day: string
  requests: number
  remaining: number | null
  daily_limit: number | null
  reset_at: string | null
  exhausted: boolean
  fallbacks: number
  cache_hits: number
}

/** The reset as a 12-hour Eastern time ("7:00 PM ET"); Equibles resets at the next UTC midnight. */
function formatReset(u: EquiblesUsage): string {
  const reset = u.reset_at
    ? new Date(u.reset_at)
    : new Date(`${u.day}T00:00:00Z`).getTime() + 24 * 60 * 60 * 1000
  const time = new Intl.DateTimeFormat('en-US', {
    timeZone: 'America/New_York',
    hour: 'numeric',
    minute: '2-digit',
    hour12: true,
  }).format(reset)
  return `${time} ET`
}

/** One line saying how much of today's Equibles allowance is spent and what covered the rest. */
export function formatEquiblesUsage(u: EquiblesUsage): string {
  const reset = formatReset(u)
  const extras = [
    u.cache_hits > 0 ? `${u.cache_hits} from cache` : null,
    u.fallbacks > 0 ? `${u.fallbacks} served by FMP` : null,
  ].filter(Boolean)
  const tail = extras.length > 0 ? ` · ${extras.join(' · ')}` : ''

  if (u.exhausted) {
    const limit = u.daily_limit ?? 100
    return `Today's ${limit} requests are used up · FMP answers until ${reset}${tail}`
  }
  if (u.daily_limit != null && u.remaining != null) {
    const used = u.daily_limit - u.remaining
    return `${used} of ${u.daily_limit} used today (${u.requests} by this app) · resets ${reset}${tail}`
  }
  return `No requests yet today · resets ${reset}${tail}`
}

export default function GenericSetup() {
  const navigate = useNavigate()
  const location = useLocation()
  const isSettingsMode = location.pathname === '/providers'
  const [providers, setProviders] = useState<ProviderConfig[]>([
    {
      id: 'anthropic',
      name: 'Anthropic (Claude)',
      description: 'AI Research Copilot — Claude-powered financial research assistant',
      required: false,
      configured: false,
    },
    {
      id: 'equibles',
      name: 'Equibles',
      description:
        'SEC fundamentals, 13F holdings, insider & congress trades, short data, earnings-call intel — first source, FMP is its backup (100 req/day free)',
      required: false,
      configured: false,
    },
    {
      id: 'fmp',
      name: 'Financial Modeling Prep',
      description: 'Fundamentals, news, screener, analyst data (250 req/day free)',
      required: false,
      configured: false,
    },
    {
      id: 'fred',
      name: 'FRED (Federal Reserve)',
      description: 'Economic indicators, interest rates, calendar (120 req/min free)',
      required: false,
      configured: false,
    },
  ])
  const [editingProvider, setEditingProvider] = useState<string | null>(null)
  const [apiKeyInput, setApiKeyInput] = useState('')
  const [isSaving, setIsSaving] = useState(false)
  const [isLoading, setIsLoading] = useState(true)
  const [equiblesUsage, setEquiblesUsage] = useState<EquiblesUsage | null>(null)

  useEffect(() => {
    loadProviderStatus()
  }, [])

  const loadProviderStatus = async () => {
    try {
      const configured = await invoke<string[]>('get_configured_providers')
      setProviders((prev) =>
        prev.map((p) => ({
          ...p,
          configured: configured.includes(p.id),
        }))
      )
    } catch (err) {
      console.error('Failed to load provider status:', err)
    } finally {
      setIsLoading(false)
    }
    try {
      setEquiblesUsage(await invoke<EquiblesUsage>('get_equibles_usage'))
    } catch (err) {
      console.error('Failed to load Equibles usage:', err)
    }
  }

  const handleSaveKey = async (providerId: string) => {
    if (!apiKeyInput.trim()) {
      toast.error('API key cannot be empty')
      return
    }

    setIsSaving(true)
    try {
      await invoke('save_provider_api_key', {
        provider: providerId,
        apiKey: apiKeyInput.trim(),
      })
      toast.success(`${providers.find((p) => p.id === providerId)?.name} API key saved`)
      setEditingProvider(null)
      setApiKeyInput('')
      await loadProviderStatus()
    } catch (err) {
      console.error('Failed to save API key:', err)
      const msg = err instanceof Error ? err.message : String(err)
      toast.error(`Failed to save: ${msg}`)
    } finally {
      setIsSaving(false)
    }
  }

  const handleDeleteKey = async (providerId: string) => {
    try {
      await invoke('delete_provider_api_key', { provider: providerId })
      toast.success('API key removed')
      await loadProviderStatus()
    } catch (err) {
      console.error('Failed to delete API key:', err)
    }
  }

  if (isLoading) {
    return (
      <div className="min-h-screen flex items-center justify-center">
        <Loader2 className="h-8 w-8 animate-spin" />
      </div>
    )
  }

  if (isSettingsMode) {
    return (
      <div className="space-y-6">
        <div>
          <div className="flex items-center gap-2 mb-1">
            <Link to="/dashboard" className="text-muted-foreground hover:text-foreground">
              <ArrowLeft className="h-4 w-4" />
            </Link>
            <h1 className="text-2xl font-bold">Data Providers</h1>
          </div>
          <p className="text-sm text-muted-foreground">
            Configure API keys for market data, research, and AI features.
          </p>
        </div>

        <Card>
          <CardContent className="space-y-4 pt-6">
            {/* Yahoo Finance - always available */}
            <div className="flex items-center justify-between p-4 rounded-lg border bg-muted/50">
              <div className="flex-1">
                <div className="flex items-center gap-2">
                  <span className="font-medium text-sm">Yahoo Finance</span>
                  <Check className="h-4 w-4 text-green-500" />
                </div>
                <p className="text-xs text-muted-foreground mt-1">
                  Real-time quotes, historical prices, global symbol search (no key required)
                </p>
              </div>
            </div>

            {/* Configurable providers */}
            {providers.map((provider) => (
              <div
                key={provider.id}
                className="flex items-center justify-between p-4 rounded-lg border"
              >
                <div className="flex-1">
                  <div className="flex items-center gap-2">
                    <span className="font-medium text-sm">{provider.name}</span>
                    {provider.configured ? (
                      <Check className="h-4 w-4 text-green-500" />
                    ) : (
                      <X className="h-4 w-4 text-muted-foreground" />
                    )}
                  </div>
                  <p className="text-xs text-muted-foreground mt-1">{provider.description}</p>
                  {provider.id === 'equibles' && provider.configured && equiblesUsage && (
                    <p
                      className={`text-xs mt-1 tabular-nums ${
                        equiblesUsage.exhausted ? 'text-amber-500' : 'text-muted-foreground'
                      }`}
                      data-testid="equibles-usage"
                    >
                      {formatEquiblesUsage(equiblesUsage)}
                    </p>
                  )}
                </div>

                <div className="flex items-center gap-2 ml-4">
                  {editingProvider === provider.id ? (
                    <div className="flex items-center gap-2">
                      <Input
                        type="password"
                        placeholder="Enter API key"
                        value={apiKeyInput}
                        onChange={(e) => setApiKeyInput(e.target.value)}
                        className="w-48 h-8 text-sm"
                        onKeyDown={(e) => {
                          if (e.key === 'Enter') handleSaveKey(provider.id)
                          if (e.key === 'Escape') {
                            setEditingProvider(null)
                            setApiKeyInput('')
                          }
                        }}
                        autoFocus
                      />
                      <Button
                        size="sm"
                        onClick={() => handleSaveKey(provider.id)}
                        disabled={isSaving}
                      >
                        {isSaving ? <Loader2 className="h-3 w-3 animate-spin" /> : 'Save'}
                      </Button>
                      <Button
                        size="sm"
                        variant="ghost"
                        onClick={() => {
                          setEditingProvider(null)
                          setApiKeyInput('')
                        }}
                      >
                        <X className="h-3 w-3" />
                      </Button>
                    </div>
                  ) : provider.configured ? (
                    <Button
                      size="sm"
                      variant="ghost"
                      className="text-destructive hover:text-destructive"
                      onClick={() => handleDeleteKey(provider.id)}
                    >
                      <Trash2 className="h-3 w-3" />
                    </Button>
                  ) : (
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={() => {
                        setEditingProvider(provider.id)
                        setApiKeyInput('')
                      }}
                    >
                      <Key className="h-3 w-3 mr-1" />
                      Add Key
                    </Button>
                  )}
                </div>
              </div>
            ))}
          </CardContent>
        </Card>
      </div>
    )
  }

  return (
    <div className="min-h-screen flex items-center justify-center py-8 px-4">
      <div className="w-full max-w-2xl">
        <Card className="shadow-xl">
          <CardHeader className="text-center">
            <div className="flex justify-center mb-4">
              <Globe className="h-12 w-12 text-primary" />
            </div>
            <CardTitle className="text-2xl">Research Only Mode Setup</CardTitle>
            <CardDescription>
              Configure data provider API keys for market research and analysis.
              Yahoo Finance works without an API key.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-4">
            {/* Yahoo Finance - always available */}
            <div className="flex items-center justify-between p-4 rounded-lg border bg-muted/50">
              <div className="flex-1">
                <div className="flex items-center gap-2">
                  <span className="font-medium text-sm">Yahoo Finance</span>
                  <Check className="h-4 w-4 text-green-500" />
                </div>
                <p className="text-xs text-muted-foreground mt-1">
                  Real-time quotes, historical prices, global symbol search (no key required)
                </p>
              </div>
            </div>

            {/* Configurable providers */}
            {providers.map((provider) => (
              <div
                key={provider.id}
                className="flex items-center justify-between p-4 rounded-lg border"
              >
                <div className="flex-1">
                  <div className="flex items-center gap-2">
                    <span className="font-medium text-sm">{provider.name}</span>
                    {provider.configured ? (
                      <Check className="h-4 w-4 text-green-500" />
                    ) : (
                      <X className="h-4 w-4 text-muted-foreground" />
                    )}
                  </div>
                  <p className="text-xs text-muted-foreground mt-1">{provider.description}</p>
                </div>

                <div className="flex items-center gap-2 ml-4">
                  {editingProvider === provider.id ? (
                    <div className="flex items-center gap-2">
                      <Input
                        type="password"
                        placeholder="Enter API key"
                        value={apiKeyInput}
                        onChange={(e) => setApiKeyInput(e.target.value)}
                        className="w-48 h-8 text-sm"
                        onKeyDown={(e) => {
                          if (e.key === 'Enter') handleSaveKey(provider.id)
                          if (e.key === 'Escape') {
                            setEditingProvider(null)
                            setApiKeyInput('')
                          }
                        }}
                        autoFocus
                      />
                      <Button
                        size="sm"
                        onClick={() => handleSaveKey(provider.id)}
                        disabled={isSaving}
                      >
                        {isSaving ? <Loader2 className="h-3 w-3 animate-spin" /> : 'Save'}
                      </Button>
                      <Button
                        size="sm"
                        variant="ghost"
                        onClick={() => {
                          setEditingProvider(null)
                          setApiKeyInput('')
                        }}
                      >
                        <X className="h-3 w-3" />
                      </Button>
                    </div>
                  ) : provider.configured ? (
                    <Button
                      size="sm"
                      variant="ghost"
                      className="text-destructive hover:text-destructive"
                      onClick={() => handleDeleteKey(provider.id)}
                    >
                      <Trash2 className="h-3 w-3" />
                    </Button>
                  ) : (
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={() => {
                        setEditingProvider(provider.id)
                        setApiKeyInput('')
                      }}
                    >
                      <Key className="h-3 w-3 mr-1" />
                      Add Key
                    </Button>
                  )}
                </div>
              </div>
            ))}

            <div className="pt-4">
              <Button className="w-full" onClick={() => navigate('/dashboard')}>
                Continue to Dashboard
              </Button>
              <p className="text-xs text-muted-foreground text-center mt-2">
                You can configure API keys later in Settings.
              </p>
            </div>
          </CardContent>
        </Card>
      </div>
    </div>
  )
}
