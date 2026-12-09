import { describe, expect, it } from 'vitest'
import {
  forgetPendingSignUps,
  loadPendingSignUps,
  MAX_PENDING_SIGN_UPS,
  PENDING_SIGN_UP_LIFETIME_MS,
  savePendingSignUp,
} from './pendingSignUp'

function memoryStore() {
  const data = new Map<string, string>()
  return {
    data,
    getItem: (key: string) => data.get(key) ?? null,
    setItem: (key: string, value: string) => void data.set(key, value),
    removeItem: (key: string) => void data.delete(key),
  }
}

const NOW = 1_800_000_000_000
const SECRET = 'ab'.repeat(32)
const OTHER = 'cd'.repeat(32)

describe('pending sign-ups', () => {
  it('keep the secret and address for the link lifetime', () => {
    const store = memoryStore()
    savePendingSignUp(SECRET, 'ada@example.com', NOW, store)
    expect(loadPendingSignUps(NOW + 1000, store)).toEqual([
      { secret: SECRET, email: 'ada@example.com', expiresAt: NOW + PENDING_SIGN_UP_LIFETIME_MS },
    ])
    expect(PENDING_SIGN_UP_LIFETIME_MS).toBe(24 * 60 * 60 * 1000)
  })

  it('ignore expired entries', () => {
    const store = memoryStore()
    savePendingSignUp(SECRET, 'ada@example.com', NOW, store)
    expect(loadPendingSignUps(NOW + PENDING_SIGN_UP_LIFETIME_MS - 1, store)).toHaveLength(1)
    expect(loadPendingSignUps(NOW + PENDING_SIGN_UP_LIFETIME_MS, store)).toEqual([])
  })

  it('keep earlier sign-ups behind the newest, up to the cap', () => {
    const store = memoryStore()
    savePendingSignUp(SECRET, 'ada@example.com', NOW, store)
    savePendingSignUp(OTHER, 'ada@example.com', NOW + 1, store)
    expect(loadPendingSignUps(NOW + 2, store).map((p) => p.secret)).toEqual([OTHER, SECRET])
    for (let i = 0; i < MAX_PENDING_SIGN_UPS; i++) savePendingSignUp(`s${i}`, 'bob@example.com', NOW + 2, store)
    const kept = loadPendingSignUps(NOW + 3, store)
    expect(kept).toHaveLength(MAX_PENDING_SIGN_UPS)
    expect(kept[0]?.secret).toBe(`s${MAX_PENDING_SIGN_UPS - 1}`)
  })

  it('forget only the opened address', () => {
    const store = memoryStore()
    savePendingSignUp(SECRET, 'Ada@Example.com', NOW, store)
    savePendingSignUp(OTHER, 'bob@example.com', NOW, store)
    forgetPendingSignUps('ada@example.com', NOW, store)
    expect(loadPendingSignUps(NOW, store).map((p) => p.email)).toEqual(['bob@example.com'])
    forgetPendingSignUps('bob@example.com', NOW, store)
    expect(store.data.size).toBe(0)
  })

  it('ignore missing and malformed entries', () => {
    const store = memoryStore()
    expect(loadPendingSignUps(NOW, store)).toEqual([])
    for (const raw of [
      'not json',
      'null',
      `{"secret":"${SECRET}","email":"ada@example.com","expiresAt":1900000000000}`,
      '[{"email":"ada@example.com","expiresAt":1900000000000}]',
      '[{"secret":"","email":"ada@example.com","expiresAt":1900000000000}]',
      `[{"secret":"${SECRET}","email":"ada@example.com","expiresAt":"tomorrow"}]`,
      `[{"secret":"${SECRET}","expiresAt":1900000000000}]`,
    ]) {
      store.setItem('zid.pendingSignUps', raw)
      expect(loadPendingSignUps(NOW, store)).toEqual([])
    }
  })

  it('do nothing without storage', () => {
    expect(() => savePendingSignUp(SECRET, 'ada@example.com', NOW, null)).not.toThrow()
    expect(loadPendingSignUps(NOW, null)).toEqual([])
    expect(() => forgetPendingSignUps('ada@example.com', NOW, null)).not.toThrow()
  })
})
