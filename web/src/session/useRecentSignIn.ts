import { useEffect, useState } from 'react'
import { reauthStatus } from '@/flows/upgrade'
import { useSession } from './useSession'

/**
 * Whether this session's sign-in is recent enough for actions the server
 * allows only within `maxAgeSeconds` of signing in (a token refresh does not
 * count). Re-renders once when it stops being recent.
 */
export function useRecentSignIn(maxAgeSeconds: number): boolean {
  const { session } = useSession()
  const signedInAt = session?.signedInAt
  const [checked, setChecked] = useState(() => ({ signedInAt, now: Date.now() }))
  // A new sign-in while mounted is checked against the time it arrived.
  if (checked.signedInAt !== signedInAt) setChecked({ signedInAt, now: Date.now() })
  const status = reauthStatus(signedInAt, checked.now, maxAgeSeconds)
  const remainingMs = status.fresh ? status.remainingMs : null

  useEffect(() => {
    if (remainingMs === null) return
    const timer = setTimeout(() => setChecked({ signedInAt, now: Date.now() }), remainingMs)
    return () => clearTimeout(timer)
  }, [signedInAt, remainingMs])

  return status.fresh
}
