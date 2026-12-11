/**
 * zauth's authorization server endpoints, as the `/oauth/authorize` page
 * uses them. Their errors are RFC 6749 shaped (`{error,
 * error_description}`), not the app's usual `{error: {code, message}}`, so
 * the check reads the body itself.
 */
import { ApiError } from './client'
import type { Authed } from './zid'
import type { AuthorizeRequest } from '@/lib/authorizeRequest'

const TIMEOUT_MS = 20_000

export type AuthorizeCheck =
  | { kind: 'valid'; clientName: string; denyUrl: string }
  /** `errorUrl` only when the client and its exact redirect URI are registered. */
  | { kind: 'invalid'; description: string; errorUrl: string | null }

interface CheckBody {
  client_name?: unknown
  deny_url?: unknown
  error_description?: unknown
  error_url?: unknown
}

/** Ask the server whether this authorize request may go on. */
export async function checkAuthorize(search: string): Promise<AuthorizeCheck> {
  const controller = new AbortController()
  const timer = setTimeout(() => controller.abort(), TIMEOUT_MS)
  let res: Response
  try {
    res = await fetch(`/v1/oauth/authorize/check${search}`, {
      headers: { Accept: 'application/json' },
      signal: controller.signal,
      credentials: 'same-origin',
    })
  } catch {
    throw new ApiError(0, 'NETWORK', 'Could not reach the server. Check your connection and try again.')
  } finally {
    clearTimeout(timer)
  }
  let body: CheckBody = {}
  try {
    body = (await res.json()) as CheckBody
  } catch {
    // Not JSON (e.g. a proxy page); handled by the status below.
  }
  return checkFromResponse(res.status, body)
}

/** The page's view of a check answer. */
export function checkFromResponse(status: number, body: CheckBody): AuthorizeCheck {
  const text = (value: unknown) => (typeof value === 'string' && value ? value : null)
  if (status === 200) {
    const clientName = text(body.client_name)
    const denyUrl = text(body.deny_url)
    if (clientName && denyUrl) return { kind: 'valid', clientName, denyUrl }
  }
  if (status === 400) {
    return {
      kind: 'invalid',
      description: text(body.error_description) ?? 'This sign-in request is not valid.',
      errorUrl: text(body.error_url),
    }
  }
  throw new ApiError(status, `HTTP_${status}`, 'Something went wrong on our side. Please try again.')
}

/** Approve the request with this session; resolves to the redirect URL. */
export async function approveAuthorize(call: Authed, request: AuthorizeRequest): Promise<string> {
  const body = await call<{ redirect_to?: unknown }>('/v1/oauth/authorize', { method: 'POST', body: request })
  if (typeof body.redirect_to !== 'string') {
    throw new ApiError(500, 'BAD_RESPONSE', 'Something went wrong. Please try again.')
  }
  return body.redirect_to
}
