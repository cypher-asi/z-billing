import { useState, type FormEvent } from 'react'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { NewSecretFields, type NewSecretValue } from '@/components/NewSecretFields'
import { crypto } from '@/crypto/zid'
import { useAction } from '@/lib/hooks'
import { newSecretProblem } from '@/lib/newSecret'
import { saveVault, type VaultSummary } from '@/session/storage'

interface ThisDeviceProps {
  vault: string
  summary: VaultSummary
}

/** The self-custody keys stored in this browser, and their passphrase. */
export function ThisDevice({ vault, summary }: ThisDeviceProps) {
  const { busy, error, run } = useAction()
  const [changing, setChanging] = useState(false)
  const [done, setDone] = useState(false)
  const [current, setCurrent] = useState('')
  const [next, setNext] = useState<NewSecretValue>({ secret: '', confirm: '' })
  const [nextError, setNextError] = useState<string | null>(null)

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const resealed = await run(async () => {
      const problem = await newSecretProblem(next.secret, next.confirm)
      setNextError(problem)
      return problem ? undefined : crypto('reseal', { vault, passphrase: current, newPassphrase: next.secret })
    })
    if (resealed) {
      saveVault(resealed)
      setChanging(false)
      setDone(true)
      setCurrent('')
      setNext({ secret: '', confirm: '' })
    }
  }

  return (
    <section className="card" aria-labelledby="device-title">
      <div className="card-header">
        <h2 id="device-title">This browser</h2>
        {!changing && (
          <Button variant="secondary" onClick={() => setChanging(true)}>
            Change passphrase
          </Button>
        )}
      </div>
      <p>
        Holds your keys as “{summary.device_name}”
        {summary.has_shards ? ', with two of your five recovery pieces.' : '.'}
      </p>
      {done && <Alert kind="success">Device passphrase changed.</Alert>}
      {changing && (
        <form onSubmit={submit} noValidate>
          {error && <Alert kind="error">{error}</Alert>}
          <Field label="Current passphrase" type="password" autoComplete="current-password" value={current} onChange={(e) => setCurrent(e.target.value)} />
          <NewSecretFields label="New passphrase" value={next} onChange={setNext} error={nextError} />
          <div className="row">
            <Button type="submit" busy={busy} disabled={!current}>
              {busy ? 'Re-encrypting…' : 'Change passphrase'}
            </Button>
            <Button variant="secondary" onClick={() => setChanging(false)} disabled={busy}>
              Cancel
            </Button>
          </div>
        </form>
      )}
    </section>
  )
}
