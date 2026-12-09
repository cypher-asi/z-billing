import { useEffect, useState, type FormEvent } from 'react'
import { Text } from '@cypher-asi/zui'
import { errorCode } from '@/api/client'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { ButtonLink } from '@/components/ButtonLink'
import { AuthLayout } from '@/components/AuthLayout'
import { NewSecretFields, type NewSecretValue } from '@/components/NewSecretFields'
import { PageTitle } from '@/components/PageTitle'
import { resetPassword } from '@/flows/password'
import { useAction } from '@/lib/hooks'
import { forgetLinkToken, linkToken } from '@/lib/linkToken'
import { newSecretProblem } from '@/lib/newSecret'
import { useSession } from '@/session/useSession'

type View = { status: 'form'; token: string } | { status: 'invalid'; missing: boolean } | { status: 'done' }

/** /reset-password?token=…: choose a new password from an emailed link. */
export function ResetPassword() {
  const [view, setView] = useState<View>(() => {
    const token = linkToken(window.location.search)
    return token ? { status: 'form', token } : { status: 'invalid', missing: true }
  })

  useEffect(() => {
    forgetLinkToken()
  }, [])

  return (
    <AuthLayout>
      <PageTitle>Choose a new password</PageTitle>
      {view.status === 'form' && (
        <ResetForm
          token={view.token}
          onInvalid={() => setView({ status: 'invalid', missing: false })}
          onDone={() => setView({ status: 'done' })}
        />
      )}
      {view.status === 'invalid' && <InvalidLink missing={view.missing} />}
      {view.status === 'done' && <Done />}
    </AuthLayout>
  )
}

interface ResetFormProps {
  token: string
  onInvalid: () => void
  onDone: () => void
}

function ResetForm({ token, onInvalid, onDone }: ResetFormProps) {
  const { session, signOut } = useSession()
  const { busy, error, run } = useAction()
  const [password, setPassword] = useState<NewSecretValue>({ secret: '', confirm: '' })
  const [passwordError, setPasswordError] = useState<string | null>(null)

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const outcome = await run(async () => {
      const problem = await newSecretProblem(password.secret, password.confirm)
      setPasswordError(problem)
      if (problem) return 'retry'
      try {
        await resetPassword(token, password.secret)
      } catch (e) {
        if (errorCode(e) === 'INVALID_TOKEN') return 'invalid'
        throw e
      }
      return 'done'
    })
    if (outcome === 'invalid') onInvalid()
    if (outcome !== 'done') return
    // The server ended every session of the account; drop this browser's too.
    if (session) await signOut()
    onDone()
  }

  return (
    <form onSubmit={submit} noValidate>
      {error && <Alert kind="error">{error}</Alert>}
      <NewSecretFields label="New password" value={password} onChange={setPassword} error={passwordError} />
      <Text variant="muted" size="sm">Your password never leaves this browser. Every device will be signed out.</Text>
      <Button type="submit" block busy={busy} disabled={!password.secret}>
        {busy ? 'Saving…' : 'Save new password'}
      </Button>
    </form>
  )
}

function InvalidLink({ missing }: { missing: boolean }) {
  return (
    <div className="stack">
      <Alert kind="error">
        {missing
          ? 'This link is incomplete. Open it again from the email, or ask for a new one.'
          : 'This link is invalid, has expired or was already used. Reset links work once, for 30 minutes.'}
      </Alert>
      <ButtonLink to="/forgot-password">
        Get a new reset link
      </ButtonLink>
    </div>
  )
}

function Done() {
  return (
    <div className="stack">
      <Alert kind="success">Your password is changed. Every session of your account was signed out.</Alert>
      <ButtonLink to="/signin">
        Sign in with your new password
      </ButtonLink>
    </div>
  )
}
