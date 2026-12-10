import { useState, type FormEvent } from 'react'
import { Text } from '@cypher-asi/zui'
import { deactivateNamespace, deleteNamespace, reactivateNamespace, renameNamespace } from '@/api/namespaces'
import type { Namespace } from '@/api/types'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { Section } from '@/components/Section'
import { useAction } from '@/lib/hooks'
import { isPersonalNamespace, NAME_MAX, namespaceNameProblem } from '@/lib/namespaces'
import { useSession } from '@/session/useSession'

interface NamespaceSettingsProps {
  namespace: Namespace
  /** Null while deactivated (members are not listed then). */
  memberCount: number | null
  /** The namespace this session signed in to; kept active from here. */
  isDefault: boolean
  onChanged: () => void
  onDeleted: () => void
}

/** Owner-only settings: rename, deactivate or reactivate, delete. */
export function NamespaceSettings({ namespace, memberCount, isDefault, onChanged, onDeleted }: NamespaceSettingsProps) {
  const { call } = useSession()
  const { busy, error, run } = useAction()
  const id = namespace.namespace_id

  const toggleActive = async () => {
    if (namespace.active && !window.confirm(`Deactivate “${namespace.name}”? Members can't be changed until you reactivate it.`)) return
    await run(() => (namespace.active ? deactivateNamespace(call, id) : reactivateNamespace(call, id)))
    onChanged()
  }

  const remove = async () => {
    if (!window.confirm(`Delete “${namespace.name}” for good? This cannot be undone.`)) return
    const done = await run(async () => (await deleteNamespace(call, id), true))
    if (done) onDeleted()
  }

  const canDelete = namespace.active && memberCount !== null && memberCount <= 1 && !isDefault
  const locked = lockedReason(namespace, isDefault)

  return (
    <Section title="Settings" tone="danger">
      <RenameForm namespace={namespace} onRenamed={onChanged} />
      {error && <Alert kind="error">{error}</Alert>}
      {locked ? (
        <Text variant="muted" size="sm">{locked}</Text>
      ) : (
        <div className="row">
          <Button variant={namespace.active ? 'danger' : 'secondary'} busy={busy} onClick={toggleActive}>
            {namespace.active ? 'Deactivate' : 'Reactivate'}
          </Button>
          {canDelete && (
            <Button variant="danger" busy={busy} onClick={remove}>
              Delete namespace
            </Button>
          )}
        </div>
      )}
      {!locked && namespace.active && !canDelete && (
        <Text variant="muted" size="sm">Remove the other members before deleting this namespace.</Text>
      )}
      {!locked && !namespace.active && (
        <Text variant="muted" size="sm">Reactivate the namespace to delete it.</Text>
      )}
    </Section>
  )
}

/** Why deactivate and delete are not offered, or null when they are. */
function lockedReason(namespace: Namespace, isDefault: boolean): string | null {
  if (isPersonalNamespace(namespace)) return "This is your personal namespace, so it can't be deactivated or deleted."
  if (isDefault) return "This is your default namespace, so it can't be deactivated or deleted here."
  return null
}

function RenameForm({ namespace, onRenamed }: { namespace: Namespace; onRenamed: () => void }) {
  const { call } = useSession()
  const { busy, error, run } = useAction()
  const [name, setName] = useState(namespace.name)
  const [nameError, setNameError] = useState<string | null>(null)

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const problem = namespaceNameProblem(name)
    setNameError(problem)
    if (problem) return
    const renamed = await run(() => renameNamespace(call, namespace.namespace_id, name.trim()))
    if (renamed) onRenamed()
  }

  return (
    <form onSubmit={submit} noValidate>
      {error && <Alert kind="error">{error}</Alert>}
      <Field label="Name" maxLength={NAME_MAX} value={name} onChange={(e) => setName(e.target.value)} error={nameError} />
      <Button type="submit" variant="secondary" busy={busy} disabled={name.trim() === namespace.name}>
        {busy ? 'Saving…' : 'Rename'}
      </Button>
    </form>
  )
}
