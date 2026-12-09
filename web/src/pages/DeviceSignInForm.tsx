import { useState, type FormEvent } from 'react'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { signInWithDevice } from '@/flows/account'
import { shortId } from '@/lib/format'
import { useAction } from '@/lib/hooks'
import type { VaultSummary } from '@/session/storage'
import { useSession } from '@/session/useSession'

interface DeviceSignInFormProps {
  vault: string
  summary: VaultSummary
  onSignedIn: () => void
}

export function DeviceSignInForm({ vault, summary, onSignedIn }: DeviceSignInFormProps) {
  const { signIn } = useSession()
  const { busy, error, run } = useAction()
  const [passphrase, setPassphrase] = useState('')

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const login = await run(() => signInWithDevice(vault, passphrase))
    if (login) {
      signIn(login, 'device')
      onSignedIn()
    }
  }

  return (
    <form onSubmit={submit} noValidate>
      <p className="muted">
        This browser holds the keys of account <code>{shortId(summary.identity_id)}</code> as “{summary.device_name}”.
      </p>
      {error && <Alert kind="error">{error}</Alert>}
      <Field
        label="Device passphrase"
        type="password"
        autoComplete="current-password"
        required
        value={passphrase}
        onChange={(e) => setPassphrase(e.target.value)}
        hint="The passphrase you chose when you set up this browser."
      />
      <Button type="submit" block busy={busy} disabled={!passphrase}>
        {busy ? 'Unlocking keys…' : 'Sign in with this device'}
      </Button>
    </form>
  )
}
