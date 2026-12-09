/**
 * Session state for the whole app: who is signed in, and an authenticated
 * requester that refreshes the access token when it is about to expire or
 * the server rejects it.
 */
import { createContext, useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { ApiError, request, type RequestOptions } from '@/api/client'
import type { LoginResponse } from '@/api/types'
import { refreshSession, revokeAllSessions, revokeSession, type Authed } from '@/api/zid'
import {
  loadSession,
  saveSession,
  SESSION_STORAGE_KEY,
  sessionFromLogin,
  type Session,
  type SignInMethod,
} from './storage'

const REFRESH_MARGIN_MS = 60_000

export interface SessionApi {
  session: Session | null
  signIn: (login: LoginResponse, method: SignInMethod) => void
  /** Revoke this session on the server (best effort) and forget it. */
  signOut: () => Promise<void>
  /** Revoke every session of the account, then forget this one. */
  signOutEverywhere: () => Promise<void>
  call: Authed
}

export const SessionContext = createContext<SessionApi | null>(null)

export function SessionProvider({ children }: { children: ReactNode }) {
  const [session, setSession] = useState<Session | null>(() => loadSession())
  const sessionRef = useRef(session)
  const refreshing = useRef<Promise<Session> | null>(null)

  const update = useCallback((next: Session | null) => {
    sessionRef.current = next
    saveSession(next)
    setSession(next)
  }, [])

  // Keep tabs in step: signing in or out in one tab applies to all.
  useEffect(() => {
    const onStorage = (event: StorageEvent) => {
      if (event.key !== SESSION_STORAGE_KEY) return
      const next = loadSession()
      sessionRef.current = next
      setSession(next)
    }
    window.addEventListener('storage', onStorage)
    return () => window.removeEventListener('storage', onStorage)
  }, [])

  const refresh = useCallback(
    (current: Session): Promise<Session> => {
      refreshing.current ??= refreshSession({
        refresh_token: current.refreshToken,
        session_id: current.sessionId,
        machine_id: current.machineId,
      })
        .then((r) => {
          const next: Session = {
            ...current,
            accessToken: r.access_token,
            refreshToken: r.refresh_token,
            expiresAt: Date.parse(r.expires_at) || Date.now() + 10 * 60_000,
          }
          update(next)
          return next
        })
        .catch(() => {
          update(null)
          throw new ApiError(401, 'UNAUTHORIZED', 'Your session has ended. Please sign in again.')
        })
        .finally(() => {
          refreshing.current = null
        })
      return refreshing.current
    },
    [update],
  )

  const call = useCallback(
    async <T,>(path: string, options: Omit<RequestOptions, 'token'> = {}): Promise<T> => {
      let current = sessionRef.current
      if (!current) throw new ApiError(401, 'UNAUTHORIZED', 'Please sign in first.')
      if (current.expiresAt - Date.now() < REFRESH_MARGIN_MS) current = await refresh(current)
      try {
        return await request<T>(path, { ...options, token: current.accessToken })
      } catch (error) {
        if (!(error instanceof ApiError) || error.status !== 401) throw error
        const renewed = await refresh(current)
        try {
          return await request<T>(path, { ...options, token: renewed.accessToken })
        } catch (retryError) {
          // Rejected even with fresh tokens (e.g. this device was removed):
          // the session is over.
          if (retryError instanceof ApiError && retryError.status === 401) update(null)
          throw retryError
        }
      }
    },
    [refresh, update],
  ) as Authed

  const signIn = useCallback(
    (login: LoginResponse, method: SignInMethod) => update(sessionFromLogin(login, method)),
    [update],
  )

  const signOut = useCallback(async () => {
    const current = sessionRef.current
    try {
      if (current) await revokeSession(call, current.sessionId)
    } catch {
      // Ending the session locally is what the user asked for; a failed
      // revoke leaves a token that still expires on its own.
    } finally {
      update(null)
    }
  }, [call, update])

  const signOutEverywhere = useCallback(async () => {
    await revokeAllSessions(call)
    update(null)
  }, [call, update])

  const value = useMemo<SessionApi>(
    () => ({ session, signIn, signOut, signOutEverywhere, call }),
    [session, signIn, signOut, signOutEverywhere, call],
  )
  return <SessionContext.Provider value={value}>{children}</SessionContext.Provider>
}
