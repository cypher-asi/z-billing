/**
 * OAuth sign-in and account linking (Google, X, Epic Games).
 *
 * 1. Ask the server to start a flow; it returns the provider's authorization
 *    URL, `state` and the PKCE verifier.
 * 2. Keep state and verifier in this tab's sessionStorage, then leave for the
 *    provider.
 * 3. The provider redirects to /oauth/<provider>/callback; the callback page
 *    checks `state` and sends code, state and verifier to the server.
 */
import { ApiError } from '@/api/client'
import {
  finishOAuthLink,
  finishOAuthSignIn,
  startOAuthLink,
  startOAuthSignIn,
  type OAuthProvider,
} from '@/api/oauth'
import type { LoginResponse } from '@/api/types'
import type { Authed } from '@/api/zid'
import { providerName } from '@/lib/format'
import { safeAuthorizationUrl, savePendingOAuth, type PendingOAuth } from '@/lib/oauthState'

export type OAuthStart = { purpose: 'signin'; returnTo: string } | { purpose: 'link'; call: Authed }

/** Start a flow and navigate to the provider; resolves only on failure. */
export async function beginOAuth(provider: OAuthProvider, start: OAuthStart): Promise<void> {
  const answer = start.purpose === 'link' ? await startOAuthLink(start.call, provider) : await startOAuthSignIn(provider)
  const url = safeAuthorizationUrl(answer.authorization_url)
  savePendingOAuth(sessionStorage, {
    provider,
    purpose: start.purpose,
    state: answer.state,
    codeVerifier: answer.code_verifier,
    createdAt: Date.now(),
    returnTo: start.purpose === 'signin' && isAppPath(start.returnTo) ? start.returnTo : '/account',
  })
  window.location.assign(url)
}

/** Whether `path` is a path of this app (not another origin such as `//host`). */
function isAppPath(path: string): boolean {
  return path.startsWith('/') && !path.startsWith('//') && !path.startsWith('/\\')
}

/** Whether the server refused because the provider has no client configured. */
export function isProviderUnavailable(error: unknown): boolean {
  return error instanceof ApiError && error.status === 400 && /not configured/i.test(error.message)
}

export function unavailableMessage(provider: OAuthProvider, purpose: 'signin' | 'link'): string {
  const name = providerName(provider)
  return purpose === 'link'
    ? `Linking your ${name} account isn't available yet.`
    : `Signing in with ${name} isn't available yet. Please use another way to sign in.`
}

export function completeOAuthSignIn(pending: PendingOAuth, code: string): Promise<LoginResponse> {
  return finishOAuthSignIn(pending.provider, { code, state: pending.state, code_verifier: pending.codeVerifier })
}

export async function completeOAuthLink(call: Authed, pending: PendingOAuth, code: string): Promise<void> {
  try {
    await finishOAuthLink(call, pending.provider, { code, state: pending.state, code_verifier: pending.codeVerifier })
  } catch (error) {
    if (error instanceof ApiError && error.status === 409) {
      throw new Error(`That ${providerName(pending.provider)} account is already linked to another zid account.`)
    }
    throw error
  }
}
