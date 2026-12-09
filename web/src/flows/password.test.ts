import { beforeEach, describe, expect, it, vi } from 'vitest'

const api = vi.hoisted(() => ({
  changePasswordInit: vi.fn(),
  changePasswordFinish: vi.fn(),
  passwordResetInit: vi.fn(),
  passwordResetFinish: vi.fn(),
  verifyEmail: vi.fn(),
}))
const worker = vi.hoisted(() => ({ crypto: vi.fn() }))
const account = vi.hoisted(() => ({ signInWithEmail: vi.fn() }))
const signUps = vi.hoisted(() => ({
  loadPendingSignUps: vi.fn(() => [] as { secret: string; email: string; expiresAt: number }[]),
  forgetPendingSignUps: vi.fn(),
  SIGN_UP_RESTART_REQUIRED: 'SIGN_UP_RESTART_REQUIRED',
}))

vi.mock('@/api/emailAccount', () => api)
vi.mock('@/crypto/zid', () => worker)
vi.mock('./account', () => account)
vi.mock('@/lib/pendingSignUp', () => signUps)

import { ApiError } from '@/api/client'
import type { Authed } from '@/api/zid'
import {
  changePassword,
  changePasswordAndSignIn,
  resetPassword,
  verifyEmailOnce,
  WRONG_CURRENT_PASSWORD,
} from './password'

const call = vi.fn() as unknown as Authed

/** A fake worker: OPAQUE starts hand out handles, finishes echo inputs. */
function fakeWorker(options: { loginFails?: boolean } = {}) {
  let handle = 0
  worker.crypto.mockImplementation(async (op: string, args: Record<string, unknown>) => {
    switch (op) {
      case 'opaqueLoginStart':
        return { handle: ++handle, request: `login-request(${String(args.password)})` }
      case 'opaqueRegisterStart':
        return { handle: ++handle, request: `registration-request(${String(args.password)})` }
      case 'opaqueLoginFinish':
        if (options.loginFails) throw new Error('Incorrect email or password')
        return `finalization(${String(args.response)})`
      case 'opaqueRegisterFinish':
        return `upload(${String(args.response)})`
      case 'opaqueDiscard':
        return null
      default:
        throw new Error(`unexpected op ${op}`)
    }
  })
}

function discarded(): unknown[] {
  return worker.crypto.mock.calls.filter(([op]) => op === 'opaqueDiscard').map(([, args]) => args)
}

beforeEach(() => {
  vi.resetAllMocks()
  signUps.loadPendingSignUps.mockReturnValue([])
})

describe('changePassword', () => {
  beforeEach(() => {
    api.changePasswordInit.mockResolvedValue({
      credential_response: 'cred-response',
      registration_response: 'reg-response',
      login_state_id: 'state-1',
    })
    api.changePasswordFinish.mockResolvedValue({ status: 'password_changed' })
  })

  it('proves the current password and registers the new one', async () => {
    fakeWorker()
    await changePassword(call, ' me@example.com ', 'old pass', 'new pass')
    expect(api.changePasswordInit).toHaveBeenCalledWith(call, {
      email: 'me@example.com',
      credential_request: 'login-request(old pass)',
      registration_request: 'registration-request(new pass)',
    })
    expect(api.changePasswordFinish).toHaveBeenCalledWith(call, {
      login_state_id: 'state-1',
      credential_finalization: 'finalization(cred-response)',
      registration_upload: 'upload(reg-response)',
    })
    expect(discarded()).toEqual([{ handle: 1 }, { handle: 2 }])
  })

  it('reports a wrong current password and sends nothing more', async () => {
    fakeWorker({ loginFails: true })
    await expect(changePassword(call, 'me@example.com', 'wrong', 'new pass')).rejects.toThrow(WRONG_CURRENT_PASSWORD)
    expect(api.changePasswordFinish).not.toHaveBeenCalled()
    expect(discarded()).toHaveLength(2)
  })
})

describe('changePasswordAndSignIn', () => {
  beforeEach(() => {
    fakeWorker()
    api.changePasswordInit.mockResolvedValue({
      credential_response: 'cred-response',
      registration_response: 'reg-response',
      login_state_id: 'state-1',
    })
    api.changePasswordFinish.mockResolvedValue({ status: 'password_changed' })
  })

  it('signs in again with the new password', async () => {
    account.signInWithEmail.mockResolvedValue({ access_token: 'new' })
    await expect(changePasswordAndSignIn(call, 'me@example.com', 'old', 'new pass')).resolves.toEqual({
      access_token: 'new',
    })
    expect(account.signInWithEmail).toHaveBeenCalledWith('me@example.com', 'new pass')
  })

  it('answers null when the change worked but signing in did not', async () => {
    account.signInWithEmail.mockRejectedValue(new Error('offline'))
    await expect(changePasswordAndSignIn(call, 'me@example.com', 'old', 'new pass')).resolves.toBeNull()
  })

  it('does not sign in when the change fails', async () => {
    api.changePasswordFinish.mockRejectedValue(new Error('refused'))
    await expect(changePasswordAndSignIn(call, 'me@example.com', 'old', 'new pass')).rejects.toThrow('refused')
    expect(account.signInWithEmail).not.toHaveBeenCalled()
  })
})

