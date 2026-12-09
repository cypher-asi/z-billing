import { useState, type FormEvent } from 'react'
import { Text } from '@cypher-asi/zui'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { ButtonLink } from '@/components/ButtonLink'
import { Field } from '@/components/Field'
import { NewSecretFields, type NewSecretValue } from '@/components/NewSecretFields'
import { PageTitle } from '@/components/PageTitle'
import { signUpWithEmail } from '@/flows/account'
import { useAction } from '@/lib/hooks'
import { newSecretProblem } from '@/lib/newSecret'

const EMAIL_PATTERN = /^[^\s@]+@[^\s@]+\.[^\s@]+$/

export function EmailSignUp({ onBack }: { onBack: () => void }) {
  const { busy, error, run } = useAction()
  const [email, setEmail] = useState('')
  const [password, setPassword] = useState<NewSecretValue>({ secret: '', confirm: '' })
  const [emailError, setEmailError] = useState<string | null>(null)
  const [passwordError, setPasswordError] = useState<string | null>(null)
  const [sentTo, setSentTo] = useState<string | null>(null)

  const valid = async () => {
    const badEmail = EMAIL_PATTERN.test(email.trim()) ? null : 'Enter a valid email address.'
    const problem = await newSecretProblem(password.secret, password.confirm, email)
    setEmailError(badEmail)
    setPasswordError(problem)
    return !badEmail && !problem
  }

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const started = await run(async () => ((await valid()) ? signUpWithEmail(email, password.secret) : undefined))
    if (started) setSentTo(email.trim())
  }

  if (sentTo) return <CheckYourEmail email={sentTo} />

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

/** The account exists once the emailed link is opened; the server answers the same for every address. */
function CheckYourEmail({ email }: { email: string }) {
  return (
    <div className="stack">
      <PageTitle>Check your email</PageTitle>
      <Alert kind="success">
        We sent an email to <strong>{email}</strong>. Open the link in it within 24 hours, in this browser, to finish
        creating your account, then sign in with your email and password.
      </Alert>
      <Text variant="muted" size="sm">
        If this address already has an account, the email tells you how to sign in instead.
      </Text>
      <ButtonLink to="/signin">Go to sign in</ButtonLink>
    </div>
  )
}
