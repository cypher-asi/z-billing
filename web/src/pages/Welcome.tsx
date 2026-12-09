import { Link, Navigate } from 'react-router-dom'
import { Layout } from '@/components/Layout'
import { useSession } from '@/session/useSession'

export function Welcome() {
  const { session } = useSession()
  if (session) return <Navigate to="/account" replace />
  return (
    <Layout narrow>
      <h1>Your zid account</h1>
      <p className="muted">
        One identity for zero.tech apps. Keep your keys on your own devices, or let zid manage them behind an email and
        password.
      </p>
      <div className="stack">
        <Link to="/signup" className="btn btn-primary btn-block">
          Create an account
        </Link>
        <Link to="/signin" className="btn btn-secondary btn-block">
          Sign in
        </Link>
      </div>
    </Layout>
  )
}
