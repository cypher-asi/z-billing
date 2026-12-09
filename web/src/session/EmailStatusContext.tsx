/**
 * Whether the signed-in identity's email address is verified.
 *
 * Loaded once per signed-in identity from GET /v1/auth/email/status (404:
 * the identity has no email). While the address is unverified it is loaded
 * again whenever the window regains focus, because the emailed link is
 * usually opened in another tab. A failed load shows nothing rather than a
 * wrong banner.
 */
import { createContext, useCallback, useEffect, useMemo, useState, type ReactNode } from 'react'
import { ApiError } from '@/api/client'
import { getEmailStatus } from '@/api/emailAccount'
import { tokenSubject } from '@/lib/jwt'
import { useSession } from './useSession'

export type EmailState =
  | { status: 'unknown' }
  | { status: 'none' }
  | { status: 'known'; email: string; verified: boolean }

export interface EmailStatusApi {
  state: EmailState
  /** Load the status again (after a verification or a 403 EMAIL_NOT_VERIFIED). */
  reload: () => void
}

export const EmailStatusContext = createContext<EmailStatusApi | null>(null)

const UNKNOWN: EmailState = { status: 'unknown' }

export function EmailStatusProvider({ children }: { children: ReactNode }) {
  const { session, call } = useSession()
  const identityId = session ? tokenSubject(session.accessToken) : null
  const [loaded, setLoaded] = useState<{ identityId: string; state: EmailState } | null>(null)
  const [version, setVersion] = useState(0)
  const reload = useCallback(() => setVersion((v) => v + 1), [])

  useEffect(() => {
    if (!identityId) return
    let active = true
    getEmailStatus(call).then(
      (s) => active && setLoaded({ identityId, state: { status: 'known', email: s.email, verified: s.email_verified } }),
      (error: unknown) => {
        const none = error instanceof ApiError && error.status === 404
        if (active) setLoaded({ identityId, state: none ? { status: 'none' } : UNKNOWN })
      },
    )
    return () => {
      active = false
    }
  }, [identityId, call, version])

  const state = loaded && loaded.identityId === identityId ? loaded.state : UNKNOWN
  const unverified = state.status === 'known' && !state.verified

  useEffect(() => {
    if (!unverified) return
    const onVisible = () => {
      if (document.visibilityState === 'visible') reload()
    }
    window.addEventListener('focus', reload)
    document.addEventListener('visibilitychange', onVisible)
    return () => {
      window.removeEventListener('focus', reload)
      document.removeEventListener('visibilitychange', onVisible)
    }
  }, [unverified, reload])

  const value = useMemo<EmailStatusApi>(() => ({ state, reload }), [state, reload])
  return <EmailStatusContext.Provider value={value}>{children}</EmailStatusContext.Provider>
}
