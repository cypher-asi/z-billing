import type { FormEvent, ReactNode } from 'react'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { ButtonLink } from '@/components/ButtonLink'
import { DeviceSetupFields } from '@/components/DeviceSetupFields'
import { PageTitle } from '@/components/PageTitle'
import type { CreatedIdentity } from '@/crypto/types'
import { prepareUpgrade } from '@/flows/upgrade'
import { useAction } from '@/lib/hooks'
import { useDeviceSetup } from '@/lib/useDeviceSetup'

interface UpgradeSetupStepProps {
  identityId: string
  deadline: ReactNode
  onPrepared: (prepared: CreatedIdentity, passphrase: string) => void
}

/** Explains the upgrade, then generates the new keys for this browser. */
export function UpgradeSetupStep({ identityId, deadline, onPrepared }: UpgradeSetupStepProps) {
  const { busy, error, run } = useAction()
  const setup = useDeviceSetup()

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const passphrase = setup.passphrase.secret
    const prepared = await run(async () =>
      (await setup.validate()) ? prepareUpgrade(identityId, setup.deviceName, passphrase) : undefined,
    )
    if (prepared) onPrepared(prepared, passphrase)
  }

  return (
    <form onSubmit={submit} noValidate>
      <PageTitle>Upgrade to self-custody</PageTitle>
      <ul>
        <li>A new account key is generated here, in this browser. zid only receives its public key.</li>
        <li>zid deletes the key it held for you: it can no longer sign for your account or recover it.</li>
        <li>This browser becomes your first device. Your email, wallet and connected accounts keep signing you in.</li>
      </ul>
      {deadline}
      {error && <Alert kind="error">{error}</Alert>}
      <DeviceSetupFields setup={setup} />
      <div className="row">
        <Button type="submit" busy={busy} disabled={!setup.deviceName.trim() || setup.blocked}>
          {busy ? 'Generating keys…' : 'Generate my keys'}
        </Button>
        <ButtonLink to="/account" variant="secondary">
          Cancel
        </ButtonLink>
      </div>
    </form>
  )
}
