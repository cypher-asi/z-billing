import { useState } from 'react'
import { Link, Navigate, useLocation, useNavigate } from 'react-router-dom'
import { Text } from '@cypher-asi/zui'
import { Alert } from '@/components/Alert'
import { ButtonLink } from '@/components/ButtonLink'
import { AuthLayout } from '@/components/AuthLayout'
import { OAuthSection } from '@/components/OAuthSection'
import { PageTitle } from '@/components/PageTitle'
import { Tabs, type TabItem } from '@/components/Tabs'
import { loadVault, vaultSummary } from '@/session/storage'
import { useSession } from '@/session/useSession'
import { DeviceSignInForm } from './DeviceSignInForm'
import { EmailSignInForm } from './EmailSignInForm'
import { WalletSignInForm } from './WalletSignInForm'

type Tab = 'device' | 'email' | 'wallet'

const TABS: TabItem<Tab>[] = [
  { id: 'device', label: 'Keys on this device' },
  { id: 'email', label: 'Email' },
  { id: 'wallet', label: 'Wallet' },
]

export function SignIn() {
  const { session } = useSession()
  const navigate = useNavigate()
  const location = useLocation()
  const [vault] = useState(() => loadVault())
  const summary = vaultSummary(vault)
  const [tab, setTab] = useState<Tab>(summary ? 'device' : 'email')
  const navState = location.state as { from?: string; reauth?: boolean } | null
  const from = navState?.from ?? '/account'
  // Re-authentication (e.g. before an upgrade): a signed-in visitor stays.
  const reauth = navState?.reauth === true

  // Only an already signed-in visitor is sent on; a sign-in made here
  // navigates itself (wallet sign-up goes to the welcome page instead).
  const [signedInOnArrival] = useState(() => session !== null && !reauth)
  if (signedInOnArrival) return <Navigate to={from} replace />
  const done = () => navigate(from, { replace: true })

  return (
    <AuthLayout>
      <PageTitle>{reauth ? 'Sign in again' : 'Sign in'}</PageTitle>
      {reauth && (
        <Alert kind="info">
          To confirm it is you, sign in again with any of your sign-in methods. Then you have 5 minutes to finish.
        </Alert>
      )}
      <Tabs label="Sign-in method" tabs={TABS} selected={tab} onSelect={setTab}>
        {tab === 'email' && <EmailSignInForm onSignedIn={done} />}
        {tab === 'wallet' && <WalletSignInForm onSignedIn={done} />}
        {tab === 'device' &&
          (vault && summary ? (
            <DeviceSignInForm vault={vault} summary={summary} onSignedIn={done} />
          ) : (
            <NoDeviceKeys />
          ))}
      </Tabs>
      <OtherWays from={from} showRecover={summary !== null} />
    </AuthLayout>
  )
}

function NoDeviceKeys() {
  return (
    <div className="stack">
      <Text variant="muted">This browser has no account keys yet.</Text>
      <ButtonLink to="/join" variant="secondary" block>
        Add this browser to my account
      </ButtonLink>
      <ButtonLink to="/recover" variant="secondary" block>
        Recover with recovery phrases
      </ButtonLink>
    </div>
  )
}

/** OAuth providers and links to the other ways in. */
function OtherWays({ from, showRecover }: { from: string; showRecover: boolean }) {
  return (
    <>
      <OAuthSection title="Or continue with" returnTo={from} />
      <Text variant="muted" size="sm">
        New to zid? <Link to="/signup">Create an account</Link>
        {showRecover && (
          <>
            {' · '}
            <Link to="/recover">Lost your passphrase?</Link>
          </>
        )}
      </Text>
    </>
  )
}
