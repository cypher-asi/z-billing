import { Link, useLocation } from 'react-router-dom'
import { requestPasswordReset } from '@/api/emailAccount'
import { EmailLinkForm } from '@/components/EmailLinkForm'
import { Layout } from '@/components/Layout'

/** /forgot-password: email a password-reset link. */
export function ForgotPassword() {
  const location = useLocation()
  const prefill = (location.state as { email?: unknown } | null)?.email

  return (
    <Layout narrow>
      <h1>Reset your password</h1>
      <p className="muted">
        Enter the email address you sign in with. We'll email you a link to choose a new password.
      </p>
      <EmailLinkForm
        initialEmail={typeof prefill === 'string' ? prefill : ''}
        submitLabel="Email me a reset link"
        busyLabel="Sending…"
        send={requestPasswordReset}
        sentMessage={(email) =>
          `If an account signs in with ${email}, we've emailed it a link to reset the password. The link works once, for 30 minutes.`
        }
      />
      <p className="muted small">
        Remembered it? <Link to="/signin">Back to sign in</Link>
      </p>
    </Layout>
  )
}
