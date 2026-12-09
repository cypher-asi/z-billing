import { beforeEach, describe, expect, it, vi } from 'vitest'

const api = vi.hoisted(() => ({ upgradeIdentity: vi.fn() }))
const worker = vi.hoisted(() => ({ crypto: vi.fn(), nowSeconds: vi.fn(() => 1_765_000_000) }))
const storage = vi.hoisted(() => ({ saveVault: vi.fn(), vaultSummary: vi.fn() }))

vi.mock('@/api/zid', () => api)
vi.mock('@/crypto/zid', () => worker)
vi.mock('@/session/storage', () => storage)

import { ApiError } from '@/api/client'
import type { Authed } from '@/api/zid'
import type { CreatedIdentity } from '@/crypto/types'
import {
  commitUpgrade,
  prepareUpgrade,
  reauthStatus,
  REAUTH_MESSAGE,
  REAUTH_SAFETY_MS,
  upgradeFailure,
} from './upgrade'

const call = vi.fn() as unknown as Authed
const NOW = 1_765_000_000_000

const prepared: CreatedIdentity = {
  request: {
    new_isk_public: 'aa',
    commitment: 'bb',
    new_isk_signature: 'cc',
    machine_key: { machine_id: 'm-1', public_key: 'dd', capabilities: ['AUTHENTICATE', 'SIGN', 'ENCRYPT'] },
    machine_authorization_signature: 'ee',
    created_at: 1_765_000_000,
  },
  vault: '{"identity_id":"id-1","machine_id":"m-1"}',
  user_shards: ['one', 'two', 'three'],
  identity_id: 'id-1',
  machine_id: 'm-1',
  fingerprint: 'fp',
}

beforeEach(() => {
  vi.clearAllMocks()
})

describe('reauthStatus', () => {
  it('counts down from the sign-in, keeping a safety margin', () => {
    expect(reauthStatus(NOW, NOW)).toEqual({ fresh: true, remainingMs: 300_000 - REAUTH_SAFETY_MS })
    expect(reauthStatus(NOW - 60_000, NOW, 300)).toEqual({ fresh: true, remainingMs: 240_000 - REAUTH_SAFETY_MS })
  })

  it('is stale once the window minus the margin has passed', () => {
    expect(reauthStatus(NOW - (300_000 - REAUTH_SAFETY_MS), NOW)).toEqual({ fresh: false })
    expect(reauthStatus(NOW - 3_600_000, NOW)).toEqual({ fresh: false })
  })

  it('treats an unknown or future sign-in time as stale', () => {
    expect(reauthStatus(undefined, NOW)).toEqual({ fresh: false })
    expect(reauthStatus(NOW + 120_000, NOW)).toEqual({ fresh: false })
  })

  it('follows the server-given maximum age', () => {
    expect(reauthStatus(NOW - 100_000, NOW, 60)).toEqual({ fresh: false })
  })
})

describe('prepareUpgrade', () => {
  it('asks the worker for keys of the signed-in identity, labelled as this web device', async () => {
    worker.crypto.mockResolvedValue(prepared)
    await expect(prepareUpgrade('id-1', '  Laptop  ', 'correct horse battery')).resolves.toBe(prepared)
    expect(worker.crypto).toHaveBeenCalledWith('upgradeIdentity', {
      identityId: 'id-1',
      device: { device_name: 'Laptop', device_platform: 'web' },
      passphrase: 'correct horse battery',
      now: 1_765_000_000,
    })
  })
})

describe('commitUpgrade', () => {
  it('posts the signed request, then saves the new vault', async () => {
    const answer = { success: true, tier: 'self_sovereign', machine_id: 'm-1' }
    api.upgradeIdentity.mockResolvedValue(answer)
    await expect(commitUpgrade(call, prepared, { signedInAt: NOW - 10_000, now: NOW })).resolves.toBe(answer)
    expect(api.upgradeIdentity).toHaveBeenCalledWith(call, prepared.request)
    expect(storage.saveVault).toHaveBeenCalledWith(prepared.vault)
  })

  it('keeps the browser unchanged when the server refuses', async () => {
    api.upgradeIdentity.mockRejectedValue(new ApiError(400, 'INVALID_SIGNATURE', 'The signature was not accepted.'))
    await expect(commitUpgrade(call, prepared, { signedInAt: NOW, now: NOW })).rejects.toThrow()
    expect(storage.saveVault).not.toHaveBeenCalled()
  })

  it('refuses locally once the sign-in is too old', async () => {
    const stale = commitUpgrade(call, prepared, { signedInAt: NOW - 290_000, now: NOW })
    await expect(stale).rejects.toMatchObject({ code: 'REAUTH_REQUIRED', message: REAUTH_MESSAGE })
    expect(api.upgradeIdentity).not.toHaveBeenCalled()
    expect(storage.saveVault).not.toHaveBeenCalled()
  })
})

describe('upgradeFailure', () => {
  const failure = (status: number, code: string, message = 'server text') =>
    upgradeFailure(new ApiError(status, code, message))

  it('sends the user back to sign in for REAUTH_REQUIRED and UNAUTHORIZED', () => {
    expect(failure(401, 'REAUTH_REQUIRED')).toEqual({
      message: REAUTH_MESSAGE,
      code: 'REAUTH_REQUIRED',
      next: 'signin',
    })
    expect(failure(401, 'UNAUTHORIZED').next).toBe('signin')
  })

  it('stops for states the user cannot fix here', () => {
    expect(failure(403, 'EMAIL_NOT_VERIFIED', 'Verify your email address first')).toEqual({
      message: 'Verify your email address first',
      code: 'EMAIL_NOT_VERIFIED',
      next: 'stop',
    })
    expect(failure(403, 'FORBIDDEN').message).toMatch(/Only an active account can be upgraded/)
    expect(failure(409, 'ALREADY_SELF_SOVEREIGN').message).toBe(
      'Your account already uses self-custody keys. Nothing was changed.',
    )
  })

  it('restarts with new keys for refused requests', () => {
    expect(failure(400, 'INVALID_SIGNATURE')).toMatchObject({ next: 'restart' })
    expect(failure(409, 'CONFLICT').message).toMatch(/already in use\. Nothing was changed/)
    const invalid = failure(400, 'INVALID_REQUEST', 'the machine needs the AUTHENTICATE capability')
    expect(invalid.next).toBe('restart')
    expect(invalid.message).toContain('the machine needs the AUTHENTICATE capability')
  })

  it('offers a retry for network and server errors', () => {
    expect(failure(0, 'NETWORK', 'Could not reach the server.')).toEqual({
      message: 'Could not reach the server.',
      code: 'NETWORK',
      next: 'retry',
    })
    expect(upgradeFailure(new Error('boom')).next).toBe('retry')
  })
})
