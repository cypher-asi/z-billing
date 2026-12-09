import { useState, type FormEvent } from 'react'
import { createNamespace } from '@/api/namespaces'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { useAction } from '@/lib/hooks'
import { NAME_MAX, namespaceNameProblem } from '@/lib/namespaces'
import { useSession } from '@/session/useSession'

export function CreateNamespaceForm({ onCreated }: { onCreated: () => void }) {
  const { call } = useSession()
  const { busy, error, run } = useAction()
  const [name, setName] = useState('')
  const [nameError, setNameError] = useState<string | null>(null)
  const [created, setCreated] = useState<string | null>(null)

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    setCreated(null)
    const problem = namespaceNameProblem(name)
    setNameError(problem)
    if (problem) return
    const namespace = await run(() => createNamespace(call, name.trim()))
    if (!namespace) return
    setName('')
    setCreated(namespace.name)
    onCreated()
  }

  return (
    <form className="card" onSubmit={submit} noValidate aria-labelledby="create-ns-title">
      <h2 id="create-ns-title">Create a namespace</h2>
      {error && <Alert kind="error">{error}</Alert>}
      {created && <Alert kind="success">Namespace “{created}” created. You are its owner.</Alert>}
      <Field
        label="Name"
        required
        maxLength={NAME_MAX}
        value={name}
        onChange={(e) => setName(e.target.value)}
        error={nameError}
      />
      <Button type="submit" busy={busy}>
        {busy ? 'Creating…' : 'Create namespace'}
      </Button>
    </form>
  )
}
