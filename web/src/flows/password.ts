/**
 * Password reset, change-password and email verification flows.
 *
 * Passwords stay in the crypto worker's OPAQUE state: only OPAQUE messages
 * reach the server. Both reset and change end every session of the
 * identity on the server.
 */
import {
  changePasswordFinish,
  changePasswordInit,
  passwordResetFinish,
  passwordResetInit,
  verifyEmail,
} from '@/api/emailAccount'
import type { LoginResponse } from '@/api/types'
import type { Authed } from '@/api/zid'
import { crypto } from '@/crypto/zid'
import { signInWithEmail } from './account'

export const WRONG_CURRENT_PASSWORD = 'Your current password is not correct.'

/** Set a new password with the token of an emailed reset link. */
export async function resetPassword(token: string, password: string): Promise<void> {
  const { handle, request } = await crypto('opaqueRegisterStart', { password })
  try {
    const { registration_response } = await passwordResetInit(token, request)
    const upload = await crypto('opaqueRegisterFinish', { handle, password, response: registration_response })
    await passwordResetFinish(token, upload)
  } finally {
    void crypto('opaqueDiscard', { handle })
  }
}

/**
 * Change the password of `email` on the signed-in account: an OPAQUE login
 * with `current` proves the caller knows it, and an OPAQUE registration of
 * `next` replaces it, in one round trip pair.
 */
export async function changePassword(call: Authed, email: string, current: string, next: string): Promise<void> {
  const login = await crypto('opaqueLoginStart', { password: current })
  const handles = [login.handle]
  try {
    const registration = await crypto('opaqueRegisterStart', { password: next })
    handles.push(registration.handle)
    const init = await changePasswordInit(call, {
      email: email.trim(),
      credential_request: login.request,
      registration_request: registration.request,
    })
    let finalization: string
    try {
      finalization = await crypto('opaqueLoginFinish', {
        handle: login.handle,
        password: current,
        response: init.credential_response,
      })
    } catch {
      // OPAQUE fails here exactly when the current password is wrong.
      throw new Error(WRONG_CURRENT_PASSWORD)
    }
    const upload = await crypto('opaqueRegisterFinish', {
      handle: registration.handle,
      password: next,
      response: init.registration_response,
    })
    await changePasswordFinish(call, {
      login_state_id: init.login_state_id,
      credential_finalization: finalization,
      registration_upload: upload,
    })
  } finally {
    for (const handle of handles) void crypto('opaqueDiscard', { handle })
  }
}

/**
 * Change the password, then sign in again with the new one: the change
 * ended every session of the account, this one included. Resolves to the
 * new login, or null when the change succeeded but signing in did not.
 */
export async function changePasswordAndSignIn(
  call: Authed,
  email: string,
  current: string,
  next: string,
): Promise<LoginResponse | null> {
  await changePassword(call, email, current, next)
  return signInWithEmail(email, next).catch(() => null)
}

const verifications = new Map<string, Promise<{ email: string }>>()

/**
 * Open a verification link once per page load. Links are single-use, so a
 * second request for the same token (React StrictMode runs effects twice)
 * shares the first one's answer instead of failing.
 */
export function verifyEmailOnce(token: string): Promise<{ email: string }> {
  let pending = verifications.get(token)
  if (!pending) {
    pending = verifyEmail(token)
    verifications.set(token, pending)
    // A failed attempt may be retried (e.g. after a network error).
    pending.catch(() => verifications.delete(token))
  }
  return pending
}
