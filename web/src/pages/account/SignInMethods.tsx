import { useState } from 'react'
import { Alert } from '@/components/Alert'
import { AsyncView } from '@/components/AsyncView'
import { Button } from '@/components/Button'
import { listCredentials } from '@/api/zid'
import type { Credential } from '@/api/types'
import { formatDate } from '@/lib/format'
import { useLoad } from '@/lib/hooks'
import { useSession } from '@/session/useSession'
import { AddEmailForm } from './AddEmailForm'

const TYPE_LABELS: Record<Credential['method_type'], string> = {
  email: 'Email',
  oauth: 'Connected account',
  wallet: 'Wallet',
}

export function SignInMethods() {
  const { call } = useSession()
  const [state, reload] = useLoad(() => listCredentials(call), [call])
  const [adding, setAdding] = useState(false)
  const [added, setAdded] = useState(false)

  const onAdded = () => {
    setAdding(false)
    setAdded(true)
    reload()
  }

  return (
    <section className="card" aria-labelledby="methods-title">
      <div className="card-header">
        <h2 id="methods-title">Sign-in methods</h2>
        {!adding && (
          <Button variant="secondary" onClick={() => setAdding(true)}>
            Add email
          </Button>
        )}
      </div>
      {added && <Alert kind="success">Email sign-in added.</Alert>}
      {adding && <AddEmailForm onAdded={onAdded} onCancel={() => setAdding(false)} />}
      <AsyncView state={state} onRetry={reload}>
        {(credentials) =>
          credentials.length === 0 ? (
            <p className="muted">No email or connected accounts yet. You sign in with your device keys.</p>
          ) : (
            <ul className="list">
              {credentials.map((c) => (
                <li key={`${c.method_type}:${c.method_id}`}>
                  <span>
                    <strong>{TYPE_LABELS[c.method_type] ?? c.method_type}</strong> {c.method_id}
                  </span>
                  <span className="muted small">Added {formatDate(c.created_at)}</span>
                </li>
              ))}
            </ul>
          )
        }
      </AsyncView>
    </section>
  )
}
