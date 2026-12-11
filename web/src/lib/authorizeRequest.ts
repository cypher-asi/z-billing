/**
 * The authorize request of a registered app (zpay's operator console) on
 * `/oauth/authorize`, and the checks the page makes before leaving zauth.
 *
 * The server decides whether the client and its redirect URI are
 * registered (exact match). The page adds one more guard: it only ever
 * navigates to a URL that starts with the request's own `redirect_uri`
 * followed by its query, so a bug elsewhere can never send the user to an
 * address the request did not name.
 */

/** The parameters of an authorize request (RFC 6749 4.1.1, RFC 7636 4.3). */
export const AUTHORIZE_PARAM_NAMES = [
  'response_type',
  'client_id',
  'redirect_uri',
  'state',
  'code_challenge',
  'code_challenge_method',
] as const

export type AuthorizeParamName = (typeof AUTHORIZE_PARAM_NAMES)[number]
export type AuthorizeRequest = Partial<Record<AuthorizeParamName, string>>

/**
 * The authorize parameters in a query string, or null when one of them is
 * repeated (such a request is invalid and is never approved).
 */
export function authorizeRequest(search: string): AuthorizeRequest | null {
  const query = new URLSearchParams(search)
  const request: AuthorizeRequest = {}
  for (const name of AUTHORIZE_PARAM_NAMES) {
    const values = query.getAll(name)
    if (values.length > 1) return null
    if (values[0] !== undefined) request[name] = values[0]
  }
  return request
}

/**
 * Whether `target` is the request's `redirect_uri` with a query added:
 * exactly that URI, then `?` (or `&` when it already has a query).
 */
export function isRedirectFor(target: string, request: AuthorizeRequest): boolean {
  const base = request.redirect_uri
  if (!base || base.includes('#') || !target.startsWith(base)) return false
  const expected = base.includes('?') ? '&' : '?'
  return target.charAt(base.length) === expected
}

/** The in-app path to come back to after signing in: this page as it is. */
export function returnPath(pathname: string, search: string): string {
  return `${pathname}${search}`
}
