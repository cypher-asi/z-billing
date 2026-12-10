import { useState, type FormEvent } from 'react'
import { Select, Text } from '@cypher-asi/zui'
import { inviteMember } from '@/api/namespaces'
import type { Namespace, NamespaceRole } from '@/api/types'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { Section } from '@/components/Section'
import { isAccountId } from '@/lib/format'
import { useAction } from '@/lib/hooks'
import { assignableRoles, inviteErrorText, ROLE_LABELS } from '@/lib/namespaces'
import { useSession } from '@/session/useSession'

interface InviteMemberFormProps {
  namespace: Namespace
  role: NamespaceRole | null
}

/**
 * Invite an account to the namespace. The server answers the same whether
 * or not the account exists, and nobody joins until they accept, so the
 * member list does not change here.
 */
export function InviteMemberForm({ namespace, role }: InviteMemberFormProps) {
  const { call } = useSession()
  const { busy, error, errorCode, run } = useAction()
  const roles = assignableRoles(role)
  const [accountId, setAccountId] = useState('')
  const [newRole, setNewRole] = useState<NamespaceRole>('member')
  const [idError, setIdError] = useState<string | null>(null)
  const [sent, setSent] = useState(false)

  if (roles.length === 0) return null

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    setSent(false)
    const problem = isAccountId(accountId) ? null : 'Enter a zid account ID (it looks like 1fc7ad20-98c9-…).'
    setIdError(problem)
    if (problem) return
    const invite = await run(() => inviteMember(call, namespace.namespace_id, accountId.trim().toLowerCase(), newRole))
    if (!invite) return
    setAccountId('')
    setSent(true)
  }

  return (
    <Section as="form" title="Invite a member" onSubmit={submit} noValidate>
      <Text variant="muted" size="sm">Ask them for the account ID shown on their account page.</Text>
      {error && <Alert kind="error">{inviteErrorText(errorCode, error)}</Alert>}
      {sent && (
        <Alert kind="success">Invite sent. They become a member once they accept it on their Namespaces page.</Alert>
      )}
      <Field
        label="Account ID"
        autoComplete="off"
        spellCheck={false}
        value={accountId}
        onChange={(e) => setAccountId(e.target.value)}
        error={idError}
      />
      <RoleField roles={roles} value={newRole} onChange={setNewRole} />
      <Button type="submit" busy={busy}>
        {busy ? 'Inviting…' : 'Invite member'}
      </Button>
    </Section>
  )
}

interface RoleFieldProps {
  roles: NamespaceRole[]
  value: NamespaceRole
  onChange: (role: NamespaceRole) => void
}

function RoleField({ roles, value, onChange }: RoleFieldProps) {
  return (
    <div className="field">
      <label htmlFor="add-member-role">Role</label>
      <Select id="add-member-role" value={value} onChange={(e) => onChange(e.target.value as NamespaceRole)}>
        {roles.map((r) => (
          <option key={r} value={r}>
            {ROLE_LABELS[r]}
          </option>
        ))}
      </Select>
      <span className="hint">Admins can invite and remove members. Only the owner can rename or delete the namespace.</span>
    </div>
  )
}
