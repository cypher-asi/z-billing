import { useState } from 'react'
import { Alert } from '@/components/Alert'
import { AsyncView } from '@/components/AsyncView'
import { Button } from '@/components/Button'
import { OAuthButtons } from '@/components/OAuthButtons'
import { listCredentials, removeCredential } from '@/api/zid'
import type { Credential } from '@/api/types'
import { credentialProvider, formatDate, providerName } from '@/lib/format'
import { useAction, useLoad } from '@/lib/hooks'
import { useSession } from '@/session/useSession'
import { AddEmailForm } from './AddEmailForm'
import { LinkWalletButton } from './LinkWalletButton'

/**
 * Sign-in methods. What the server supports today decides what is shown:
 * - GET /v1/credentials lists only connected (OAuth) accounts, not email
 *   addresses or wallets, so those appear only as notices. An added email
 *   is attached only once the link emailed to it is opened, so the notice
 *   asks the user to check that inbox.
 * - Removal works for connected accounts; the server refuses to remove
 *   email credentials, and its set-primary route changes nothing, so
 *   neither action is offered.
 */
export function SignInMethods() {
  const { call } = useSession()
  const [state, reload] = useLoad(() => listCredentials(call), [call])
  const [adding, setAdding] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)

  const onEmailAdded = (email: string) => {
    setAdding(false)
    setNotice(`Check ${email} for a link to confirm this address. It becomes a way to sign in once you open the link.`)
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
      {notice && <Alert kind="success">{notice}</Alert>}
      {adding && <AddEmailForm onAdded={onEmailAdded} onCancel={() => setAdding(false)} />}
      <h3>Connected accounts</h3>
      <AsyncView state={state} onRetry={reload}>
        {(credentials) => <CredentialList credentials={credentials} onRemoved={reload} />}
      </AsyncView>
      <div className="divided">
        <h3>Link another way to sign in</h3>
        <OAuthButtons purpose="link" />
        <LinkWalletButton onLinked={(address) => setNotice(`Wallet ${address} linked. It can now sign in to this account.`)} />
      </div>
      <p className="muted small">Email addresses and wallets you add can sign in, but are not listed here yet.</p>
    </section>
  )
}

function CredentialList({ credentials, onRemoved }: { credentials: Credential[]; onRemoved: () => void }) {
  const { call } = useSession()
  const { busy, error, run } = useAction()

  const remove = async (credential: Credential, provider: string) => {
    const name = providerName(credential.method_id)
    if (!window.confirm(`Unlink your ${name} account? It will no longer sign in to this account.`)) return
    await run(() => removeCredential(call, 'oauth', provider))
    onRemoved()
  }

  if (credentials.length === 0) return <p className="muted">No connected accounts yet.</p>
  return (
    <>
      {error && <Alert kind="error">{error}</Alert>}
      <ul className="list">
        {credentials.map((c) => {
          const provider = c.method_type === 'oauth' ? credentialProvider(c.method_id) : null
          return (
            <li key={`${c.method_type}:${c.method_id}`}>
              <div>
                <div className="row">
                  <strong>{c.method_type === 'oauth' ? providerName(c.method_id) : c.method_id}</strong>
                  {!c.verified && <span className="badge badge-danger">Unlinked</span>}
                </div>
                <span className="muted small">Linked {formatDate(c.created_at)}</span>
              </div>
              {provider && c.verified && (
                <Button variant="danger" busy={busy} onClick={() => remove(c, provider)}>
                  Unlink
                </Button>
              )}
            </li>
          )
        })}
      </ul>
    </>
  )
}
