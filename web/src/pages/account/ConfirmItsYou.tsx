import { useLocation, useNavigate } from 'react-router-dom'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { reauthSignInState } from '@/lib/reauth'

/** Asks the user to sign in again before adding a sign-in method. */
export function ConfirmItsYou() {
  const navigate = useNavigate()
  const { pathname } = useLocation()
  return (
    <div className="stack">
      <Alert kind="info">
        For your security, confirm it is you: sign in again, then add an email address, wallet or account within 5
        minutes.
      </Alert>
      <div className="row">
        <Button onClick={() => navigate('/signin', { state: reauthSignInState(pathname) })}>Sign in again</Button>
      </div>
    </div>
  )
}
