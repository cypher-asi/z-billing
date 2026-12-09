import { useState } from 'react'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import type { VaultSummary } from '@/session/storage'
import { ChangePassphraseForm } from './ChangePassphraseForm'

interface ThisDeviceProps {
  summary: VaultSummary
}

/** The self-custody keys stored in this browser, and their passphrase. */
export function ThisDevice({ summary }: ThisDeviceProps) {
  const [changing, setChanging] = useState(false)
  const [done, setDone] = useState(false)

  const onDone = () => {
    setChanging(false)
    setDone(true)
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
      {changing && <ChangePassphraseForm onDone={onDone} onCancel={() => setChanging(false)} />}
    </section>
  )
}
