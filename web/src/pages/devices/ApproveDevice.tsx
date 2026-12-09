import { useState, type FormEvent } from 'react'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { PhraseFields } from '@/components/PhraseFields'
import { TextArea } from '@/components/TextArea'
import type { EnrollmentSummary } from '@/crypto/types'
import { crypto } from '@/crypto/zid'
import { approveDevice } from '@/flows/account'
import { useAction } from '@/lib/hooks'
import type { VaultSummary } from '@/session/storage'
import { useSession } from '@/session/useSession'

interface ApproveDeviceProps {
  vault: string
  summary: VaultSummary
  onApproved: () => void
}

/** Approve another browser's device code with this browser's keys. */
export function ApproveDevice({ vault, summary, onApproved }: ApproveDeviceProps) {
  const { call } = useSession()
  const { busy, error, setError, run } = useAction()
  const [code, setCode] = useState('')
  const [request, setRequest] = useState<EnrollmentSummary | null>(null)
  const [passphrase, setPassphrase] = useState('')
  const [phrases, setPhrases] = useState<string[]>(() => (summary.has_shards ? [''] : ['', '', '']))
  const [approved, setApproved] = useState<string | null>(null)

  const check = async (event: FormEvent) => {
    event.preventDefault()
    const decoded = await run(() => crypto('inspectEnrollmentToken', { token: code.trim() }))
    if (decoded && decoded.identity_id !== summary.identity_id) {
      setError('This code is for a different account.')
    } else if (decoded) setRequest(decoded)
  }

  const approve = async (event: FormEvent) => {
    event.preventDefault()
    const filled = phrases.map((p) => p.trim()).filter(Boolean)
    const ok = await run(async () => {
      await approveDevice(call, vault, passphrase, code.trim(), filled)
      return true
    })
    if (ok && request) {
      setApproved(request.device_name)
      setRequest(null)
      setCode('')
      setPassphrase('')
      setPhrases(summary.has_shards ? [''] : ['', '', ''])
      onApproved()
    }
  }

  return (
    <section className="card" aria-labelledby="approve-title">
      <h2 id="approve-title">Approve a new device</h2>
      {approved && <Alert kind="success">“{approved}” was added. It can now sign in with its own passphrase.</Alert>}
      {error && <Alert kind="error">{error}</Alert>}
      {!request ? (
        <form onSubmit={check} noValidate>
          <p className="muted">
            On the new browser, open zid, choose Sign in → “Add this browser to my account”, and paste its code here.
          </p>
          <TextArea label="Device code" value={code} onChange={(e) => setCode(e.target.value)} rows={3} />
          <Button type="submit" busy={busy} disabled={!code.trim()}>
            Check code
          </Button>
        </form>
      ) : (
        <form onSubmit={approve} noValidate>
          <p>
            Approve <strong>{request.device_name}</strong> ({request.device_platform})? It must show this security code:
          </p>
          <p>
            <span className="fingerprint">{request.fingerprint}</span>
          </p>
          <Field label="This device's passphrase" type="password" autoComplete="current-password" value={passphrase} onChange={(e) => setPassphrase(e.target.value)} />
          <p className="muted small">
            {summary.has_shards
              ? 'Approving needs your account key, rebuilt from this browser plus one recovery phrase.'
              : 'Approving needs your account key, rebuilt from three recovery phrases.'}
          </p>
          <PhraseFields phrases={phrases} onChange={setPhrases} />
          <div className="row">
            <Button type="submit" busy={busy} disabled={!passphrase}>
              {busy ? 'Approving…' : 'Codes match, approve'}
            </Button>
            <Button variant="secondary" onClick={() => setRequest(null)} disabled={busy}>
              Cancel
            </Button>
          </div>
        </form>
      )}
    </section>
  )
}
