import { describe, expect, it } from 'vitest'
import { ApiError } from '@/api/client'
import type { Credential } from '@/api/types'
import {
  credentialActionError,
  credentialKind,
  credentialLabel,
  credentialPathId,
  removalQuestion,
  verificationMethodLabel,
  verificationSummary,
} from './credentials'
import { formatDate } from './format'

const credential = (overrides: Partial<Credential>): Credential => ({
  method_type: 'email',
  method_id: 'ada@example.com',
  primary: false,
  verified: true,
  verified_at: null,
  verification_method: 'email_link',
  verification_provider: null,
  created_at: '2026-01-01T00:00:00Z',
  last_used_at: null,
  ...overrides,
})

const wallet = credential({ method_type: 'wallet', method_id: '0x1234567890abcdef1234567890abcdef12345678' })

describe('credential names', () => {
  it('names emails by address, wallets by short address and accounts by provider', () => {
    expect(credentialLabel(credential({}))).toBe('ada@example.com')
    expect(credentialLabel(wallet)).toBe('0x123456…5678')
    expect(credentialLabel(credential({ method_type: 'oauth', method_id: 'EpicGames' }))).toBe('Epic Games')
    expect(credentialLabel(credential({ method_type: 'oauth', method_id: 'google' }))).toBe('Google')
    expect(credentialKind(wallet)).toBe('Ethereum wallet')
  })

  it('uses provider slugs in paths and keeps addresses as listed', () => {
    expect(credentialPathId(credential({ method_type: 'oauth', method_id: 'EpicGames' }))).toBe('epic')
    expect(credentialPathId(credential({ method_type: 'oauth', method_id: 'myspace' }))).toBeNull()
    expect(credentialPathId(wallet)).toBe(wallet.method_id)
  })
})

describe('verificationMethodLabel', () => {
  it('names each way of proving ownership in plain words', () => {
    expect(verificationMethodLabel(credential({}))).toBe('email link')
    expect(verificationMethodLabel(credential({ verification_method: 'wallet_signature' }))).toBe('wallet signature')
    const oauth = (provider: string | null) =>
      credential({ method_type: 'oauth', method_id: 'EpicGames', verification_method: 'oauth', verification_provider: provider })
    expect(verificationMethodLabel(oauth('google'))).toBe('signing in with Google')
    expect(verificationMethodLabel(oauth('x'))).toBe('signing in with X')
    expect(verificationMethodLabel(oauth('epic'))).toBe('signing in with Epic Games')
  })

  it('falls back to the listed provider, and to null without a method', () => {
    const oauth = credential({ method_type: 'oauth', method_id: 'EpicGames', verification_method: 'oauth' })
    expect(verificationMethodLabel(oauth)).toBe('signing in with Epic Games')
    expect(verificationMethodLabel(credential({ verified: false, verification_method: null }))).toBeNull()
  })
})

describe('verificationSummary', () => {
  const at = '2025-01-21T12:00:00Z'

  it('says how and when a method was verified', () => {
    expect(verificationSummary(credential({ verified_at: at }))).toBe(`Verified by email link on ${formatDate(at)}`)
    expect(verificationSummary({ ...wallet, verification_method: 'wallet_signature', verified_at: at })).toBe(
      `Verified by wallet signature on ${formatDate(at)}`,
    )
    const google = credential({
      method_type: 'oauth',
      method_id: 'google',
      verification_method: 'oauth',
      verification_provider: 'google',
      verified_at: at,
    })
    expect(verificationSummary(google)).toBe(`Verified by signing in with Google on ${formatDate(at)}`)
  })

  it('says the date is unknown when it was not recorded or cannot be read', () => {
    expect(verificationSummary(credential({}))).toBe('Verified by email link, date unknown')
    expect(verificationSummary(credential({ verified_at: 'not a time' }))).toBe('Verified by email link, date unknown')
  })

  it('still says verified when no method is named', () => {
    expect(verificationSummary(credential({ verification_method: null }))).toBe('Verified, date unknown')
    expect(verificationSummary(credential({ verification_method: null, verified_at: at }))).toBe(`Verified on ${formatDate(at)}`)
  })

  it('tells how to verify a method that is not verified', () => {
    const unverified = { verified: false, verified_at: null, verification_method: null }
    expect(verificationSummary(credential(unverified))).toBe('Not verified yet: open the link emailed to this address.')
    expect(verificationSummary(credential({ ...unverified, method_type: 'oauth', method_id: 'google' }))).toBe(
      'Not verified: link it again to use it.',
    )
  })
})

describe('removalQuestion', () => {
  it('asks plainly for a method that is not primary', () => {
    expect(removalQuestion(credential({ method_type: 'oauth', method_id: 'google' }))).toBe(
      'Remove your Google account? It will no longer sign in to this account.',
    )
    expect(removalQuestion(wallet)).toBe('Remove wallet 0x123456…5678? It will no longer sign in to this account.')
  })

  it('warns that the primary method is replaced', () => {
    expect(removalQuestion(credential({ primary: true }))).toContain('It is your primary sign-in method')
  })
})

describe('credentialActionError', () => {
  it('explains the last sign-in method (409)', () => {
    const error = new ApiError(409, 'CONFLICT', 'Cannot remove the last sign-in method; add another one first')
    expect(credentialActionError(error)).toEqual({
      message: expect.stringContaining('This is your only way to sign in') as string,
      gone: false,
    })
  })

  it('asks to retry when another change is in progress (409)', () => {
    const error = new ApiError(409, 'CONFLICT', 'Another sign-in method change is in progress; try again')
    expect(credentialActionError(error).message).toContain('Try again in a moment')
  })

  it('marks a method that is gone (404) so the list is refreshed', () => {
    const failure = credentialActionError(new ApiError(404, 'NOT_FOUND', 'Sign-in method not found'))
    expect(failure.gone).toBe(true)
    expect(failure.message).toContain('no longer on your account')
  })

  it('passes other errors through', () => {
    expect(credentialActionError(new ApiError(0, 'NETWORK', 'Could not reach the server.'))).toEqual({
      message: 'Could not reach the server.',
      gone: false,
    })
  })
})
