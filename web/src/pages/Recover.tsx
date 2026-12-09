import { useState, type FormEvent } from 'react'
import { useNavigate } from 'react-router-dom'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { Layout } from '@/components/Layout'
import { NewSecretFields, type NewSecretValue } from '@/components/NewSecretFields'
import { PhraseFields } from '@/components/PhraseFields'
import { RecoveryPhrases } from '@/components/RecoveryPhrases'
import { ReplaceKeysNotice } from '@/components/ReplaceKeysNotice'
import type { CreatedIdentity } from '@/crypto/types'
import { recoverAccount, signInWithDevice } from '@/flows/account'
import { defaultDeviceName } from '@/lib/format'
import { useAction } from '@/lib/hooks'
import { newSecretProblem } from '@/lib/newSecret'
import { vaultSummary } from '@/session/storage'
import { useSession } from '@/session/useSession'

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

export function Recover() {
  const { signIn } = useSession()
  const navigate = useNavigate()
  const { busy, error, setError, run } = useAction()
  const [existing] = useState(() => vaultSummary())
  const [replace, setReplace] = useState(false)
  const [identityId, setIdentityId] = useState('')
  const [phrases, setPhrases] = useState(['', '', ''])
  const [deviceName, setDeviceName] = useState(() => defaultDeviceName())
  const [passphrase, setPassphrase] = useState<NewSecretValue>({ secret: '', confirm: '' })
  const [passphraseError, setPassphraseError] = useState<string | null>(null)
  const [recovered, setRecovered] = useState<CreatedIdentity | null>(null)

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const filled = phrases.map((p) => p.trim()).filter(Boolean)
    if (!UUID_PATTERN.test(identityId.trim())) return setError('Enter your account ID (it looks like 1a2b3c4d-…).')
    if (filled.length < 3) return setError('Enter at least three recovery phrases.')
    const result = await run(async () => {
      const problem = await newSecretProblem(passphrase.secret, passphrase.confirm)
      setPassphraseError(problem)
      return problem ? undefined : recoverAccount(identityId.trim(), filled, deviceName, passphrase.secret)
    })
    if (result) setRecovered(result)
  }

  const finish = async () => {
    if (!recovered) return
    const login = await run(() => signInWithDevice(recovered.vault, passphrase.secret))
    if (login) {
      signIn(login, 'device')
      navigate('/account', { replace: true })
    }
  }

  if (recovered) {
    return (
      <Layout narrow>
        <Alert kind="success">Your account is recovered on this browser. All its other devices were signed out and removed.</Alert>
        {error && <Alert kind="error">{error}</Alert>}
        <p>Your recovery phrases have changed. Save the new ones; the old ones no longer work with this browser.</p>
        <RecoveryPhrases identityId={recovered.identity_id} phrases={recovered.user_shards} onDone={finish} />
      </Layout>
    )
  }

  return (
    <Layout narrow>
      <form onSubmit={submit} noValidate>
        <h1>Recover your account</h1>
        <p className="muted">
          Use your account ID and at least three recovery phrases. This browser becomes your only device: every other
          device is removed from the account.
        </p>
        {existing && <ReplaceKeysNotice existing={existing} accepted={replace} onAccept={setReplace} />}
        {error && <Alert kind="error">{error}</Alert>}
        <Field label="Account ID" required value={identityId} onChange={(e) => setIdentityId(e.target.value)} spellCheck={false} autoComplete="off" />
        <PhraseFields phrases={phrases} onChange={setPhrases} />
        <Field label="Device name" required maxLength={64} value={deviceName} onChange={(e) => setDeviceName(e.target.value)} />
        <NewSecretFields label="New device passphrase" value={passphrase} onChange={setPassphrase} error={passphraseError} />
        <Button type="submit" block busy={busy} disabled={existing !== null && !replace}>
          {busy ? 'Recovering…' : 'Recover account'}
        </Button>
      </form>
    </Layout>
  )
}
