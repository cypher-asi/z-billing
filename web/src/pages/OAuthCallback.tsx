import { useEffect, useRef, useState } from 'react'
import { Link, useNavigate, useParams } from 'react-router-dom'
import { errorMessage } from '@/api/client'
import { Alert } from '@/components/Alert'
import { Layout } from '@/components/Layout'
import { Loading } from '@/components/Loading'
import { completeOAuthLink, completeOAuthSignIn } from '@/flows/oauth'
import { providerName } from '@/lib/format'
import { checkOAuthCallback, takePendingOAuth } from '@/lib/oauthState'
import { useSession } from '@/session/useSession'

type View = { status: 'working' } | { status: 'error'; error: string; purpose: 'signin' | 'link' }

/**
 * /oauth/:provider/callback: where Google, X and Epic Games send the browser
 * back. Checks the response against the flow this tab started before any
 * request, then signs in or links the account.
 */
export function OAuthCallback() {
  const { provider } = useParams()
  const view = useOAuthCallback(provider)

  return (
    <Layout narrow>
      <h1>Continuing with {providerName(provider ?? '')}</h1>
      {view.status === 'working' ? (
        <Loading label="Finishing up…" />
      ) : (
        <>
          <Alert kind="error">{view.error}</Alert>
          <Link to={view.purpose === 'link' ? '/account' : '/signin'} className="btn btn-secondary">
            {view.purpose === 'link' ? 'Back to your account' : 'Back to sign in'}
          </Link>
        </>
      )}
    </Layout>
  )
}

/** Check the provider's answer once, then sign in or link; the view to show meanwhile. */
function useOAuthCallback(provider: string | undefined): View {
  const { session, signIn, call } = useSession()
  const navigate = useNavigate()
  const [view, setView] = useState<View>({ status: 'working' })
  // The flow is single-use: StrictMode's second effect run must not retry it.
  const started = useRef(false)

  useEffect(() => {
    if (started.current) return
    started.current = true
    const params = new URLSearchParams(window.location.search)
    // Keep the code and state out of the address bar and history.
    window.history.replaceState(null, '', window.location.pathname)
    const check = checkOAuthCallback(provider, params, takePendingOAuth(sessionStorage), Date.now())
    if (!check.ok) {
      setView({ status: 'error', error: check.error, purpose: session ? 'link' : 'signin' })
      return
    }
    const { pending, code } = check
    const finish = async () => {
      if (pending.purpose === 'signin') {
        signIn(await completeOAuthSignIn(pending, code), 'oauth')
        navigate(pending.returnTo, { replace: true })
        return
      }
      if (!session) throw new Error('Your session ended before the account was linked. Sign in and try again.')
      await completeOAuthLink(call, pending, code)
      navigate('/account', { replace: true, state: { linked: providerName(pending.provider) } })
    }
    finish().catch((error: unknown) =>
      setView({ status: 'error', error: errorMessage(error), purpose: pending.purpose }),
    )
  }, [provider, session, signIn, call, navigate])

  return view
}
