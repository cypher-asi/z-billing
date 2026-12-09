import { useState, type FormEvent } from 'react'
import { Text } from '@cypher-asi/zui'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { DeviceSetupFields } from '@/components/DeviceSetupFields'
import { Field } from '@/components/Field'
import { PageTitle } from '@/components/PageTitle'
import { PhraseFields } from '@/components/PhraseFields'
import type { CreatedIdentity } from '@/crypto/types'
import { recoverAccount } from '@/flows/account'
import { isAccountId } from '@/lib/format'
import { useAction } from '@/lib/hooks'
import type { DeviceSetup } from '@/lib/useDeviceSetup'

interface RecoverFormProps {
  setup: DeviceSetup
  onRecovered: (recovered: CreatedIdentity) => void
}

export function RecoverForm({ setup, onRecovered }: RecoverFormProps) {
  const { busy, error, setError, run } = useAction()
  const [identityId, setIdentityId] = useState('')
  const [phrases, setPhrases] = useState(['', '', ''])

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const filled = phrases.map((p) => p.trim()).filter(Boolean)
    if (!isAccountId(identityId)) return setError('Enter your account ID (it looks like 1a2b3c4d-…).')
    if (filled.length < 3) return setError('Enter at least three recovery phrases.')
    const result = await run(async () =>
      (await setup.validate())
        ? recoverAccount(identityId.trim(), filled, setup.deviceName, setup.passphrase.secret)
        : undefined,
    )
    if (result) onRecovered(result)
  }

  return (
    <form onSubmit={submit} noValidate>
      <PageTitle>Recover your account</PageTitle>
      <Text variant="muted">
        Use your account ID and at least three recovery phrases. This browser becomes your only device: every other
        device is removed from the account.
      </Text>
      {error && <Alert kind="error">{error}</Alert>}
      <Field label="Account ID" required value={identityId} onChange={(e) => setIdentityId(e.target.value)} spellCheck={false} autoComplete="off" />
      <PhraseFields phrases={phrases} onChange={setPhrases} />
      <DeviceSetupFields setup={setup} passphraseLabel="New device passphrase" />
      <Button type="submit" block busy={busy} disabled={setup.blocked}>
        {busy ? 'Recovering…' : 'Recover account'}
      </Button>
    </form>
  )
}
