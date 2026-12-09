import { useEmailStatus } from '@/session/useEmailStatus'
import { Alert } from './Alert'
import { ResendVerificationButton } from './ResendVerificationButton'

/** Shown to signed-in users whose email address is not verified yet. */
export function VerifyEmailBanner() {
  const { state } = useEmailStatus()
  if (state.status !== 'known' || state.verified) return null
  return (
    <Alert kind="warning">
      <div className="stack">
        <span>
          <strong>Verify your email.</strong> We sent a link to {state.email}. Until you open it you cannot add sign-in
          methods or devices.
        </span>
        <ResendVerificationButton email={state.email} />
      </div>
    </Alert>
  )
}
