/**
 * Tokens of emailed links (`/verify-email?token=…`, `/reset-password?token=…`).
 *
 * The token is a bearer secret: pages read it once, then drop it from the
 * address bar so it stays out of history and Referer headers.
 */

const TOKEN_PATTERN = /^[A-Za-z0-9_-]{16,256}$/

/** The link token in a query string, or null when missing or malformed. */
export function linkToken(search: string): string | null {
  const token = new URLSearchParams(search).get('token')?.trim() ?? ''
  return TOKEN_PATTERN.test(token) ? token : null
}

/** Remove the query string (and its token) from the address bar. */
export function forgetLinkToken(): void {
  window.history.replaceState(null, '', window.location.pathname)
}
