import { useState, type FormEvent } from 'react'
import { useNavigate } from 'react-router-dom'
import { ActionError } from '@/components/ActionError'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { NewSecretFields, type NewSecretValue } from '@/components/NewSecretFields'
import { changePasswordAndSignIn } from '@/flows/password'
import { useAction } from '@/lib/hooks'
import { newSecretProblem } from '@/lib/newSecret'
import { useSession } from '@/session/useSession'

interface ChangePasswordFormProps {
  email: string
  onDone: () => void
  onCancel: () => void
}

/**
 * Change the password of `email`. The server signs the account out
 * everywhere, so this browser signs straight back in with the new password.
 */
export function ChangePasswordForm({ email, onDone, onCancel }: ChangePasswordFormProps) {
  const { call, signIn, signOut } = useSession()
  const navigate = useNavigate()
  const { busy, error, errorCode, run } = useAction()
  const [current, setCurrent] = useState('')
  const [next, setNext] = useState<NewSecretValue>({ secret: '', confirm: '' })
  const [nextError, setNextError] = useState<string | null>(null)

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const outcome = await run(async () => {
      const problem = await newSecretProblem(next.secret, next.confirm, email)
      setNextError(problem)
      return problem ? null : { login: await changePasswordAndSignIn(call, email, current, next.secret) }
    })
    if (!outcome) return
    if (outcome.login) {
      signIn(outcome.login, 'email')
      return onDone()
    }
    await signOut()
    navigate('/signin')
  }

  return (
    <form onSubmit={submit} noValidate>
      <ActionError error={error} code={errorCode} />
      <Field
        label="Current password"
        type="password"
        autoComplete="current-password"
        required
        value={current}
        onChange={(e) => setCurrent(e.target.value)}
      />
      <NewSecretFields label="New password" value={next} onChange={setNext} error={nextError} />
      <div className="row">
        <Button type="submit" busy={busy} disabled={!current || !next.secret}>
          {busy ? 'Changing…' : 'Change password'}
        </Button>
        <Button variant="secondary" onClick={onCancel} disabled={busy}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
