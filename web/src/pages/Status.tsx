import { Code, Heading, Text } from '@cypher-asi/zui'
import { AsyncView } from '@/components/AsyncView'
import { Fact, Facts } from '@/components/Facts'
import { Layout } from '@/components/Layout'
import { PageColumn, PageGrid } from '@/components/PageGrid'
import { PageTitle } from '@/components/PageTitle'
import { Section } from '@/components/Section'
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
      <PageTitle>Service status</PageTitle>
      <PageGrid>
        <PageColumn>
          <Section title="Health">
            <AsyncView state={health} onRetry={reloadHealth}>
              {([live, ready]) => (
                <Facts>
                  <Fact label="Server">
                    {live.status} (version {live.version})
                  </Fact>
                  <Fact label="Readiness">
                    {ready.status}, database {ready.database}
                  </Fact>
                  <Fact label="Checked">{formatDate(live.timestamp)}</Fact>
                </Facts>
              )}
            </AsyncView>
          </Section>
        </PageColumn>
        <PageColumn>
          <Section title="Token signing keys">
            <Text variant="muted" size="sm">
              Published at <Code>/.well-known/jwks.json</Code> for services that verify zid access tokens.
            </Text>
            <AsyncView state={jwks} onRetry={reloadJwks}>
              {(data) => <pre className="json">{JSON.stringify(data, null, 2)}</pre>}
            </AsyncView>
          </Section>
        </PageColumn>
        <PageColumn>
          <TokenCard />
        </PageColumn>
      </PageGrid>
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
    <Section title="Current access token">
      <Heading level={3}>Claims</Heading>
      <pre className="json">{JSON.stringify(decodeJwtClaims(session.accessToken), null, 2)}</pre>
      <Heading level={3}>Server introspection</Heading>
      <AsyncView state={state} onRetry={reload}>
        {(data) => <pre className="json">{JSON.stringify(data, null, 2)}</pre>}
      </AsyncView>
    </Section>
  )
}
