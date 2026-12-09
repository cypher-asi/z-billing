import { useState, type FormEvent } from 'react'
import { ActionError } from '@/components/ActionError'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { NewSecretFields, type NewSecretValue } from '@/components/NewSecretFields'
import { Section } from '@/components/Section'
import { addEmailSignIn } from '@/flows/account'
import { useAction } from '@/lib/hooks'
import { newSecretProblem } from '@/lib/newSecret'
import { useSession } from '@/session/useSession'

interface AddEmailFormProps {
  /** Called with the address the confirmation link was sent to. */
  onAdded: (email: string) => void
  onCancel: () => void
}

export function AddEmailForm({ onAdded, onCancel }: AddEmailFormProps) {
  const { call } = useSession()
  const { busy, error, errorCode, run } = useAction()
  const [email, setEmail] = useState('')
  const [password, setPassword] = useState<NewSecretValue>({ secret: '', confirm: '' })
  const [passwordError, setPasswordError] = useState<string | null>(null)

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const added = await run(async () => {
      const problem = await newSecretProblem(password.secret, password.confirm, email)
      setPasswordError(problem)
      return problem ? undefined : addEmailSignIn(call, email, password.secret)
    })
    if (added) onAdded(email.trim())
  }

  return (
    <Section as="form" title="Add email sign-in" level={3} onSubmit={submit} noValidate>
      <ActionError error={error} code={errorCode} />
      <Field label="Email" type="email" autoComplete="email" required value={email} onChange={(e) => setEmail(e.target.value)} />
      <NewSecretFields label="Password" value={password} onChange={setPassword} error={passwordError} />
      <div className="row">
        <Button type="submit" busy={busy} disabled={!email}>
          {busy ? 'Adding…' : 'Add email'}
        </Button>
        <Button variant="secondary" onClick={onCancel} disabled={busy}>
          Cancel
        </Button>
      </div>
    </Section>
  )
}
