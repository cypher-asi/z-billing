import { useState } from 'react'
import { Link } from 'react-router-dom'
import { listMachines } from '@/api/zid'
import { Layout } from '@/components/Layout'
import { useLoad } from '@/lib/hooks'
import { tokenSubject } from '@/lib/jwt'
import { loadVault, vaultSummary } from '@/session/storage'
import { useSession } from '@/session/useSession'
import { ApproveDevice } from './devices/ApproveDevice'
import { DeviceList } from './devices/DeviceList'

export function Devices() {
  const { call, session } = useSession()
  const [state, reload] = useLoad(() => listMachines(call), [call])
  const [vault] = useState(() => loadVault())
  const summary = vaultSummary(vault)
  const identityId = session ? tokenSubject(session.accessToken) : null
  const ownsVault = vault && summary && summary.identity_id === identityId

  return (
    <Layout>
      <h1>Devices</h1>
      <p className="muted">Devices that can sign in to your account. Remove any you no longer use or don't recognise.</p>
      <DeviceList state={state} reload={reload} />
      {ownsVault ? (
        <ApproveDevice vault={vault} summary={summary} onApproved={reload} />
      ) : (
        <section className="card">
          <h2>Add a device</h2>
          <p className="muted">
            Adding devices with their own keys needs an account that keeps its own keys, approved from a browser that
            holds them. Accounts managed by zid sign in on any device with email and password. To move a self-custody
            account onto this browser, use <Link to="/recover">recovery phrases</Link>.
          </p>
        </section>
      )}
    </Layout>
  )
}
