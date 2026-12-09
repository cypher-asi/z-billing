import { AsyncView } from '@/components/AsyncView'
import { Layout } from '@/components/Layout'
import { getHealth, getJwks, getReadiness, introspect } from '@/api/zid'
import { formatDate } from '@/lib/format'
import { useLoad } from '@/lib/hooks'
import { decodeJwtClaims } from '@/lib/jwt'
import { useSession } from '@/session/useSession'

/** Diagnostics: service health and, when signed in, the current token. */
export function Status() {
  const [health, reloadHealth] = useLoad(() => Promise.all([getHealth(), getReadiness()]), [])
  const [jwks, reloadJwks] = useLoad(() => getJwks(), [])

  return (
    <Layout>
      <h1>Service status</h1>
      <section className="card" aria-labelledby="health-title">
        <h2 id="health-title">Health</h2>
        <AsyncView state={health} onRetry={reloadHealth}>
          {([live, ready]) => (
            <dl className="facts">
              <dt>Server</dt>
              <dd>
                {live.status} (version {live.version})
              </dd>
              <dt>Readiness</dt>
              <dd>
                {ready.status}, database {ready.database}
              </dd>
              <dt>Checked</dt>
              <dd>{formatDate(live.timestamp)}</dd>
            </dl>
          )}
        </AsyncView>
      </section>
      <section className="card" aria-labelledby="jwks-title">
        <h2 id="jwks-title">Token signing keys</h2>
        <p className="muted small">
          Published at <code>/.well-known/jwks.json</code> for services that verify zid access tokens.
        </p>
        <AsyncView state={jwks} onRetry={reloadJwks}>
          {(data) => <pre className="json">{JSON.stringify(data, null, 2)}</pre>}
        </AsyncView>
      </section>
      <TokenCard />
    </Layout>
  )
}

function TokenCard() {
  const { session, call } = useSession()
  const [state, reload] = useLoad(
    () => (session ? introspect(call, session.accessToken) : Promise.resolve(null)),
    [session?.accessToken],
  )
  if (!session) return null
  return (
    <section className="card" aria-labelledby="token-title">
      <h2 id="token-title">Current access token</h2>
      <h3>Claims</h3>
      <pre className="json">{JSON.stringify(decodeJwtClaims(session.accessToken), null, 2)}</pre>
      <h3>Server introspection</h3>
      <AsyncView state={state} onRetry={reload}>
        {(data) => <pre className="json">{JSON.stringify(data, null, 2)}</pre>}
      </AsyncView>
    </section>
  )
}
