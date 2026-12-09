/**
 * The OAuth flow in progress in this tab, kept only in sessionStorage.
 *
 * Invariants:
 * - `state` and the PKCE `codeVerifier` never leave this tab's
 *   sessionStorage (not localStorage, not the URL, not logs).
 * - An entry is taken (read and removed) by the callback, so it is used at
 *   most once.
 * - The callback is refused before any request when the provider, the
 *   `state` or the age (the server's 10-minute state lifetime) do not match.
 */
import type { OAuthProvider } from '@/api/oauth'
import { providerName } from './format'

const KEY = 'zid.oauth'
/** The server forgets a state after 10 minutes. */
export const OAUTH_MAX_AGE_MS = 10 * 60_000

export type OAuthPurpose = 'signin' | 'link'

export interface PendingOAuth {
  provider: OAuthProvider
  purpose: OAuthPurpose
  state: string
  codeVerifier: string
  /** ms since epoch */
  createdAt: number
  /** Where to go after signing in. */
  returnTo: string
}

type KeyValueStore = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>

export function savePendingOAuth(store: KeyValueStore, pending: PendingOAuth): void {
  store.setItem(KEY, JSON.stringify(pending))
}

function isPending(value: unknown): value is PendingOAuth {
  const p = value as Partial<PendingOAuth> | null
  return Boolean(
    p &&
      typeof p.provider === 'string' &&
      (p.purpose === 'signin' || p.purpose === 'link') &&
      typeof p.state === 'string' &&
      typeof p.codeVerifier === 'string' &&
      typeof p.createdAt === 'number' &&
      typeof p.returnTo === 'string',
  )
}

/** Read and remove the pending flow; null when there is none or it is unreadable. */
export function takePendingOAuth(store: KeyValueStore): PendingOAuth | null {
  const raw = store.getItem(KEY)
  store.removeItem(KEY)
  if (!raw) return null
  try {
    const value: unknown = JSON.parse(raw)
    return isPending(value) ? value : null
  } catch {
    return null
  }
}

export type CallbackCheck = { ok: true; pending: PendingOAuth; code: string } | { ok: false; error: string }

const START_AGAIN = 'This sign-in can no longer be completed. Please start again.'
const MISMATCH = 'The response did not match the request this browser started, so it was stopped. Please start again.'

/** Check a provider redirect against the flow this tab started. */
export function checkOAuthCallback(
  provider: string | undefined,
  params: URLSearchParams,
  pending: PendingOAuth | null,
  now: number,
): CallbackCheck {
  const name = providerName(provider ?? '')
  const providerError = params.get('error')
  if (providerError) {
    return {
      ok: false,
      error:
        providerError === 'access_denied'
          ? `You cancelled at ${name}. Nothing was changed.`
          : `${name} did not complete the request (${providerError.slice(0, 64)}).`,
    }
  }
  if (!pending || pending.provider !== provider) return { ok: false, error: START_AGAIN }
  const state = params.get('state')
  if (!state || state !== pending.state) return { ok: false, error: MISMATCH }
  if (now - pending.createdAt > OAUTH_MAX_AGE_MS) return { ok: false, error: START_AGAIN }
  const code = params.get('code')
  if (!code) return { ok: false, error: `${name} did not return an authorization code. Please start again.` }
  return { ok: true, pending, code }
}

/** The provider's authorization URL, only if it is https. */
export function safeAuthorizationUrl(raw: string): string {
  let url: URL
  try {
    url = new URL(raw)
  } catch {
    throw new Error('The server returned an invalid sign-in address.')
  }
  if (url.protocol !== 'https:') throw new Error('The server returned an insecure sign-in address.')
  return url.toString()
}
