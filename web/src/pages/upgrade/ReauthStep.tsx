import { Text } from '@cypher-asi/zui'
import { Button } from '@/components/Button'
import { PageTitle } from '@/components/PageTitle'
import { Alert } from '@/components/Alert'

/** Asks the user to sign in again before the upgrade. */
export function ReauthStep({ onSignIn }: { onSignIn: () => void }) {
  return (
    <div className="stack">
      <PageTitle>Upgrade to self-custody</PageTitle>
      <Alert kind="info">
        For your security, confirm it is you: sign in again, then finish the upgrade within 5 minutes.
      </Alert>
      <Text variant="muted">
        Your new keys are generated after you sign in. Any keys and recovery phrases shown before are discarded.
      </Text>
      <div className="row">
        <Button onClick={onSignIn}>Sign in again</Button>
      </div>
    </div>
  )
}

/** Time left on the recent sign-in, as m:ss. */
export function Deadline({ remainingMs }: { remainingMs: number }) {
  const seconds = Math.max(0, Math.floor(remainingMs / 1000))
  const clock = `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`
  return (
    <Text variant="muted" size="sm" role="timer">
      Finish within {clock}, or you will be asked to sign in again.
    </Text>
  )
}
