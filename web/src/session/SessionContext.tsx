/**
 * Session state for the whole app: who is signed in, and an authenticated
 * requester that refreshes the access token when it is about to expire or
 * the server rejects it.
 */
import {
  createContext,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type MutableRefObject,
  type ReactNode,
} from 'react'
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
const REAUTH_REQUIRED = 'REAUTH_REQUIRED'
const SESSION_ENDED = 'Your session has ended. Please sign in again.'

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

type Update = (next: Session | null) => void

/** The stored session, kept in step across tabs. */
function useStoredSession() {
  const [session, setSession] = useState<Session | null>(() => loadSession())
  const sessionRef = useRef(session)

  const update = useCallback<Update>((next) => {
    sessionRef.current = next
    saveSession(next)
    setSession(next)
  }, [])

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

  return { session, sessionRef, update }
}

/** Single-flight token refresh; a failed refresh ends the session. */
function useRefresh(update: Update) {
  const inFlight = useRef<Promise<Session> | null>(null)
  return useCallback(
    (current: Session): Promise<Session> => {
      const body = { refresh_token: current.refreshToken, session_id: current.sessionId, machine_id: current.machineId }
      inFlight.current ??= refreshSession(body)
        .then((r) => {
          const expiresAt = Date.parse(r.expires_at) || Date.now() + 10 * 60_000
          const next: Session = { ...current, accessToken: r.access_token, refreshToken: r.refresh_token, expiresAt }
          update(next)
          return next
        })
        .catch(() => {
          update(null)
          throw new ApiError(401, 'UNAUTHORIZED', SESSION_ENDED)
        })
        .finally(() => {
          inFlight.current = null
        })
      return inFlight.current
    },
    [update],
  )
}

/** Requests with the access token, refreshed when needed. */
function useAuthedCall(
  sessionRef: MutableRefObject<Session | null>,
  refresh: (current: Session) => Promise<Session>,
  update: Update,
): Authed {
  return useCallback(
    async <T,>(path: string, options: Omit<RequestOptions, 'token'> = {}): Promise<T> => {
      let current = sessionRef.current
      if (!current) throw new ApiError(401, 'UNAUTHORIZED', 'Please sign in first.')
      if (current.expiresAt - Date.now() < REFRESH_MARGIN_MS) current = await refresh(current)
      try {
        return await request<T>(path, { ...options, token: current.accessToken })
      } catch (error) {
        // REAUTH_REQUIRED: the session is fine but too old for this action.
        if (!(error instanceof ApiError) || error.status !== 401 || error.code === REAUTH_REQUIRED) throw error
      }
      const renewed = await refresh(current)
      try {
        return await request<T>(path, { ...options, token: renewed.accessToken })
      } catch (error) {
        // Rejected even with fresh tokens (e.g. this device was removed).
        if (error instanceof ApiError && error.status === 401) update(null)
        throw error
      }
    },
    [sessionRef, refresh, update],
  ) as Authed
}

export function SessionProvider({ children }: { children: ReactNode }) {
  const { session, sessionRef, update } = useStoredSession()
  const refresh = useRefresh(update)
  const call = useAuthedCall(sessionRef, refresh, update)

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
  }, [sessionRef, call, update])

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
