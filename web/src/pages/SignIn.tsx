import { useState } from 'react'
import { Link, Navigate, useLocation, useNavigate } from 'react-router-dom'
import { Layout } from '@/components/Layout'
import { loadVault, vaultSummary } from '@/session/storage'
import { useSession } from '@/session/useSession'
import { DeviceSignInForm } from './DeviceSignInForm'
import { EmailSignInForm } from './EmailSignInForm'

type Tab = 'device' | 'email'

export function SignIn() {
  const { session } = useSession()
  const navigate = useNavigate()
  const location = useLocation()
  const [vault] = useState(() => loadVault())
  const summary = vaultSummary(vault)
  const [tab, setTab] = useState<Tab>(summary ? 'device' : 'email')
  const from = (location.state as { from?: string } | null)?.from ?? '/account'

  if (session) return <Navigate to={from} replace />
  const done = () => navigate(from, { replace: true })

  return (
    <Layout narrow>
      <h1>Sign in</h1>
      <div className="tabs" role="tablist" aria-label="Sign-in method">
        <button type="button" role="tab" className="tab" aria-selected={tab === 'device'} onClick={() => setTab('device')}>
          Keys on this device
        </button>
        <button type="button" role="tab" className="tab" aria-selected={tab === 'email'} onClick={() => setTab('email')}>
          Email
        </button>
      </div>
      <div role="tabpanel">
        {tab === 'email' && <EmailSignInForm onSignedIn={done} />}
        {tab === 'device' && vault && summary && <DeviceSignInForm vault={vault} summary={summary} onSignedIn={done} />}
        {tab === 'device' && !summary && (
          <div className="stack">
            <p className="muted">This browser has no account keys yet.</p>
            <Link to="/join" className="btn btn-secondary btn-block">
              Add this browser to my account
            </Link>
            <Link to="/recover" className="btn btn-secondary btn-block">
              Recover with recovery phrases
            </Link>
          </div>
        )}
      </div>
      <p className="muted small">
        New to zid? <Link to="/signup">Create an account</Link>
        {summary && (
          <>
            {' · '}
            <Link to="/recover">Lost your passphrase?</Link>
          </>
        )}
      </p>
    </Layout>
  )
}
