// lightweight-charts renders timestamps in UTC. To make the axis and crosshair
// read Eastern time, each point is shifted by the America/New_York offset
// (DST-aware via Intl — never a hardcoded -4/-5).
const ET_FMT = new Intl.DateTimeFormat('en-US', {
  timeZone: 'America/New_York',
  hour12: false,
  year: 'numeric',
  month: '2-digit',
  day: '2-digit',
  hour: '2-digit',
  minute: '2-digit',
  second: '2-digit',
})

/** UTC epoch seconds -> the same wall-clock moment in Eastern time, as epoch seconds. */
export function toEtSeconds(utcSeconds: number): number {
  const parts = ET_FMT.formatToParts(new Date(utcSeconds * 1000))
  const p: Record<string, string> = {}
  for (const part of parts) p[part.type] = part.value
  // hour can come back as "24" at midnight in some engines — normalize to 0.
  const hour = p.hour === '24' ? 0 : Number(p.hour)
  const asUtc = Date.UTC(Number(p.year), Number(p.month) - 1, Number(p.day), hour, Number(p.minute), Number(p.second))
  return Math.floor(asUtc / 1000)
}
