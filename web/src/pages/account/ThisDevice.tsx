import { useState } from 'react'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Section } from '@/components/Section'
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
    <Section
      title="This browser"
      actions={
        !changing && (
          <Button variant="secondary" size="sm" onClick={() => setChanging(true)}>
            Change passphrase
          </Button>
        )
      }
    >
      <p>
        Holds your keys as “{summary.device_name}”
        {summary.has_shards ? ', with two of your five recovery pieces.' : '.'}
      </p>
      {done && <Alert kind="success">Device passphrase changed.</Alert>}
      {changing && <ChangePassphraseForm onDone={onDone} onCancel={() => setChanging(false)} />}
    </Section>
  )
}
