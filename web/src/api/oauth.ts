/**
 * zid-server OAuth endpoints (authorization code with PKCE).
 *
 * The server issues `state` and the PKCE `code_verifier`; the browser keeps
 * both (sessionStorage, see lib/oauthState.ts) and sends them back with the
 * provider's code. The server consumes the state once.
 */
import { request } from './client'
import type { LoginResponse, OAuthStart } from './types'
import type { Authed } from './zid'

/** Provider slugs as used in API paths and callback URLs. */
export type OAuthProvider = 'google' | 'x' | 'epic'

export const OAUTH_PROVIDERS: readonly OAuthProvider[] = ['google', 'x', 'epic']

export function isOAuthProvider(value: string | undefined): value is OAuthProvider {
  return value !== undefined && (OAUTH_PROVIDERS as readonly string[]).includes(value)
}

/**
 * The providers named in a `GET /v1/auth/oauth/providers` answer, in the
 * app's order. Names this app does not know, and malformed answers, yield
 * nothing rather than a button that cannot work.
 */
export function configuredProviders(answer: unknown): OAuthProvider[] {
  if (typeof answer !== 'object' || answer === null || !('providers' in answer)) return []
  const { providers } = answer
  if (!Array.isArray(providers)) return []
  return OAUTH_PROVIDERS.filter((provider) => providers.includes(provider))
}

/** Providers the server has a client for (names only, no session needed). */
export const listOAuthProviders = async (): Promise<OAuthProvider[]> =>
  configuredProviders(await request<unknown>('/v1/auth/oauth/providers'))

interface OAuthCallbackBody {
  code: string
  state: string
  code_verifier: string
}

const enc = encodeURIComponent

export const startOAuthSignIn = (provider: OAuthProvider) => request<OAuthStart>(`/v1/auth/oauth/${enc(provider)}`)

export const finishOAuthSignIn = (provider: OAuthProvider, body: OAuthCallbackBody) =>
  request<LoginResponse>(`/v1/auth/oauth/${enc(provider)}/callback`, { method: 'POST', body })

export const startOAuthLink = (call: Authed, provider: OAuthProvider) =>
  call<OAuthStart>(`/v1/credentials/oauth/${enc(provider)}`, { method: 'POST' })

export const finishOAuthLink = (call: Authed, provider: OAuthProvider, body: OAuthCallbackBody) =>
  call<{ message: string }>(`/v1/credentials/oauth/${enc(provider)}/callback`, { method: 'POST', body })
