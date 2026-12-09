import { afterEach, describe, expect, it, vi } from 'vitest'
import { ApiError, errorCode, request } from './client'

function answer(status: number, body: unknown) {
  vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response(JSON.stringify(body), { status })))
}

async function failure(path = '/v1/x'): Promise<ApiError> {
  try {
    await request(path, { method: 'POST', body: {} })
  } catch (error) {
    if (error instanceof ApiError) return error
  }
  throw new Error('expected an ApiError')
}

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('request errors', () => {
  it('explains EMAIL_NOT_VERIFIED and keeps its code', async () => {
    answer(403, { error: { code: 'EMAIL_NOT_VERIFIED', message: 'Email not verified' } })
    const error = await failure()
    expect(error.status).toBe(403)
    expect(errorCode(error)).toBe('EMAIL_NOT_VERIFIED')
    expect(error.message).toMatch(/^Verify your email address first/)
  })

  it('explains INVALID_TOKEN', async () => {
    answer(400, { error: { code: 'INVALID_TOKEN', message: 'Invalid or expired token' } })
    const error = await failure()
    expect(error.code).toBe('INVALID_TOKEN')
    expect(error.message).toBe('This link is invalid, has expired or was already used.')
  })

  it('has no code for errors that are not from the server', () => {
    expect(errorCode(new Error('boom'))).toBeNull()
  })
})
