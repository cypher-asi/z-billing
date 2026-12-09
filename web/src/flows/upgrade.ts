/**
 * Upgrade of a managed account to self-custody (POST /v1/identity/upgrade).
 *
 * 1. The user signs in again: the server refuses the upgrade unless the
 *    session's sign-in is at most `reauth_max_age_seconds` old (a token
 *    refresh does not count).
 * 2. `prepareUpgrade` makes the new Neural Key, identity key and this
 *    browser's machine key in the worker; every signature in the request is
 *    made with the new key. Nothing is sent or stored yet.
 * 3. The user saves the three recovery phrases.
 * 4. `commitUpgrade` sends the request and, only once the server accepted
 *    it, saves the encrypted vault in this browser, so the new device can
 *    sign in.
 */
import { ApiError, errorCode, errorMessage } from '@/api/client'
import type { UpgradeResponse } from '@/api/types'
import { upgradeIdentity, type Authed } from '@/api/zid'
import type { CreatedIdentity } from '@/crypto/types'
import { crypto, nowSeconds } from '@/crypto/zid'
import { saveVault } from '@/session/storage'
import { deviceLabel } from './account'

/** The server's limit when the tier status does not say. */
export const DEFAULT_REAUTH_MAX_AGE_SECONDS = 300
/** Kept in reserve so a request sent at the last moment is not refused. */
export const REAUTH_SAFETY_MS = 20_000
/** Sign-in times this far ahead of the local clock are not trusted. */
const MAX_FUTURE_MS = 30_000

export type ReauthStatus = { fresh: true; remainingMs: number } | { fresh: false }

/** Whether a sign-in at `signedInAt` (ms) still authorizes the upgrade at `now`. */
export function reauthStatus(
  signedInAt: number | undefined,
  now: number,
  maxAgeSeconds: number = DEFAULT_REAUTH_MAX_AGE_SECONDS,
): ReauthStatus {
  if (signedInAt === undefined || signedInAt > now + MAX_FUTURE_MS) return { fresh: false }
  const remainingMs = signedInAt + maxAgeSeconds * 1000 - REAUTH_SAFETY_MS - now
  return remainingMs > 0 ? { fresh: true, remainingMs } : { fresh: false }
}

export const REAUTH_MESSAGE =
  'For your security, the upgrade needs a sign-in from the last 5 minutes. Sign in again to continue; you will get new recovery phrases.'

/** Generate the new keys and the signed request; nothing is sent or stored. */
export function prepareUpgrade(identityId: string, deviceName: string, passphrase: string): Promise<CreatedIdentity> {
  return crypto('upgradeIdentity', { identityId, device: deviceLabel(deviceName), passphrase, now: nowSeconds() })
}

export interface Freshness {
  signedInAt: number | undefined
  maxAgeSeconds?: number
  now?: number
}

/**
 * Send the upgrade; on success keep the new device's vault in this browser.
 * Refuses locally (as REAUTH_REQUIRED) when the sign-in is already too old.
 */
export async function commitUpgrade(
  call: Authed,
  prepared: CreatedIdentity,
  freshness: Freshness,
): Promise<UpgradeResponse> {
  const status = reauthStatus(freshness.signedInAt, freshness.now ?? Date.now(), freshness.maxAgeSeconds)
  if (!status.fresh) throw new ApiError(401, 'REAUTH_REQUIRED', REAUTH_MESSAGE)
  const upgraded = await upgradeIdentity(call, prepared.request)
  saveVault(prepared.vault)
  return upgraded
}

/** What the user can do after a failed upgrade. */
export type UpgradeNext = 'signin' | 'restart' | 'retry' | 'stop'

export interface UpgradeFailure {
  message: string
  code: string | null
  next: UpgradeNext
}

const UNCHANGED = 'Nothing was changed. Start again to generate new keys.'

const FAILURES: Record<string, { message?: string; next: UpgradeNext }> = {
  REAUTH_REQUIRED: { message: REAUTH_MESSAGE, next: 'signin' },
  UNAUTHORIZED: { message: 'Your session has ended. Please sign in again.', next: 'signin' },
  EMAIL_NOT_VERIFIED: { next: 'stop' },
  FORBIDDEN: {
    message: 'Only an active account can be upgraded, and this one is not active. Nothing was changed.',
    next: 'stop',
  },
  ALREADY_SELF_SOVEREIGN: {
    message: 'Your account already uses self-custody keys. Nothing was changed.',
    next: 'stop',
  },
  INVALID_SIGNATURE: {
    message: `The server did not accept the signatures of your new keys. ${UNCHANGED}`,
    next: 'restart',
  },
  CONFLICT: { message: `The new device's ID is already in use. ${UNCHANGED}`, next: 'restart' },
}

/** A user-facing explanation of a failed upgrade and the way forward. */
export function upgradeFailure(error: unknown): UpgradeFailure {
  const code = errorCode(error)
  if (code === 'INVALID_REQUEST') {
    return {
      message: `The upgrade request was not accepted (${errorMessage(error)}). ${UNCHANGED}`,
      code,
      next: 'restart',
    }
  }
  const known = code ? FAILURES[code] : undefined
  if (known) return { message: known.message ?? errorMessage(error), code, next: known.next }
  return { message: errorMessage(error), code, next: 'retry' }
}
