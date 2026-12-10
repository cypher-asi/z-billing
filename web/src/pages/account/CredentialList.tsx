import { useState } from 'react'
import { Text } from '@cypher-asi/zui'
import { ActionError } from '@/components/ActionError'
import { Badge } from '@/components/Badge'
import { Button } from '@/components/Button'
import { ItemList, ItemRow } from '@/components/ItemList'
import { errorCode } from '@/api/client'
import { removeCredential, setPrimaryCredential } from '@/api/zid'
import type { Credential } from '@/api/types'
import {
  credentialActionError,
  credentialKey,
  credentialKind,
  credentialLabel,
  credentialPathId,
  removalQuestion,
  verificationSummary,
} from '@/lib/credentials'
import { formatDate } from '@/lib/format'
import { useSession } from '@/session/useSession'

interface CredentialListProps {
  credentials: Credential[]
  /** Reload the list after a change, or when it turned out stale. */
  onChanged: () => void
}

/**
 * Every sign-in method, with make-primary and remove actions. Both need a
 * recent sign-in: the server's 401 REAUTH_REQUIRED offers to sign in again
 * and come back here (ActionError).
 */
export function CredentialList({ credentials, onChanged }: CredentialListProps) {
  const { call } = useSession()
  const [busyKey, setBusyKey] = useState<string | null>(null)
  const [failure, setFailure] = useState<{ message: string; code: string | null } | null>(null)

  const act = async (credential: Credential, action: (methodId: string) => Promise<unknown>) => {
    const methodId = credentialPathId(credential)
    if (methodId === null) return
    setBusyKey(credentialKey(credential))
    setFailure(null)
    try {
      await action(methodId)
      onChanged()
    } catch (e) {
      const { message, gone } = credentialActionError(e)
      setFailure({ message, code: errorCode(e) })
      if (gone) onChanged()
    } finally {
      setBusyKey(null)
    }
  }

  const remove = (credential: Credential) => {
    if (!window.confirm(removalQuestion(credential))) return
    void act(credential, (id) => removeCredential(call, credential.method_type, id))
  }

  const makePrimary = (credential: Credential) =>
    act(credential, (id) => setPrimaryCredential(call, credential.method_type, id))

  if (credentials.length === 0) return <Text variant="muted">No sign-in methods are listed for this account.</Text>
  return (
    <>
      <ActionError error={failure?.message ?? null} code={failure?.code ?? null} />
      <ItemList>
        {credentials.map((c) => (
          <CredentialRow
            key={credentialKey(c)}
            credential={c}
            busy={busyKey === credentialKey(c)}
            disabled={busyKey !== null}
            onRemove={() => remove(c)}
            onMakePrimary={() => makePrimary(c)}
          />
        ))}
      </ItemList>
    </>
  )
}

interface CredentialRowProps {
  credential: Credential
  busy: boolean
  disabled: boolean
  onRemove: () => void
  onMakePrimary: () => void
}

function CredentialRow({ credential, busy, disabled, onRemove, onMakePrimary }: CredentialRowProps) {
  const label = credentialLabel(credential)
  const actionable = credentialPathId(credential) !== null
  const canBePrimary = actionable && credential.verified && !credential.primary
  const actions = actionable && (
    <>
      {canBePrimary && (
        <Button variant="secondary" size="sm" busy={busy} disabled={disabled} aria-label={`Make ${label} primary`} onClick={onMakePrimary}>
          Make primary
        </Button>
      )}
      <Button variant="danger" size="sm" busy={busy} disabled={disabled} aria-label={`Remove ${label}`} onClick={onRemove}>
        Remove
      </Button>
    </>
  )
  return (
    <ItemRow actions={actions}>
      <div className="row">
        <strong title={credential.method_id}>{label}</strong>
        {credential.primary && <Badge tone="accent">Primary</Badge>}
        {!credential.verified && <UnverifiedBadge credential={credential} />}
      </div>
      <Text as="span" variant="muted" size="sm">
        {credentialKind(credential)} · Added {formatDate(credential.created_at)}
        {credential.last_used_at && ` · Last used ${formatDate(credential.last_used_at)}`}
      </Text>
      <Text as="div" variant="muted" size="sm">
        {verificationSummary(credential)}
      </Text>
    </ItemRow>
  )
}

function UnverifiedBadge({ credential }: { credential: Credential }) {
  return <Badge tone="danger">{credential.method_type === 'oauth' ? 'Unlinked' : 'Not verified'}</Badge>
}