describe('resetPassword', () => {
  it('registers the new password with the token at both steps', async () => {
    fakeWorker()
    api.passwordResetInit.mockResolvedValue({ registration_response: 'reg-response' })
    api.passwordResetFinish.mockResolvedValue({ status: 'password_reset' })
    await resetPassword('tok', 'new pass')
    expect(api.passwordResetInit).toHaveBeenCalledWith('tok', 'registration-request(new pass)')
    expect(api.passwordResetFinish).toHaveBeenCalledWith('tok', 'upload(reg-response)')
    expect(discarded()).toEqual([{ handle: 1 }])
  })

  it('stops at an invalid token', async () => {
    fakeWorker()
    api.passwordResetInit.mockRejectedValue(new Error('This link is invalid'))
    await expect(resetPassword('bad', 'new pass')).rejects.toThrow('This link is invalid')
    expect(api.passwordResetFinish).not.toHaveBeenCalled()
    expect(discarded()).toHaveLength(1)
  })
})

describe('verifyEmailOnce', () => {
  it('sends one request per token', async () => {
    api.verifyEmail.mockResolvedValue({ status: 'verified', email: 'me@example.com' })
    const [first, second] = await Promise.all([verifyEmailOnce('t1'), verifyEmailOnce('t1')])
    expect(first).toEqual(second)
    await verifyEmailOnce('t2')
    expect(api.verifyEmail.mock.calls).toEqual([['t1'], ['t2']])
    expect(signUps.forgetPendingSignUps).not.toHaveBeenCalled()
  })

  it('allows another attempt after a failure', async () => {
    api.verifyEmail.mockRejectedValueOnce(new Error('offline'))
    await expect(verifyEmailOnce('t3')).rejects.toThrow('offline')
    api.verifyEmail.mockResolvedValue({ status: 'verified', email: 'me@example.com' })
    await expect(verifyEmailOnce('t3')).resolves.toMatchObject({ email: 'me@example.com' })
  })

  it("tries this browser's pending sign-up secrets newest first and forgets the address once verified", async () => {
    signUps.loadPendingSignUps.mockReturnValueOnce([
      { secret: 'newer', email: 'me@example.com', expiresAt: 1 },
      { secret: 'older', email: 'Me@Example.com', expiresAt: 1 },
    ])
    api.verifyEmail
      .mockRejectedValueOnce(new ApiError(400, 'SIGN_UP_RESTART_REQUIRED', 'elsewhere'))
      .mockResolvedValueOnce({ status: 'verified', email: 'me@example.com' })
    await verifyEmailOnce('t4')
    expect(api.verifyEmail.mock.calls).toEqual([
      ['t4', 'newer'],
      ['t4', 'older'],
    ])
    expect(signUps.forgetPendingSignUps).toHaveBeenCalledWith('me@example.com')
  })

  it('stops at the first other failure and keeps the sign-ups', async () => {
    signUps.loadPendingSignUps.mockReturnValueOnce([
      { secret: 'one', email: 'new@example.com', expiresAt: 1 },
      { secret: 'two', email: 'new@example.com', expiresAt: 1 },
    ])
    api.verifyEmail.mockRejectedValueOnce(new ApiError(400, 'INVALID_TOKEN', 'used'))
    await expect(verifyEmailOnce('t5')).rejects.toThrow('used')
    expect(api.verifyEmail).toHaveBeenCalledTimes(1)
    expect(signUps.forgetPendingSignUps).not.toHaveBeenCalled()
  })

  it('reports a restart when no kept secret fits', async () => {
    signUps.loadPendingSignUps.mockReturnValueOnce([{ secret: 'one', email: 'new@example.com', expiresAt: 1 }])
    api.verifyEmail.mockRejectedValueOnce(new ApiError(400, 'SIGN_UP_RESTART_REQUIRED', 'elsewhere'))
    await expect(verifyEmailOnce('t6')).rejects.toMatchObject({ code: 'SIGN_UP_RESTART_REQUIRED' })
  })
})
