import { getCurrentWebview } from '@tauri-apps/api/webview'
import { toast } from 'sonner'

/**
 * App-wide zoom: Cmd + (or Cmd =) bigger, Cmd − smaller, Cmd 0 back to 100%.
 * Zooms the whole page (text, spacing, charts) like a browser does, and is
 * remembered between launches.
 */

/** The same steps browsers use. */
export const ZOOM_LEVELS = [0.5, 0.67, 0.75, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2, 2.5, 3] as const

const STORAGE_KEY = 'openalgo.zoom'
const TOAST_ID = 'zoom-level'

export type ZoomAction = 'in' | 'out' | 'reset'

/** The next level from `current` (snapping to the nearest step first). */
export function nextZoom(current: number, action: ZoomAction): number {
  if (action === 'reset') return 1
  if (action === 'in') return ZOOM_LEVELS.find((l) => l > current + 0.001) ?? ZOOM_LEVELS[ZOOM_LEVELS.length - 1]
  return [...ZOOM_LEVELS].reverse().find((l) => l < current - 0.001) ?? ZOOM_LEVELS[0]
}

/** The zoom action a key press asks for, or null. Cmd on the Mac, Ctrl elsewhere. */
export function zoomActionFor(e: Pick<KeyboardEvent, 'key' | 'metaKey' | 'ctrlKey' | 'altKey'>): ZoomAction | null {
  if (!(e.metaKey || e.ctrlKey) || e.altKey) return null
  switch (e.key) {
    case '=':
    case '+':
      return 'in'
    case '-':
    case '_':
      return 'out'
    case '0':
      return 'reset'
    default:
      return null
  }
}

export function savedZoom(): number {
  const raw = Number(localStorage.getItem(STORAGE_KEY))
  return ZOOM_LEVELS.some((l) => l === raw) ? raw : 1
}

async function applyZoom(level: number): Promise<void> {
  await getCurrentWebview().setZoom(level)
}

let current = 1

/** Restores the saved zoom and listens for the zoom keys. Call once at startup. */
export function installZoom(): void {
  current = savedZoom()
  if (current !== 1) {
    applyZoom(current).catch(() => {
      current = 1 // outside Tauri (tests, plain browser): nothing to zoom
    })
  }

  window.addEventListener(
    'keydown',
    (e) => {
      const action = zoomActionFor(e)
      if (!action) return
      e.preventDefault()
      const level = nextZoom(current, action)
      if (level === current && action !== 'reset') {
        toast(`Text size ${Math.round(level * 100)}% (${action === 'in' ? 'largest' : 'smallest'})`, { id: TOAST_ID })
        return
      }
      applyZoom(level)
        .then(() => {
          current = level
          localStorage.setItem(STORAGE_KEY, String(level))
          toast(`Text size ${Math.round(level * 100)}%`, {
            id: TOAST_ID,
            description: 'Cmd + bigger · Cmd − smaller · Cmd 0 normal',
          })
        })
        .catch(() => toast.error("Couldn't change the text size"))
    },
    { capture: true }
  )
}
