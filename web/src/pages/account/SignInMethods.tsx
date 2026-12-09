import { useState } from 'react'
import { Heading, Text } from '@cypher-asi/zui'
import { Alert } from '@/components/Alert'
import { AsyncView } from '@/components/AsyncView'
import { Badge } from '@/components/Badge'
import { Button } from '@/components/Button'
import { ItemList, ItemRow } from '@/components/ItemList'
import { OAuthButtons } from '@/components/OAuthButtons'
import { Section } from '@/components/Section'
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
    <Section
      title="Sign-in methods"
      actions={
        !adding && (
          <Button variant="secondary" size="sm" onClick={() => setAdding(true)}>
            Add email
          </Button>
        )
      }
    >
      {notice && <Alert kind="success">{notice}</Alert>}
      {adding && <AddEmailForm onAdded={onEmailAdded} onCancel={() => setAdding(false)} />}
      <Heading level={3}>Connected accounts</Heading>
      <AsyncView state={state} onRetry={reload}>
        {(credentials) => <CredentialList credentials={credentials} onRemoved={reload} />}
      </AsyncView>
      <div className="divided">
        <Heading level={3}>Link another way to sign in</Heading>
        <OAuthButtons purpose="link" />
        <LinkWalletButton onLinked={(address) => setNotice(`Wallet ${address} linked. It can now sign in to this account.`)} />
      </div>
      <Text variant="muted" size="sm">Email addresses and wallets you add can sign in, but are not listed here yet.</Text>
    </Section>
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

  if (credentials.length === 0) return <Text variant="muted">No connected accounts yet.</Text>
  return (
    <>
      {error && <Alert kind="error">{error}</Alert>}
      <ItemList>
        {credentials.map((c) => {
          const provider = c.method_type === 'oauth' ? credentialProvider(c.method_id) : null
          return (
            <ItemRow
              key={`${c.method_type}:${c.method_id}`}
              actions={
                provider &&
                c.verified && (
                  <Button variant="danger" size="sm" busy={busy} onClick={() => remove(c, provider)}>
                    Unlink
                  </Button>
                )
              }
            >
              <div className="row">
                <strong>{c.method_type === 'oauth' ? providerName(c.method_id) : c.method_id}</strong>
                {!c.verified && <Badge tone="danger">Unlinked</Badge>}
              </div>
              <Text as="span" variant="muted" size="sm">
                Linked {formatDate(c.created_at)}
              </Text>
            </ItemRow>
          )
        })}
      </ItemList>
    </>
  )
}
