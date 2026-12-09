import { useNavigate } from 'react-router-dom'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { formatDate } from '@/lib/format'
import { useAction } from '@/lib/hooks'
import { useSession } from '@/session/useSession'

const METHOD_LABELS = {
  device: 'keys on this device',
  email: 'email and password',
  oauth: 'a connected account',
  wallet: 'a wallet',
} as const

export function SessionCard() {
  const { session, signOut, signOutEverywhere } = useSession()
  const navigate = useNavigate()
  const { busy, error, run } = useAction()
  if (!session) return null

  const everywhere = async () => {
    if (!window.confirm('Sign out on every device, including this one?')) return
    const ok = await run(async () => {
      await signOutEverywhere()
      return true
    })
    if (ok) navigate('/signin')
  }

  const here = async () => {
    await signOut()
    navigate('/signin')
  }

  return (
    <section className="card" aria-labelledby="session-title">
      <h2 id="session-title">Session</h2>
      <p>
        Signed in with {METHOD_LABELS[session.method]}. Access renews automatically; it is valid until{' '}
        {formatDate(new Date(session.expiresAt).toISOString())} unless renewed.
      </p>
      {error && <Alert kind="error">{error}</Alert>}
      <div className="row">
        <Button variant="secondary" onClick={here}>
          Sign out
        </Button>
        <Button variant="danger" busy={busy} onClick={everywhere}>
          Sign out everywhere
        </Button>
      </div>
    </section>
  )
}
