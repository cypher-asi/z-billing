import { describe, expect, it } from 'vitest'
import {
  checkOAuthCallback,
  OAUTH_MAX_AGE_MS,
  safeAuthorizationUrl,
  savePendingOAuth,
  takePendingOAuth,
  type PendingOAuth,
} from './oauthState'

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
const pending: PendingOAuth = {
  provider: 'google',
  purpose: 'signin',
  state: 'state-abc',
  codeVerifier: 'verifier-xyz',
  createdAt: NOW - 1000,
  returnTo: '/account',
}

const params = (query: string) => new URLSearchParams(query)

describe('oauth state', () => {
  it('is taken once from storage', () => {
    const store = memoryStore()
    savePendingOAuth(store, pending)
    expect(takePendingOAuth(store)).toEqual(pending)
    expect(takePendingOAuth(store)).toBeNull()
    expect(store.data.size).toBe(0)
  })

  it('ignores unreadable entries', () => {
    const store = memoryStore()
    store.setItem('zid.oauth', '{"state":1}')
    expect(takePendingOAuth(store)).toBeNull()
    store.setItem('zid.oauth', 'not json')
    expect(takePendingOAuth(store)).toBeNull()
  })

  it('accepts the matching callback', () => {
    const check = checkOAuthCallback('google', params('code=c1&state=state-abc'), pending, NOW)
    expect(check).toEqual({ ok: true, pending, code: 'c1' })
  })

  it('refuses a state mismatch, a missing state or a missing flow', () => {
    expect(checkOAuthCallback('google', params('code=c1&state=other'), pending, NOW).ok).toBe(false)
    expect(checkOAuthCallback('google', params('code=c1'), pending, NOW).ok).toBe(false)
    expect(checkOAuthCallback('google', params('code=c1&state=state-abc'), null, NOW).ok).toBe(false)
  })

  it('refuses another provider, an old flow or a missing code', () => {
    expect(checkOAuthCallback('x', params('code=c1&state=state-abc'), pending, NOW).ok).toBe(false)
    const old = { ...pending, createdAt: NOW - OAUTH_MAX_AGE_MS - 1 }
    expect(checkOAuthCallback('google', params('code=c1&state=state-abc'), old, NOW).ok).toBe(false)
    expect(checkOAuthCallback('google', params('state=state-abc'), pending, NOW).ok).toBe(false)
  })

  it('reports provider errors', () => {
    const denied = checkOAuthCallback('google', params('error=access_denied&state=state-abc'), pending, NOW)
    expect(denied).toEqual({ ok: false, error: 'You cancelled at Google. Nothing was changed.' })
  })

  it('only follows https authorization URLs', () => {
    expect(safeAuthorizationUrl('https://accounts.google.com/o/oauth2/v2/auth?x=1')).toContain('https://accounts.google.com')
    expect(() => safeAuthorizationUrl('javascript:alert(1)')).toThrow()
    expect(() => safeAuthorizationUrl('http://example.com')).toThrow()
    expect(() => safeAuthorizationUrl('not a url')).toThrow()
  })
})
