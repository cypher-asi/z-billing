import { useState, type FormEvent } from 'react'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { NewSecretFields, type NewSecretValue } from '@/components/NewSecretFields'
import { crypto } from '@/crypto/zid'
import { useAction } from '@/lib/hooks'
import { newSecretProblem } from '@/lib/newSecret'
import { loadVault, saveVault } from '@/session/storage'

interface ChangePassphraseFormProps {
  onDone: () => void
  onCancel: () => void
}

/** Re-encrypt this browser's keys under a new passphrase. */
export function ChangePassphraseForm({ onDone, onCancel }: ChangePassphraseFormProps) {
  const { busy, error, run } = useAction()
  const [current, setCurrent] = useState('')
  const [next, setNext] = useState<NewSecretValue>({ secret: '', confirm: '' })
  const [nextError, setNextError] = useState<string | null>(null)

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const resealed = await run(async () => {
      const problem = await newSecretProblem(next.secret, next.confirm)
      setNextError(problem)
      const vault = loadVault()
      if (problem || !vault) return undefined
      return crypto('reseal', { vault, passphrase: current, newPassphrase: next.secret })
    })
    if (resealed) {
      saveVault(resealed)
      onDone()
    }
  }

  return (
    <form onSubmit={submit} noValidate>
      {error && <Alert kind="error">{error}</Alert>}
      <Field label="Current passphrase" type="password" autoComplete="current-password" value={current} onChange={(e) => setCurrent(e.target.value)} />
      <NewSecretFields label="New passphrase" value={next} onChange={setNext} error={nextError} />
      <div className="row">
        <Button type="submit" busy={busy} disabled={!current}>
          {busy ? 'Re-encrypting…' : 'Change passphrase'}
        </Button>
        <Button variant="secondary" onClick={onCancel} disabled={busy}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
