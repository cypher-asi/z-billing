import { useContext } from 'react'
import { SessionContext, type SessionApi } from './SessionContext'

/** The session API; must be used inside SessionProvider. */
export function useSession(): SessionApi {
  const api = useContext(SessionContext)
  if (!api) throw new Error('useSession must be used inside SessionProvider')
  return api
}
