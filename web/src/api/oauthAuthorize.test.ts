import { describe, expect, it } from 'vitest'
import { ApiError } from './client'
import { checkFromResponse } from './oauthAuthorize'

describe('checkFromResponse', () => {
  it('reads a valid request', () => {
    expect(
      checkFromResponse(200, { client_name: 'zpay operator console', deny_url: 'https://x/cb?error=access_denied' }),
    ).toEqual({
      kind: 'valid',
      clientName: 'zpay operator console',
      denyUrl: 'https://x/cb?error=access_denied',
    })
  })

  it('reads an invalid request with and without a way back', () => {
    expect(checkFromResponse(400, { error_description: 'unknown client_id' })).toEqual({
      kind: 'invalid',
      description: 'unknown client_id',
      errorUrl: null,
    })
    expect(checkFromResponse(400, { error_url: 'https://x/cb?error=invalid_request' })).toEqual({
      kind: 'invalid',
      description: 'This sign-in request is not valid.',
      errorUrl: 'https://x/cb?error=invalid_request',
    })
  })

  it('treats anything else as a server error', () => {
    expect(() => checkFromResponse(500, {})).toThrow(ApiError)
    expect(() => checkFromResponse(200, { client_name: 'x' })).toThrow(ApiError)
  })
})
