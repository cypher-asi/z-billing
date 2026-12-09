import { useState, type FormEvent } from 'react'
import { Link } from 'react-router-dom'
import { Text } from '@cypher-asi/zui'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { signInWithEmail } from '@/flows/account'
import { useAction } from '@/lib/hooks'
import { useSession } from '@/session/useSession'

export function EmailSignInForm({ onSignedIn }: { onSignedIn: () => void }) {
  const { signIn } = useSession()
  const { busy, error, run } = useAction()
  const [email, setEmail] = useState('')
  const [password, setPassword] = useState('')

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const login = await run(() => signInWithEmail(email, password))
    if (login) {
      signIn(login, 'email')
      onSignedIn()
    }
  }

  return (
    <form onSubmit={submit} noValidate>
      {error && <Alert kind="error">{error}</Alert>}
      <Field label="Email" type="email" autoComplete="username" required value={email} onChange={(e) => setEmail(e.target.value)} />
      <Field
        label="Password"
        type="password"
        autoComplete="current-password"
        required
        value={password}
        onChange={(e) => setPassword(e.target.value)}
      />
      <Button type="submit" block busy={busy} disabled={!email || !password}>
        {busy ? 'Signing in…' : 'Sign in'}
      </Button>
      <Text variant="muted" size="sm" className="spaced-top">
        <Link to="/forgot-password" state={{ email: email.trim() }}>
          Forgot your password?
        </Link>
      </Text>
    </form>
  )
}
