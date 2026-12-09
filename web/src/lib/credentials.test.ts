import { describe, expect, it } from 'vitest'
import { ApiError } from '@/api/client'
import type { Credential } from '@/api/types'
import { credentialActionError, credentialKind, credentialLabel, credentialPathId, removalQuestion } from './credentials'

const credential = (overrides: Partial<Credential>): Credential => ({
  method_type: 'email',
  method_id: 'ada@example.com',
  primary: false,
  verified: true,
  created_at: '2026-01-01T00:00:00Z',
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
