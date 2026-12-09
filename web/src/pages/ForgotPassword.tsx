import { Link, useLocation } from 'react-router-dom'
import { Text } from '@cypher-asi/zui'
import { requestPasswordReset } from '@/api/emailAccount'
import { EmailLinkForm } from '@/components/EmailLinkForm'
import { AuthLayout } from '@/components/AuthLayout'
import { PageTitle } from '@/components/PageTitle'

/** /forgot-password: email a password-reset link. */
export function ForgotPassword() {
  const location = useLocation()
  const prefill = (location.state as { email?: unknown } | null)?.email

  return (
    <AuthLayout>
      <PageTitle>Reset your password</PageTitle>
      <Text variant="muted">
        Enter the email address you sign in with. We'll email you a link to choose a new password.
      </Text>
      <EmailLinkForm
        initialEmail={typeof prefill === 'string' ? prefill : ''}
        submitLabel="Email me a reset link"
        busyLabel="Sending…"
        send={requestPasswordReset}
        sentMessage={(email) =>
          `If an account signs in with ${email}, we've emailed it a link to reset the password. The link works once, for 30 minutes.`
        }
      />
      <Text variant="muted" size="sm">
        Remembered it? <Link to="/signin">Back to sign in</Link>
      </Text>
    </AuthLayout>
  )
}
