import { useState, type FormEvent } from 'react'
import { useNavigate } from 'react-router-dom'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { NewSecretFields, type NewSecretValue } from '@/components/NewSecretFields'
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

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const badEmail = EMAIL_PATTERN.test(email.trim()) ? null : 'Enter a valid email address.'
    setEmailError(badEmail)
    const created = await run(async () => {
      const problem = await newSecretProblem(password.secret, password.confirm, email)
      setPasswordError(problem)
      if (badEmail || problem) return undefined
      return signUpWithEmail(email, password.secret)
    })
    if (created) {
      signIn(created, 'email')
      navigate('/account', { replace: true, state: { welcome: true } })
    }
  }

  return (
    <form onSubmit={submit} noValidate>
      <h1>Create an account with email</h1>
      <p className="muted">zid keeps your account keys for you. You sign in with your email and password.</p>
      {error && <Alert kind="error">{error}</Alert>}
      <Field
        label="Email"
        type="email"
        autoComplete="email"
        required
        value={email}
        onChange={(e) => setEmail(e.target.value)}
        error={emailError}
      />
      <NewSecretFields label="Password" value={password} onChange={setPassword} error={passwordError} />
      <p className="muted small">
        Your password never leaves this browser: zid uses the OPAQUE protocol, so we can't see or recover it. Keep it
        safe.
      </p>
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
