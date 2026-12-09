import { useEffect, useState } from 'react'
import { errorCode, errorMessage } from '@/api/client'
import { resendVerification } from '@/api/emailAccount'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { ButtonLink } from '@/components/ButtonLink'
import { EmailLinkForm } from '@/components/EmailLinkForm'
import { AuthLayout } from '@/components/AuthLayout'
import { Loading } from '@/components/Loading'
import { PageTitle } from '@/components/PageTitle'
import { verifyEmailOnce } from '@/flows/password'
import { forgetLinkToken, linkToken } from '@/lib/linkToken'
import { SIGN_UP_RESTART_REQUIRED } from '@/lib/pendingSignUp'
import { useEmailStatus } from '@/session/useEmailStatus'
import { useSession } from '@/session/useSession'

type View =
  | { status: 'verifying' }
  | { status: 'verified'; email: string }
  | { status: 'invalid'; message: string }
  | { status: 'restart' }
  | { status: 'error'; message: string }

const MISSING = 'This link is incomplete. Open it again from the email, or ask for a new one below.'
const INVALID = 'This link is invalid, has expired or was already used. Ask for a new one below.'
const RESTART =
  'This sign-up link only works in the browser where you started signing up. Open it there, or sign up again.'

/** /verify-email?token=…: opens the link from a verification email. */
export function VerifyEmail() {
  const [token] = useState(() => linkToken(window.location.search))
  const [attempt, setAttempt] = useState(0)
  const view = useVerification(token, attempt)

  return (
    <AuthLayout>
      <PageTitle>Verify your email</PageTitle>
      {view.status === 'verifying' && <Loading label="Verifying your email address…" />}
      {view.status === 'verified' && <Verified email={view.email} />}
      {view.status === 'error' && (
        <Alert kind="error">
          <div className="row spread">
            <span>{view.message}</span>
            <Button variant="secondary" onClick={() => setAttempt((a) => a + 1)}>
              Try again
            </Button>
          </div>
        </Alert>
      )}
      {view.status === 'invalid' && <Invalid message={view.message} />}
      {view.status === 'restart' && <RestartSignUp />}
    </AuthLayout>
  )
}

/** Verify `token` once; `attempt` retries after a failure that was not the token's fault. */
function useVerification(token: string | null, attempt: number): View {
  const { reload } = useEmailStatus()
  const [view, setView] = useState<View>(() =>
    token ? { status: 'verifying' } : { status: 'invalid', message: MISSING },
  )

  useEffect(() => {
    forgetLinkToken()
  }, [])

  useEffect(() => {
    if (!token) return
    let active = true
    setView({ status: 'verifying' })
    verifyEmailOnce(token).then(
      ({ email }) => {
        if (!active) return
        setView({ status: 'verified', email })
        reload()
      },
      (error: unknown) => {
        if (!active) return
        const code = errorCode(error)
        if (code === SIGN_UP_RESTART_REQUIRED) setView({ status: 'restart' })
        else if (code === 'INVALID_TOKEN') setView({ status: 'invalid', message: INVALID })
        else setView({ status: 'error', message: errorMessage(error) })
      },
    )
    return () => {
      active = false
    }
  }, [token, attempt, reload])

  return view
}

function Verified({ email }: { email: string }) {
  const { session } = useSession()
  return (
    <div className="stack">
      <Alert kind="success">
        <strong>{email}</strong> is verified. You can sign in with it.
      </Alert>
      {session ? (
        <ButtonLink to="/account">
          Go to your account
        </ButtonLink>
      ) : (
        <ButtonLink to="/signin">
          Sign in
        </ButtonLink>
      )}
    </div>
  )
}

/** A new link would not help here: it is this browser that cannot finish the sign-up. */
function RestartSignUp() {
  return (
    <div className="stack">
      <Alert kind="error">{RESTART}</Alert>
      <ButtonLink to="/signup">Sign up again</ButtonLink>
    </div>
  )
}

function Invalid({ message }: { message: string }) {
  const { state } = useEmailStatus()
  const known = state.status === 'known' ? state.email : ''
  return (
    <div className="stack">
      <Alert kind="error">{message}</Alert>
      <EmailLinkForm
        initialEmail={known}
        submitLabel="Send a new link"
        busyLabel="Sending…"
        send={resendVerification}
        sentMessage={(email) =>
          `If ${email} is waiting to be verified, a new link is on its way. It can take a minute to arrive. ` +
          'If you were creating an account, sign up again to get a new link.'
        }
      />
    </div>
  )
}
