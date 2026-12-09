import { describe, expect, it } from 'vitest'
import type { WalletNonce } from '@/api/types'
import { nonceProblem, utf8ToHex, walletErrorMessage } from './ethereum'

const ADDRESS = '0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed'
const HOST = 'zauth.zero.tech'

function nonce(overrides: Partial<WalletNonce> = {}): WalletNonce {
  const domain = overrides.domain ?? HOST
  const address = overrides.address ?? ADDRESS
  return {
    nonce: 'n0nce1234',
    message: `${domain} wants you to sign in with your Ethereum account:\n${address}\n\nSign in to zid.\n\nURI: https://${domain}\nVersion: 1\nChain ID: 1\nNonce: n0nce1234\nIssued At: 2026-01-01T00:00:00Z`,
    domain,
    uri: `https://${domain}`,
    address,
    chain_id: '1',
    issued_at: '2026-01-01T00:00:00Z',
    expiration_time: null,
    ...overrides,
  }
}

describe('ethereum', () => {
  it('hex-encodes UTF-8 for personal_sign', () => {
    expect(utf8ToHex('hi')).toBe('0x6869')
    expect(utf8ToHex('é')).toBe('0xc3a9')
  })

  it('accepts a message for this site and address', () => {
    expect(nonceProblem(nonce(), HOST, ADDRESS.toLowerCase())).toBeNull()
  })

  it('refuses a message for another site or address', () => {
    expect(nonceProblem(nonce({ domain: 'evil.example' }), HOST, ADDRESS)).toMatch(/another site/)
    const other = '0x0000000000000000000000000000000000000001'
    expect(nonceProblem(nonce(), HOST, other)).toMatch(/another address/)
    expect(nonceProblem(nonce({ nonce: 'different1' }), HOST, ADDRESS)).toMatch(/malformed/)
  })

  it('explains wallet errors', () => {
    expect(walletErrorMessage({ code: 4001 })).toMatch(/cancelled/)
    expect(walletErrorMessage(new Error('x'))).toMatch(/could not complete/)
  })
})
