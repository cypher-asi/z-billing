import { useEffect } from 'react'
import { useLocation, useNavigate } from 'react-router-dom'
import { REAUTH_REQUIRED, reauthSignInState } from '@/lib/reauth'
import { useEmailStatus } from '@/session/useEmailStatus'
import { Alert } from './Alert'
import { Button } from './Button'
import { ResendVerificationButton } from './ResendVerificationButton'

const NOT_VERIFIED = 'EMAIL_NOT_VERIFIED'

interface ActionErrorProps {
  error: string | null
  code: string | null
}

/**
 * The error of a user action. A 403 EMAIL_NOT_VERIFIED also offers a new
 * verification link and refreshes the email status, so the banner appears.
 * A 401 REAUTH_REQUIRED offers to sign in again and come back here.
 */
export function ActionError({ error, code }: ActionErrorProps) {
  const { state, reload } = useEmailStatus()
  const notVerified = code === NOT_VERIFIED

  useEffect(() => {
    if (notVerified) reload()
  }, [notVerified, reload])

  if (!error) return null
  return (
    <Alert kind="error">
      <div className="stack">
        <span>{error}</span>
        {notVerified && state.status === 'known' && !state.verified && <ResendVerificationButton email={state.email} />}
        {code === REAUTH_REQUIRED && <SignInAgainButton />}
      </div>
    </Alert>
  )
}

/** To the sign-in page for a new sign-in, then back to this page. */
function SignInAgainButton() {
  const navigate = useNavigate()
  const { pathname } = useLocation()
  return (
    <span className="row">
      <Button variant="secondary" onClick={() => navigate('/signin', { state: reauthSignInState(pathname) })}>
        Sign in again
      </Button>
    </span>
  )
}
