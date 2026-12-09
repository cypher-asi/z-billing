import { useState, type FormEvent } from 'react'
import { Text } from '@cypher-asi/zui'
import { ActionError } from '@/components/ActionError'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { PhraseFields } from '@/components/PhraseFields'
import type { EnrollmentSummary } from '@/crypto/types'
import { approveDevice } from '@/flows/account'
import { useAction } from '@/lib/hooks'
import type { VaultSummary } from '@/session/storage'
import { useSession } from '@/session/useSession'

interface ConfirmApprovalFormProps {
  vault: string
  summary: VaultSummary
  code: string
  request: EnrollmentSummary
  onApproved: () => void
  onCancel: () => void
}

/** Compare security codes, then sign the new device with the account key. */
export function ConfirmApprovalForm({ vault, summary, code, request, onApproved, onCancel }: ConfirmApprovalFormProps) {
  const { call } = useSession()
  const { busy, error, errorCode, run } = useAction()
  const [passphrase, setPassphrase] = useState('')
  const [phrases, setPhrases] = useState<string[]>(() => (summary.has_shards ? [''] : ['', '', '']))

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const filled = phrases.map((p) => p.trim()).filter(Boolean)
    const ok = await run(async () => {
      await approveDevice(call, vault, passphrase, code, filled)
      return true
    })
    if (ok) onApproved()
  }

  return (
    <form onSubmit={submit} noValidate>
      <p>
        Approve <strong>{request.device_name}</strong> ({request.device_platform})? It must show this security code:
      </p>
      <p>
        <span className="fingerprint">{request.fingerprint}</span>
      </p>
      <ActionError error={error} code={errorCode} />
      <Field label="This device's passphrase" type="password" autoComplete="current-password" value={passphrase} onChange={(e) => setPassphrase(e.target.value)} />
      <Text variant="muted" size="sm">
        {summary.has_shards
          ? 'Approving needs your account key, rebuilt from this browser plus one recovery phrase.'
          : 'Approving needs your account key, rebuilt from three recovery phrases.'}
      </Text>
      <PhraseFields phrases={phrases} onChange={setPhrases} />
      <div className="row">
        <Button type="submit" busy={busy} disabled={!passphrase}>
          {busy ? 'Approving…' : 'Codes match, approve'}
        </Button>
        <Button variant="secondary" onClick={onCancel} disabled={busy}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
