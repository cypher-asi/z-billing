import { describe, expect, it } from 'vitest'
import { authorizeRequest, isRedirectFor, returnPath } from './authorizeRequest'

const REDIRECT = 'https://zpay.zero.tech/operator/api/sign-in/callback'
const QUERY =
  '?response_type=code&client_id=zpay-operator&redirect_uri=' +
  encodeURIComponent(REDIRECT) +
  '&state=abc&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&code_challenge_method=S256'

describe('authorizeRequest', () => {
  it('reads the six authorize parameters and ignores others', () => {
    expect(authorizeRequest(`${QUERY}&utm=x`)).toEqual({
      response_type: 'code',
      client_id: 'zpay-operator',
      redirect_uri: REDIRECT,
      state: 'abc',
      code_challenge: 'E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM',
      code_challenge_method: 'S256',
    })
  })

  it('leaves missing parameters out', () => {
    expect(authorizeRequest('?client_id=zpay-operator')).toEqual({ client_id: 'zpay-operator' })
  })

  it('refuses a repeated parameter', () => {
    expect(authorizeRequest(`${QUERY}&redirect_uri=https%3A%2F%2Fevil.com`)).toBeNull()
    expect(authorizeRequest(`${QUERY}&state=other`)).toBeNull()
  })
})

describe('isRedirectFor', () => {
  const request = { redirect_uri: REDIRECT }

  it('accepts the exact redirect URI with a query', () => {
    expect(isRedirectFor(`${REDIRECT}?code=x&state=abc`, request)).toBe(true)
    expect(isRedirectFor(`${REDIRECT}?error=access_denied&state=abc`, request)).toBe(true)
  })

  it('refuses anything else', () => {
    for (const target of [
      REDIRECT,
      `${REDIRECT}/?code=x`,
      `${REDIRECT}s?code=x`,
      `${REDIRECT}#code=x`,
      'https://zpay.zero.tech/operator?code=x',
      'https://zpay.zero.tech.evil.com/operator/api/sign-in/callback?code=x',
      'https://evil.com/?code=x',
      '',
    ]) {
      expect(isRedirectFor(target, request), target).toBe(false)
    }
    expect(isRedirectFor(`${REDIRECT}?code=x`, {})).toBe(false)
  })

  it('appends with & when the registered URI has a query', () => {
    const withQuery = { redirect_uri: 'https://app.zero.tech/cb?v=1' }
    expect(isRedirectFor('https://app.zero.tech/cb?v=1&code=x', withQuery)).toBe(true)
    expect(isRedirectFor('https://app.zero.tech/cb?v=1?code=x', withQuery)).toBe(false)
  })
})

describe('returnPath', () => {
  it('keeps the query so sign-in comes back to the same request', () => {
    expect(returnPath('/oauth/authorize', QUERY)).toBe(`/oauth/authorize${QUERY}`)
  })
})
