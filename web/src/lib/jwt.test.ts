import { describe, expect, it } from 'vitest'
import { decodeJwtClaims, tokenSubject } from './jwt'

function token(claims: object): string {
  const encode = (value: object) => {
    const bytes = new TextEncoder().encode(JSON.stringify(value))
    const binary = String.fromCharCode(...bytes)
    return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '')
  }
  return `${encode({ alg: 'EdDSA' })}.${encode(claims)}.signature`
}

describe('jwt', () => {
  it('reads the claims and subject', () => {
    const t = token({ sub: 'abc', exp: 1, note: 'ü?>' })
    expect(decodeJwtClaims(t)).toEqual({ sub: 'abc', exp: 1, note: 'ü?>' })
    expect(tokenSubject(t)).toBe('abc')
  })

  it('returns null for malformed tokens', () => {
    expect(decodeJwtClaims('nope')).toBeNull()
    expect(decodeJwtClaims('a.!!!.c')).toBeNull()
    expect(tokenSubject('a.e30.c')).toBeNull()
  })
})
