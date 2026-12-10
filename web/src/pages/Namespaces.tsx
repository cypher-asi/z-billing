import { Link } from 'react-router-dom'
import { Text } from '@cypher-asi/zui'
import { listNamespaces } from '@/api/namespaces'
import { AsyncView } from '@/components/AsyncView'
import { Badge } from '@/components/Badge'
import { ButtonLink } from '@/components/ButtonLink'
import { ItemList, ItemRow } from '@/components/ItemList'
import { Layout } from '@/components/Layout'
import { PageColumn, PageGrid } from '@/components/PageGrid'
import { PageTitle } from '@/components/PageTitle'
import { Section } from '@/components/Section'
import { formatDate } from '@/lib/format'
import { useLoad } from '@/lib/hooks'
import { tokenNamespace, tokenSubject } from '@/lib/jwt'
import { useSession } from '@/session/useSession'
import { CreateNamespaceForm } from './namespaces/CreateNamespaceForm'
import { PendingInvites } from './namespaces/PendingInvites'

export function Namespaces() {
  const { call, session } = useSession()
  const [state, reload] = useLoad(() => listNamespaces(call), [call])
  const me = session ? tokenSubject(session.accessToken) : null
  const defaultNamespace = session ? tokenNamespace(session.accessToken) : null

  return (
    <Layout>
      <PageTitle>Namespaces</PageTitle>
      <Text variant="muted">
        Namespaces group accounts, for example a team or an app. You can create your own and invite other zid accounts
        to them.
      </Text>
      <PageGrid variant="wide-last">
        <PageColumn>
          <CreateNamespaceForm onCreated={reload} />
        </PageColumn>
        <PageColumn>
          <PendingInvites onAccepted={reload} />
          <Section title="Your namespaces">
            <AsyncView state={state} onRetry={reload}>
              {(namespaces) =>
                namespaces.length === 0 ? (
                  <Text variant="muted">You are not in any namespace yet.</Text>
                ) : (
                  <ItemList>
                    {namespaces.map((ns) => (
                      <ItemRow
                        key={ns.namespace_id}
                        actions={
                          <ButtonLink to={`/account/namespaces/${ns.namespace_id}`} variant="secondary" size="sm">
                            Open
                          </ButtonLink>
                        }
                      >
                        <div className="row">
                          <Link to={`/account/namespaces/${ns.namespace_id}`}>
                            <strong>{ns.name}</strong>
                          </Link>
                          {ns.namespace_id === defaultNamespace && <Badge tone="accent">Default</Badge>}
                          {ns.owner_identity_id === me && <Badge>Owner</Badge>}
                          {!ns.active && <Badge tone="danger">Deactivated</Badge>}
                        </div>
                        <Text as="span" variant="muted" size="sm">
                          Created {formatDate(ns.created_at)}
                        </Text>
                      </ItemRow>
                    ))}
                  </ItemList>
                )
              }
            </AsyncView>
          </Section>
        </PageColumn>
      </PageGrid>
    </Layout>
  )
}
