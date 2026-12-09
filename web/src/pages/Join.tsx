import { useState, type FormEvent } from 'react'
import { Navigate } from 'react-router-dom'
import { Text } from '@cypher-asi/zui'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { DeviceSetupFields } from '@/components/DeviceSetupFields'
import { Field } from '@/components/Field'
import { AuthLayout } from '@/components/AuthLayout'
import { PageTitle } from '@/components/PageTitle'
import type { PreparedEnrollment } from '@/crypto/types'
import { prepareJoin } from '@/flows/account'
import { useAction } from '@/lib/hooks'
import { isAccountId } from '@/lib/format'
import { useDeviceSetup } from '@/lib/useDeviceSetup'
import { useSession } from '@/session/useSession'
import { JoinWaiting } from './JoinWaiting'

/** Add this browser to an existing self-custody account. */
export function Join() {
  const { session } = useSession()
  const { busy, error, setError, run } = useAction()
  const setup = useDeviceSetup()
  const [identityId, setIdentityId] = useState('')
  const [prepared, setPrepared] = useState<PreparedEnrollment | null>(null)
  // Signed-in visitors approve devices instead; signing in from here (after
  // approval) navigates on its own.
  const [signedInOnArrival] = useState(() => session !== null)

  if (signedInOnArrival) return <Navigate to="/account/devices" replace />
  if (prepared) {
    return (
      <AuthLayout>
        <JoinWaiting prepared={prepared} passphrase={setup.passphrase.secret} />
      </AuthLayout>
    )
  }

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    if (!isAccountId(identityId)) return setError('Enter your account ID (it looks like 1a2b3c4d-…).')
    const result = await run(async () =>
      (await setup.validate()) ? prepareJoin(identityId.trim(), setup.deviceName, setup.passphrase.secret) : undefined,
    )
    if (result) setPrepared(result)
  }

  return (
    <AuthLayout>
      <form onSubmit={submit} noValidate>
        <PageTitle>Add this browser to your account</PageTitle>
        <Text variant="muted">
          For accounts that keep their own keys. This browser makes its own key; another of your devices approves it.
          Your account ID is on the Account page of a signed-in device.
        </Text>
        {error && <Alert kind="error">{error}</Alert>}
        <Field label="Account ID" required value={identityId} onChange={(e) => setIdentityId(e.target.value)} spellCheck={false} autoComplete="off" />
        <DeviceSetupFields setup={setup} />
        <Button type="submit" block busy={busy} disabled={setup.blocked}>
          {busy ? 'Creating device key…' : 'Continue'}
        </Button>
      </form>
    </AuthLayout>
  )
}
