import { useState } from 'react'
import { Alert } from '@/components/Alert'
import { AuthLayout } from '@/components/AuthLayout'
import type { CreatedIdentity } from '@/crypto/types'
import { useDeviceSetup } from '@/lib/useDeviceSetup'
import { NewPhrasesStep } from './NewPhrasesStep'
import { RecoverForm } from './RecoverForm'

export function Recover() {
  const setup = useDeviceSetup()
  const [recovered, setRecovered] = useState<CreatedIdentity | null>(null)

  return (
    <AuthLayout>
      {recovered ? (
        <>
          <Alert kind="success">
            Your account is recovered on this browser. All its other devices were signed out and removed.
          </Alert>
          <p>
            This browser made a new set of recovery phrases. Save them: approving devices from here needs one of these.
            Your previous phrases can still recover the account, so keep them safe or destroy them.
          </p>
          <NewPhrasesStep created={recovered} passphrase={setup.passphrase.secret} />
        </>
      ) : (
        <RecoverForm setup={setup} onRecovered={setRecovered} />
      )}
    </AuthLayout>
  )
}
