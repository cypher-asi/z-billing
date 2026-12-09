import { useState, type FormEvent } from 'react'
import { useNavigate } from 'react-router-dom'
import { Text } from '@cypher-asi/zui'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { NewSecretFields, type NewSecretValue } from '@/components/NewSecretFields'
import { PageTitle } from '@/components/PageTitle'
import { signUpWithEmail } from '@/flows/account'
import { useAction } from '@/lib/hooks'
import { newSecretProblem } from '@/lib/newSecret'
import { useSession } from '@/session/useSession'

const EMAIL_PATTERN = /^[^\s@]+@[^\s@]+\.[^\s@]+$/

export function EmailSignUp({ onBack }: { onBack: () => void }) {
  const { signIn } = useSession()
  const navigate = useNavigate()
  const { busy, error, run } = useAction()
  const [email, setEmail] = useState('')
  const [password, setPassword] = useState<NewSecretValue>({ secret: '', confirm: '' })
  const [emailError, setEmailError] = useState<string | null>(null)
  const [passwordError, setPasswordError] = useState<string | null>(null)

  const valid = async () => {
    const badEmail = EMAIL_PATTERN.test(email.trim()) ? null : 'Enter a valid email address.'
    const problem = await newSecretProblem(password.secret, password.confirm, email)
    setEmailError(badEmail)
    setPasswordError(problem)
    return !badEmail && !problem
  }

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const created = await run(async () => ((await valid()) ? signUpWithEmail(email, password.secret) : undefined))
    if (!created) return
    signIn(created, 'email')
    const verifyEmail = created.email_verified === false ? email.trim() : undefined
    navigate('/account', { replace: true, state: { welcome: true, verifyEmail } })
  }

  return (
    <form onSubmit={submit} noValidate>
      <PageTitle>Create an account with email</PageTitle>
      <Text variant="muted">zid keeps your account keys for you; you sign in with email and password.</Text>
      {error && <Alert kind="error">{error}</Alert>}
      <Field label="Email" type="email" autoComplete="email" required value={email} onChange={(e) => setEmail(e.target.value)} error={emailError} />
      <NewSecretFields label="Password" value={password} onChange={setPassword} error={passwordError} />
      <Text variant="muted" size="sm">Your password never leaves this browser (OPAQUE), so zid can't see or recover it.</Text>
      <div className="row">
        <Button type="submit" busy={busy}>
          {busy ? 'Creating account…' : 'Create account'}
        </Button>
        <Button variant="secondary" onClick={onBack} disabled={busy}>
          Back
        </Button>
      </div>
    </form>
  )
}
