import { useEffect } from 'react'
import { useEmailStatus } from '@/session/useEmailStatus'
import { Alert } from './Alert'
import { ResendVerificationButton } from './ResendVerificationButton'

const NOT_VERIFIED = 'EMAIL_NOT_VERIFIED'

interface ActionErrorProps {
  error: string | null
  code: string | null
}

/**
 * The error of a user action. A 403 EMAIL_NOT_VERIFIED also offers a new
 * verification link and refreshes the email status, so the banner appears.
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
      </div>
    </Alert>
  )
}
