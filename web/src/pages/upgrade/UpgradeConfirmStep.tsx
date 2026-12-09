import type { ReactNode } from 'react'
import { ActionError } from '@/components/ActionError'
import { Button } from '@/components/Button'
import { ButtonLink } from '@/components/ButtonLink'
import { PageTitle } from '@/components/PageTitle'
import { RecoveryPhrases } from '@/components/RecoveryPhrases'
import type { CreatedIdentity } from '@/crypto/types'
import type { UpgradeFailure } from '@/flows/upgrade'

interface UpgradeConfirmStepProps {
  prepared: CreatedIdentity
  busy: boolean
  failure: UpgradeFailure | null
  deadline: ReactNode
  onUpgrade: () => void
  onRestart: () => void
  onSignIn: () => void
}

/** The new recovery phrases; the upgrade is sent only once they are saved. */
export function UpgradeConfirmStep({
  prepared,
  busy,
  failure,
  deadline,
  onUpgrade,
  onRestart,
  onSignIn,
}: UpgradeConfirmStepProps) {
  return (
    <>
      <PageTitle>Upgrade to self-custody</PageTitle>
      <RecoveryPhrases
        identityId={prepared.identity_id}
        phrases={prepared.user_shards}
        onDone={onUpgrade}
        confirmLabel={busy ? 'Upgrading…' : 'Upgrade to self-custody'}
        busy={busy}
        titleLevel={2}
      >
        {deadline}
        {failure && <FailureNotice failure={failure} onRestart={onRestart} onSignIn={onSignIn} />}
      </RecoveryPhrases>
    </>
  )
}

interface FailureNoticeProps {
  failure: UpgradeFailure
  onRestart: () => void
  onSignIn: () => void
}

/** Why the upgrade failed and the way forward. */
function FailureNotice({ failure, onRestart, onSignIn }: FailureNoticeProps) {
  return (
    <>
      <ActionError error={failure.message} code={failure.code} />
      {failure.next === 'signin' && <Button onClick={onSignIn}>Sign in again</Button>}
      {failure.next === 'restart' && (
        <Button variant="secondary" onClick={onRestart}>
          Start again
        </Button>
      )}
      {failure.next === 'stop' && (
        <ButtonLink to="/account" variant="secondary">
          Back to your account
        </ButtonLink>
      )}
    </>
  )
}
