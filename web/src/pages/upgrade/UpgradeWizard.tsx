import { useState } from 'react'
import { useNavigate } from 'react-router-dom'
import type { CreatedIdentity } from '@/crypto/types'
import { reauthStatus } from '@/flows/upgrade'
import { useNow } from '@/lib/hooks'
import { useSession } from '@/session/useSession'
import { Deadline, ReauthStep } from './ReauthStep'
import { UpgradeConfirmStep } from './UpgradeConfirmStep'
import { UpgradeSetupStep } from './UpgradeSetupStep'
import { useUpgradeCommit } from './useUpgradeCommit'

type Step = { kind: 'setup' } | { kind: 'confirm'; prepared: CreatedIdentity; passphrase: string }

interface UpgradeWizardProps {
  identityId: string
  maxAgeSeconds: number
}

/**
 * Sign in again, generate the keys, save the phrases, upgrade.
 *
 * The new keys live only in this component's state: when the recent
 * sign-in runs out the user signs in again on the sign-in page, which
 * discards them, and new ones are generated afterwards.
 */
export function UpgradeWizard({ identityId, maxAgeSeconds }: UpgradeWizardProps) {
  const { session } = useSession()
  const navigate = useNavigate()
  const now = useNow(1000)
  const [step, setStep] = useState<Step>({ kind: 'setup' })
  const { busy, failure, commit } = useUpgradeCommit(maxAgeSeconds)
  const status = reauthStatus(session?.signedInAt, now, maxAgeSeconds)
  const signInAgain = () => navigate('/signin', { state: { from: '/account/upgrade', reauth: true } })

  if (!status.fresh && !busy) return <ReauthStep onSignIn={signInAgain} />
  const deadline = <Deadline remainingMs={status.fresh ? status.remainingMs : 0} />

  if (step.kind === 'setup') {
    return (
      <UpgradeSetupStep
        identityId={identityId}
        deadline={deadline}
        onPrepared={(prepared, passphrase) => setStep({ kind: 'confirm', prepared, passphrase })}
      />
    )
  }
  return (
    <UpgradeConfirmStep
      prepared={step.prepared}
      busy={busy}
      failure={failure}
      deadline={deadline}
      onUpgrade={() => void commit(step.prepared, step.passphrase)}
      onRestart={() => setStep({ kind: 'setup' })}
      onSignIn={signInAgain}
    />
  )
}
