import { useState } from 'react'
import { useLocation } from 'react-router-dom'
import { Alert } from '@/components/Alert'
import { Layout } from '@/components/Layout'
import { tokenSubject } from '@/lib/jwt'
import { loadVault, vaultSummary } from '@/session/storage'
import { useSession } from '@/session/useSession'
import { Overview } from './account/Overview'
import { SessionCard } from './account/SessionCard'
import { SignInMethods } from './account/SignInMethods'
import { ThisDevice } from './account/ThisDevice'

export function Account() {
  const { session } = useSession()
  const location = useLocation()
  const welcome = (location.state as { welcome?: boolean } | null)?.welcome === true
  const [vault] = useState(() => loadVault())
  const summary = vaultSummary(vault)
  const identityId = session ? tokenSubject(session.accessToken) : null
  const ownsVault = vault && summary && summary.identity_id === identityId

  return (
    <Layout>
      <h1>Your account</h1>
      {welcome && <Alert kind="success">Welcome to zid. Your account is ready.</Alert>}
      <Overview />
      <SignInMethods />
      {ownsVault && <ThisDevice vault={vault} summary={summary} />}
      <SessionCard />
    </Layout>
  )
}
