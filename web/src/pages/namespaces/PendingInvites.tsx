import { useState } from 'react'
import { Text } from '@cypher-asi/zui'
import { acceptInvite, declineInvite, listInvites } from '@/api/namespaces'
import type { NamespaceInvite } from '@/api/types'
import { Alert } from '@/components/Alert'
import { AsyncView } from '@/components/AsyncView'
import { Badge } from '@/components/Badge'
import { Button } from '@/components/Button'
import { ItemList, ItemRow } from '@/components/ItemList'
import { Section } from '@/components/Section'
import { formatDate, shortId } from '@/lib/format'
import { useAction, useLoad } from '@/lib/hooks'
import { inviteActionErrorText, inviteNamespaceLabel, ROLE_LABELS } from '@/lib/namespaces'
import { useSession } from '@/session/useSession'

interface PendingInvitesProps {
  /** Called after an invite is accepted, so the namespace list shows the new one. */
  onAccepted: () => void
}

/**
 * The signed-in account's pending namespace invites, each with Accept and
 * Decline. Renders nothing while loading or when there is nothing to show,
 * so the page is unchanged for people without invites.
 */
export function PendingInvites({ onAccepted }: PendingInvitesProps) {
  const { call } = useSession()
  const [state, reload] = useLoad(() => listInvites(call), [call])
  const { busy, error, errorCode, run } = useAction()
  const [notice, setNotice] = useState<string | null>(null)

  const accept = async (invite: NamespaceInvite) => {
    setNotice(null)
    const member = await run(() => acceptInvite(call, invite.namespace_id))
    reload()
    if (!member) return
    setNotice(`You joined “${inviteNamespaceLabel(invite)}” as ${ROLE_LABELS[member.role]}.`)
    onAccepted()
  }

  const decline = async (invite: NamespaceInvite) => {
    if (!window.confirm(`Decline the invite to “${inviteNamespaceLabel(invite)}”?`)) return
    setNotice(null)
    const done = await run(async () => (await declineInvite(call, invite.namespace_id), true))
    reload()
    if (done) setNotice('Invite declined.')
  }

  if (state.status === 'loading') return null
  if (state.status === 'ready' && state.data.length === 0 && !notice && !error) return null

  return (
    <Section title="Pending invites">
      {error && <Alert kind="error">{inviteActionErrorText(errorCode, error)}</Alert>}
      {notice && <Alert kind="success">{notice}</Alert>}
      <AsyncView state={state} onRetry={reload}>
        {(invites) =>
          invites.length === 0 ? (
            <Text variant="muted">No more pending invites.</Text>
          ) : (
            <ItemList>
              {invites.map((invite) => (
                <InviteRow key={invite.namespace_id} invite={invite} busy={busy} onAccept={accept} onDecline={decline} />
              ))}
            </ItemList>
          )
        }
      </AsyncView>
    </Section>
  )
}

interface InviteRowProps {
  invite: NamespaceInvite
  busy: boolean
  onAccept: (invite: NamespaceInvite) => void
  onDecline: (invite: NamespaceInvite) => void
}

function InviteRow({ invite, busy, onAccept, onDecline }: InviteRowProps) {
  const label = inviteNamespaceLabel(invite)
  return (
    <ItemRow
      actions={
        <>
          <Button size="sm" busy={busy} aria-label={`Accept invite to ${label}`} onClick={() => onAccept(invite)}>
            Accept
          </Button>
          <Button
            variant="secondary"
            size="sm"
            busy={busy}
            aria-label={`Decline invite to ${label}`}
            onClick={() => onDecline(invite)}
          >
            Decline
          </Button>
        </>
      }
    >
      <div className="row">
        <strong>{label}</strong>
        <Badge>{ROLE_LABELS[invite.role]}</Badge>
      </div>
      <Text as="span" variant="muted" size="sm">
        Invited by {shortId(invite.invited_by)} · Expires {formatDate(invite.expires_at)}
      </Text>
    </ItemRow>
  )
}
