import { useState } from 'react'
import { resendVerification } from '@/api/emailAccount'
import { useAction } from '@/lib/hooks'
import { Button } from './Button'

interface ResendVerificationButtonProps {
  email: string
}

/** Email a new verification link to `email`; says so once sent. */
export function ResendVerificationButton({ email }: ResendVerificationButtonProps) {
  const { busy, error, run } = useAction()
  const [sent, setSent] = useState(false)

  const resend = async () => {
    const answered = await run(() => resendVerification(email))
    if (answered) setSent(true)
  }

  if (sent) {
    return (
      <span className="small" role="status">
        We sent a new link to {email}. It can take a minute to arrive; check your spam folder too.
      </span>
    )
  }
  return (
    <span className="row">
      <Button variant="secondary" busy={busy} onClick={resend}>
        {busy ? 'Sending…' : 'Resend verification email'}
      </Button>
      {error && (
        <span className="small" role="alert">
          {error}
        </span>
      )}
    </span>
  )
}
