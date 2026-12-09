import { useState, type FormEvent } from 'react'
import { Select, Text } from '@cypher-asi/zui'
import { addMember } from '@/api/namespaces'
import type { Namespace, NamespaceRole } from '@/api/types'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { Section } from '@/components/Section'
import { isAccountId } from '@/lib/format'
import { useAction } from '@/lib/hooks'
import { assignableRoles, ROLE_LABELS } from '@/lib/namespaces'
import { useSession } from '@/session/useSession'

interface AddMemberFormProps {
  namespace: Namespace
  role: NamespaceRole | null
  onAdded: () => void
}

export function AddMemberForm({ namespace, role, onAdded }: AddMemberFormProps) {
  const { call } = useSession()
  const { busy, error, run } = useAction()
  const roles = assignableRoles(role)
  const [accountId, setAccountId] = useState('')
  const [newRole, setNewRole] = useState<NamespaceRole>('member')
  const [idError, setIdError] = useState<string | null>(null)
  const [added, setAdded] = useState(false)

  if (roles.length === 0) return null

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    setAdded(false)
    const problem = isAccountId(accountId) ? null : 'Enter a zid account ID (it looks like 1fc7ad20-98c9-…).'
    setIdError(problem)
    if (problem) return
    const member = await run(() => addMember(call, namespace.namespace_id, accountId.trim().toLowerCase(), newRole))
    if (!member) return
    setAccountId('')
    setAdded(true)
    onAdded()
  }

  return (
    <Section as="form" title="Add a member" onSubmit={submit} noValidate>
      <Text variant="muted" size="sm">Ask them for the account ID shown on their account page.</Text>
      {error && <Alert kind="error">{error}</Alert>}
      {added && <Alert kind="success">Member added.</Alert>}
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
        {busy ? 'Adding…' : 'Add member'}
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
      <span className="hint">Admins can add and remove members. Only the owner can rename or delete the namespace.</span>
    </div>
  )
}
