import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { configuredProviders } from '@/api/oauth'

describe('configuredProviders', () => {
  it('keeps known providers in the app order', () => {
    expect(configuredProviders({ providers: ['epic', 'google'] })).toEqual(['google', 'epic'])
    expect(configuredProviders({ providers: ['x'] })).toEqual(['x'])
  })

  it('yields nothing for none, unknown names or malformed answers', () => {
    expect(configuredProviders({ providers: [] })).toEqual([])
    expect(configuredProviders({ providers: ['github'] })).toEqual([])
    for (const answer of [null, 'google', {}, { providers: 'google' }]) {
      expect(configuredProviders(answer)).toEqual([])
    }
  })
})

describe('loadOAuthProviders', () => {
  const fetchMock = vi.fn()

  beforeEach(() => {
    vi.resetModules()
    fetchMock.mockReset()
    vi.stubGlobal('fetch', fetchMock)
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  const load = async () => (await import('./useOAuthProviders')).loadOAuthProviders

  it('asks the server once', async () => {
    fetchMock.mockResolvedValue(new Response(JSON.stringify({ providers: ['google'] })))
    const loadOAuthProviders = await load()
    expect(await loadOAuthProviders()).toEqual(['google'])
    expect(await loadOAuthProviders()).toEqual(['google'])
    expect(fetchMock).toHaveBeenCalledTimes(1)
    expect(fetchMock.mock.calls[0]?.[0]).toBe('/v1/auth/oauth/providers')
  })

  it('treats a failed call as no providers and asks again later', async () => {
    fetchMock.mockRejectedValueOnce(new TypeError('offline'))
    fetchMock.mockResolvedValueOnce(new Response('{"error":{"code":"INTERNAL_ERROR"}}', { status: 500 }))
    fetchMock.mockResolvedValueOnce(new Response(JSON.stringify({ providers: ['x'] })))
    const loadOAuthProviders = await load()
    expect(await loadOAuthProviders()).toEqual([])
    expect(await loadOAuthProviders()).toEqual([])
    expect(await loadOAuthProviders()).toEqual(['x'])
  })
})
