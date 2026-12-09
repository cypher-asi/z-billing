/** Read the claims of a JWT for display. Does not verify the signature. */
export function decodeJwtClaims(token: string): Record<string, unknown> | null {
  const payload = token.split('.')[1]
  if (!payload) return null
  try {
    const base64 = payload.replace(/-/g, '+').replace(/_/g, '/')
    const padded = base64 + '='.repeat((4 - (base64.length % 4)) % 4)
    const bytes = Uint8Array.from(atob(padded), (c) => c.charCodeAt(0))
    const claims: unknown = JSON.parse(new TextDecoder().decode(bytes))
    return claims && typeof claims === 'object' ? (claims as Record<string, unknown>) : null
  } catch {
    return null
  }
}

/** The `sub` claim (the identity ID) of an access token. */
export function tokenSubject(token: string): string | null {
  const sub = decodeJwtClaims(token)?.sub
  return typeof sub === 'string' ? sub : null
}

/** The `namespace_id` claim (the session's namespace) of an access token. */
export function tokenNamespace(token: string): string | null {
  const ns = decodeJwtClaims(token)?.namespace_id
  return typeof ns === 'string' ? ns : null
}
