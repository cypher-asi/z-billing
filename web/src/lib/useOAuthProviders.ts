import { useEffect, useState } from 'react'
import { listOAuthProviders, type OAuthProvider } from '@/api/oauth'

/** Known once loaded, so pages opened later render the buttons at once. */
let known: OAuthProvider[] | null = null
let pending: Promise<OAuthProvider[]> | null = null

/**
 * Load the configured providers once per page load. A failed call counts as
 * "none": hiding the buttons beats offering ones the server refuses. It is
 * not remembered, so the next page that needs them asks again.
 */
export function loadOAuthProviders(): Promise<OAuthProvider[]> {
  if (known) return Promise.resolve(known)
  pending ??= listOAuthProviders().then(
    (providers) => {
      known = providers
      return providers
    },
    () => {
      pending = null
      return []
    },
  )
  return pending
}

/** Configured OAuth providers; null while loading. */
export function useOAuthProviders(): OAuthProvider[] | null {
  const [providers, setProviders] = useState<OAuthProvider[] | null>(() => known)

  useEffect(() => {
    if (known) return
    let active = true
    void loadOAuthProviders().then((loaded) => active && setProviders(loaded))
    return () => {
      active = false
    }
  }, [])

  return providers
}
