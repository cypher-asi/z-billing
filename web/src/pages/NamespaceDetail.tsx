import { Link, useNavigate, useParams } from 'react-router-dom'
import { Code, Text } from '@cypher-asi/zui'
import { getNamespace, listMembers } from '@/api/namespaces'
import type { Namespace, NamespaceMember, NamespaceRole } from '@/api/types'
import { AsyncView } from '@/components/AsyncView'
import { CopyButton } from '@/components/CopyButton'
import { Fact, Facts } from '@/components/Facts'
import { Layout } from '@/components/Layout'
import { PageColumn, PageGrid } from '@/components/PageGrid'
import { PageTitle } from '@/components/PageTitle'
import { Section } from '@/components/Section'
import { formatDate } from '@/lib/format'
import { useLoad } from '@/lib/hooks'
import { tokenNamespace, tokenSubject } from '@/lib/jwt'
import { ROLE_LABELS } from '@/lib/namespaces'
import { useSession } from '@/session/useSession'
import { AddMemberForm } from './namespaces/AddMemberForm'
import { MemberList } from './namespaces/MemberList'
import { NamespaceSettings } from './namespaces/NamespaceSettings'

interface Loaded {
  namespace: Namespace
  /** Null while the namespace is deactivated: the server lists no members then. */
  members: NamespaceMember[] | null
}

export function NamespaceDetail() {
  const { namespaceId = '' } = useParams()
  const { call, session } = useSession()
  const navigate = useNavigate()
  const [state, reload] = useLoad<Loaded>(async () => {
    const namespace = await getNamespace(call, namespaceId)
    return { namespace, members: namespace.active ? await listMembers(call, namespaceId) : null }
  }, [call, namespaceId])
  const me = session ? tokenSubject(session.accessToken) : null
  const isDefault = session ? tokenNamespace(session.accessToken) === namespaceId : false
  const backToList = () => navigate('/account/namespaces', { replace: true })

  return (
    <Layout>
      <Text size="sm">
        <Link to="/account/namespaces">← All namespaces</Link>
      </Text>
      <AsyncView state={state} onRetry={reload}>
        {({ namespace, members }) => {
          const role = roleOf(namespace, members, me)
          return (
            <>
              <PageTitle>{namespace.name}</PageTitle>
              <PageGrid variant="wide-first">
                <PageColumn>
                  {members ? (
                    <>
                      <MemberList
                        namespace={namespace}
                        members={members}
                        role={role}
                        me={me}
                        onChanged={reload}
                        onLeft={backToList}
                      />
                      <AddMemberForm namespace={namespace} role={role} onAdded={reload} />
                    </>
                  ) : (
                    <Text variant="muted">
                      This namespace is deactivated. Its members can't be listed or changed until it is reactivated.
                    </Text>
                  )}
                </PageColumn>
                <PageColumn>
                  <NamespaceFacts namespace={namespace} role={role} />
                  {role === 'owner' && (
                    <NamespaceSettings
                      namespace={namespace}
                      memberCount={members?.length ?? null}
                      isDefault={isDefault}
                      onChanged={reload}
                      onDeleted={backToList}
                    />
                  )}
                </PageColumn>
              </PageGrid>
            </>
          )
        }}
      </AsyncView>
    </Layout>
  )
}

function NamespaceFacts({ namespace, role }: { namespace: Namespace; role: NamespaceRole | null }) {
  return (
    <Section title="Details">
      <Facts>
        <Fact label="Namespace ID">
          <div className="row">
            <Code>{namespace.namespace_id}</Code>
            <CopyButton value={namespace.namespace_id} />
          </div>
        </Fact>
        <Fact label="Status">{namespace.active ? 'Active' : 'Deactivated'}</Fact>
        <Fact label="Your role">{role ? ROLE_LABELS[role] : '—'}</Fact>
        <Fact label="Created">{formatDate(namespace.created_at)}</Fact>
      </Facts>
    </Section>
  )
}

function roleOf(namespace: Namespace, members: NamespaceMember[] | null, me: string | null): NamespaceRole | null {
  if (!me) return null
  if (namespace.owner_identity_id === me) return 'owner'
  return members?.find((m) => m.identity_id === me)?.role ?? null
}
