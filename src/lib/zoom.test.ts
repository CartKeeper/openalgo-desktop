import { describe, expect, it } from 'vitest'
import { nextZoom, zoomActionFor } from './zoom'

const key = (k: string, mods: Partial<{ metaKey: boolean; ctrlKey: boolean; altKey: boolean }> = {}) => ({
  key: k,
  metaKey: false,
  ctrlKey: false,
  altKey: false,
  ...mods,
})

describe('zoomActionFor', () => {
  it('reads Cmd + / Cmd = as bigger, Cmd − as smaller, Cmd 0 as normal', () => {
    expect(zoomActionFor(key('=', { metaKey: true }))).toBe('in')
    expect(zoomActionFor(key('+', { metaKey: true }))).toBe('in')
    expect(zoomActionFor(key('-', { metaKey: true }))).toBe('out')
    expect(zoomActionFor(key('0', { metaKey: true }))).toBe('reset')
    expect(zoomActionFor(key('=', { ctrlKey: true }))).toBe('in')
  })

  it('ignores the keys without Cmd/Ctrl, with Option, and other shortcuts', () => {
    expect(zoomActionFor(key('='))).toBeNull()
    expect(zoomActionFor(key('=', { metaKey: true, altKey: true }))).toBeNull()
    expect(zoomActionFor(key('k', { metaKey: true }))).toBeNull()
  })
})

describe('nextZoom', () => {
  it('steps through the browser zoom levels', () => {
    expect(nextZoom(1, 'in')).toBe(1.1)
    expect(nextZoom(1.1, 'in')).toBe(1.25)
    expect(nextZoom(1, 'out')).toBe(0.9)
    expect(nextZoom(1.75, 'reset')).toBe(1)
  })

  it('stops at 300% and 50%', () => {
    expect(nextZoom(3, 'in')).toBe(3)
    expect(nextZoom(0.5, 'out')).toBe(0.5)
  })
})
