import { useState, type FormEvent } from 'react'
import { Navigate } from 'react-router-dom'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { Layout } from '@/components/Layout'
import { NewSecretFields, type NewSecretValue } from '@/components/NewSecretFields'
import { ReplaceKeysNotice } from '@/components/ReplaceKeysNotice'
import type { PreparedEnrollment } from '@/crypto/types'
import { prepareJoin } from '@/flows/account'
import { defaultDeviceName } from '@/lib/format'
import { useAction } from '@/lib/hooks'
import { newSecretProblem } from '@/lib/newSecret'
import { vaultSummary } from '@/session/storage'
import { useSession } from '@/session/useSession'
import { JoinWaiting } from './JoinWaiting'

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

/** Add this browser to an existing self-custody account. */
export function Join() {
  const { session } = useSession()
  const { busy, error, setError, run } = useAction()
  const [existing] = useState(() => vaultSummary())
  const [replace, setReplace] = useState(false)
  const [identityId, setIdentityId] = useState('')
  const [deviceName, setDeviceName] = useState(() => defaultDeviceName())
  const [passphrase, setPassphrase] = useState<NewSecretValue>({ secret: '', confirm: '' })
  const [passphraseError, setPassphraseError] = useState<string | null>(null)
  const [prepared, setPrepared] = useState<PreparedEnrollment | null>(null)
  // Signed-in visitors approve devices instead; signing in from here (after
  // approval) navigates on its own.
  const [signedInOnArrival] = useState(() => session !== null)

  if (signedInOnArrival) return <Navigate to="/account/devices" replace />

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    if (!UUID_PATTERN.test(identityId.trim())) return setError('Enter your account ID (it looks like 1a2b3c4d-…).')
    const result = await run(async () => {
      const problem = await newSecretProblem(passphrase.secret, passphrase.confirm)
      setPassphraseError(problem)
      return problem ? undefined : prepareJoin(identityId.trim(), deviceName, passphrase.secret)
    })
    if (result) setPrepared(result)
  }

  return (
    <Layout narrow>
      {prepared ? (
        <JoinWaiting prepared={prepared} passphrase={passphrase.secret} />
      ) : (
        <form onSubmit={submit} noValidate>
          <h1>Add this browser to your account</h1>
          <p className="muted">
            For accounts that keep their own keys. This browser makes its own key; another of your devices approves it.
            Your account ID is on the Account page of a signed-in device.
          </p>
          {existing && <ReplaceKeysNotice existing={existing} accepted={replace} onAccept={setReplace} />}
          {error && <Alert kind="error">{error}</Alert>}
          <Field label="Account ID" required value={identityId} onChange={(e) => setIdentityId(e.target.value)} spellCheck={false} autoComplete="off" />
          <Field label="Device name" required maxLength={64} value={deviceName} onChange={(e) => setDeviceName(e.target.value)} />
          <NewSecretFields label="Device passphrase" value={passphrase} onChange={setPassphrase} error={passphraseError} />
          <Button type="submit" block busy={busy} disabled={existing !== null && !replace}>
            {busy ? 'Creating device key…' : 'Continue'}
          </Button>
        </form>
      )}
    </Layout>
  )
}
