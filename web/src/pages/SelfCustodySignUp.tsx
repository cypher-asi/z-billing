import { useState, type FormEvent } from 'react'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { DeviceSetupFields } from '@/components/DeviceSetupFields'
import type { CreatedIdentity } from '@/crypto/types'
import { createSelfCustodyAccount } from '@/flows/account'
import { useAction } from '@/lib/hooks'
import { useDeviceSetup } from '@/lib/useDeviceSetup'
import { NewPhrasesStep } from './NewPhrasesStep'

export function SelfCustodySignUp({ onBack }: { onBack: () => void }) {
  const { busy, error, run } = useAction()
  const setup = useDeviceSetup()
  const [created, setCreated] = useState<CreatedIdentity | null>(null)

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const result = await run(async () =>
      (await setup.validate()) ? createSelfCustodyAccount(setup.deviceName, setup.passphrase.secret) : undefined,
    )
    if (result) setCreated(result)
  }

  if (created) return <NewPhrasesStep created={created} passphrase={setup.passphrase.secret} welcome />

  return (
    <form onSubmit={submit} noValidate>
      <h1>Keep the keys yourself</h1>
      <p className="muted">
        Your account key is generated here, in this browser. zid only receives your public keys. The keys stay on this
        device, encrypted with a passphrase you choose.
      </p>
      {error && <Alert kind="error">{error}</Alert>}
      <DeviceSetupFields setup={setup} />
      <div className="row">
        <Button type="submit" busy={busy} disabled={!setup.deviceName.trim() || setup.blocked}>
          {busy ? 'Generating keys…' : 'Create account'}
        </Button>
        <Button variant="secondary" onClick={onBack} disabled={busy}>
          Back
        </Button>
      </div>
    </form>
  )
}
