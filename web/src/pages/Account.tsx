import { useState } from 'react'
import { useLocation } from 'react-router-dom'
import { Alert } from '@/components/Alert'
import { Layout } from '@/components/Layout'
import { PageColumn } from '@/components/PageGrid'
import { PageTitle } from '@/components/PageTitle'
import { tokenSubject } from '@/lib/jwt'
import { loadVault, vaultSummary } from '@/session/storage'
import { useSession } from '@/session/useSession'
import { PasswordCard } from './account/PasswordCard'
import { ProfilePanel } from './account/ProfilePanel'
import { SessionCard } from './account/SessionCard'
import { SignInMethods } from './account/SignInMethods'
import { ThisDevice } from './account/ThisDevice'
import { UpgradeOffer } from './account/UpgradeOffer'

export function Account() {
  const { session } = useSession()
  const location = useLocation()
  const navState = location.state as {
    welcome?: boolean
    linked?: string
    verifyEmail?: string
    upgraded?: boolean
  } | null
  const welcome = navState?.welcome === true
  const upgraded = navState?.upgraded === true
  const verifyEmail = typeof navState?.verifyEmail === 'string' ? navState.verifyEmail : null
  const linked = typeof navState?.linked === 'string' ? navState.linked : null
  const [vault] = useState(() => loadVault())
  const summary = vaultSummary(vault)
  const identityId = session ? tokenSubject(session.accessToken) : null
  const ownsVault = vault && summary && summary.identity_id === identityId

  return (
    <Layout>
      <PageTitle>Your account</PageTitle>
      {welcome && (
        <Alert kind="success">
          Welcome to zid. Your account is ready.
          {verifyEmail && ` We emailed a link to ${verifyEmail}: open it to verify your address.`}
        </Alert>
      )}
      {linked && <Alert kind="success">Your {linked} account is linked. You can now sign in with it.</Alert>}
      {upgraded && (
        <Alert kind="success">
          Your account is now self-custody: only your keys can sign for it. This browser is your first device; keep your
          recovery phrases safe.
        </Alert>
      )}
      <div className="account-layout">
        <ProfilePanel />
        <div className="account-panels">
          <div className="account-grid">
            <PageColumn>
              <SessionCard />
            </PageColumn>
            <PageColumn>
              <SignInMethods />
            </PageColumn>
            <PageColumn>
              <PasswordCard />
              {ownsVault && <ThisDevice summary={summary} />}
              <UpgradeOffer />
            </PageColumn>
          </div>
        </div>
      </div>
    </Layout>
  )
}
