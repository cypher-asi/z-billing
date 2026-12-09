import { useCallback, useState } from 'react'
import { useNavigate } from 'react-router-dom'
import type { CreatedIdentity } from '@/crypto/types'
import { signInWithDevice } from '@/flows/account'
import { commitUpgrade, upgradeFailure, type UpgradeFailure } from '@/flows/upgrade'
import { useSession } from '@/session/useSession'

export interface UpgradeCommit {
  busy: boolean
  failure: UpgradeFailure | null
  commit: (prepared: CreatedIdentity, passphrase: string) => Promise<void>
}

/**
 * Send the upgrade, then switch this browser to the new device's session
 * and go to the account page. A failure is kept for the confirm step.
 */
export function useUpgradeCommit(maxAgeSeconds: number): UpgradeCommit {
  const { session, call, signIn } = useSession()
  const navigate = useNavigate()
  const [busy, setBusy] = useState(false)
  const [failure, setFailure] = useState<UpgradeFailure | null>(null)
  const signedInAt = session?.signedInAt

  const commit = useCallback(
    async (prepared: CreatedIdentity, passphrase: string) => {
      setBusy(true)
      setFailure(null)
      try {
        await commitUpgrade(call, prepared, { signedInAt, maxAgeSeconds })
      } catch (error) {
        setFailure(upgradeFailure(error))
        setBusy(false)
        return
      }
      try {
        signIn(await signInWithDevice(prepared.vault, passphrase), 'device')
      } catch {
        // The upgrade is done and the vault saved: the current session keeps
        // working, and the device signs in from the sign-in page later.
      }
      navigate('/account', { replace: true, state: { upgraded: true } })
    },
    [call, signIn, navigate, signedInAt, maxAgeSeconds],
  )

  return { busy, failure, commit }
}
