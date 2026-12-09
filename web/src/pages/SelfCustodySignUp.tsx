import { useState, type FormEvent } from 'react'
import { useNavigate } from 'react-router-dom'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { NewSecretFields, type NewSecretValue } from '@/components/NewSecretFields'
import { RecoveryPhrases } from '@/components/RecoveryPhrases'
import { ReplaceKeysNotice } from '@/components/ReplaceKeysNotice'
import type { CreatedIdentity } from '@/crypto/types'
import { createSelfCustodyAccount, signInWithDevice } from '@/flows/account'
import { defaultDeviceName } from '@/lib/format'
import { useAction } from '@/lib/hooks'
import { newSecretProblem } from '@/lib/newSecret'
import { vaultSummary } from '@/session/storage'
import { useSession } from '@/session/useSession'

export function SelfCustodySignUp({ onBack }: { onBack: () => void }) {
  const { signIn } = useSession()
  const navigate = useNavigate()
  const { busy, error, run } = useAction()
  const [existing] = useState(() => vaultSummary())
  const [replace, setReplace] = useState(false)
  const [deviceName, setDeviceName] = useState(() => defaultDeviceName())
  const [passphrase, setPassphrase] = useState<NewSecretValue>({ secret: '', confirm: '' })
  const [passphraseError, setPassphraseError] = useState<string | null>(null)
  const [created, setCreated] = useState<CreatedIdentity | null>(null)

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const result = await run(async () => {
      const problem = await newSecretProblem(passphrase.secret, passphrase.confirm)
      setPassphraseError(problem)
      return problem ? undefined : createSelfCustodyAccount(deviceName, passphrase.secret)
    })
    if (result) setCreated(result)
  }

  const finish = async () => {
    if (!created) return
    const login = await run(() => signInWithDevice(created.vault, passphrase.secret))
    if (login) {
      setPassphrase({ secret: '', confirm: '' })
      signIn(login, 'device')
      navigate('/account', { replace: true, state: { welcome: true } })
    }
  }

  if (created) {
    return (
      <div>
        {error && <Alert kind="error">{error}</Alert>}
        {busy ? (
          <Alert kind="info">Signing you in…</Alert>
        ) : (
          <RecoveryPhrases identityId={created.identity_id} phrases={created.user_shards} onDone={finish} />
        )}
      </div>
    )
  }

  return (
    <form onSubmit={submit} noValidate>
      <h1>Keep the keys yourself</h1>
      <p className="muted">
        Your account key is generated here, in this browser. zid only receives your public keys. The keys stay on this
        device, encrypted with a passphrase you choose.
      </p>
      {existing && <ReplaceKeysNotice existing={existing} accepted={replace} onAccept={setReplace} />}
      {error && <Alert kind="error">{error}</Alert>}
      <Field
        label="Device name"
        required
        maxLength={64}
        value={deviceName}
        onChange={(e) => setDeviceName(e.target.value)}
        hint="Helps you recognise this browser in your device list."
      />
      <NewSecretFields
        label="Device passphrase"
        value={passphrase}
        onChange={setPassphrase}
        error={passphraseError}
        hint="Unlocks your keys on this device. At least 12 characters; zid cannot reset it."
      />
      <div className="row">
        <Button type="submit" busy={busy} disabled={!deviceName.trim() || (existing !== null && !replace)}>
          {busy ? 'Generating keys…' : 'Create account'}
        </Button>
        <Button variant="secondary" onClick={onBack} disabled={busy}>
          Back
        </Button>
      </div>
    </form>
  )
}
