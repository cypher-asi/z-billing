import { Link, useNavigate, useParams } from 'react-router-dom'
import { getNamespace, listMembers } from '@/api/namespaces'
import type { Namespace, NamespaceMember, NamespaceRole } from '@/api/types'
import { AsyncView } from '@/components/AsyncView'
import { CopyButton } from '@/components/CopyButton'
import { Layout } from '@/components/Layout'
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
      <p className="small">
        <Link to="/account/namespaces">← All namespaces</Link>
      </p>
      <AsyncView state={state} onRetry={reload}>
        {({ namespace, members }) => {
          const role = roleOf(namespace, members, me)
          return (
            <>
              <h1>{namespace.name}</h1>
              <NamespaceFacts namespace={namespace} role={role} />
              {members ? (
                <>
                  <MemberList namespace={namespace} members={members} role={role} me={me} onChanged={reload} onLeft={backToList} />
                  <AddMemberForm namespace={namespace} role={role} onAdded={reload} />
                </>
              ) : (
                <p className="muted">This namespace is deactivated. Its members can't be listed or changed until it is reactivated.</p>
              )}
              {role === 'owner' && (
                <NamespaceSettings
                  namespace={namespace}
                  memberCount={members?.length ?? null}
                  isDefault={isDefault}
                  onChanged={reload}
                  onDeleted={backToList}
                />
              )}
            </>
          )
        }}
      </AsyncView>
    </Layout>
  )
}

function NamespaceFacts({ namespace, role }: { namespace: Namespace; role: NamespaceRole | null }) {
  return (
    <section className="card" aria-labelledby="ns-facts-title">
      <h2 id="ns-facts-title">Details</h2>
      <dl className="facts">
        <dt>Namespace ID</dt>
        <dd>
          <div className="row">
            <code>{namespace.namespace_id}</code>
            <CopyButton value={namespace.namespace_id} />
          </div>
        </dd>
        <dt>Status</dt>
        <dd>{namespace.active ? 'Active' : 'Deactivated'}</dd>
        <dt>Your role</dt>
        <dd>{role ? ROLE_LABELS[role] : '—'}</dd>
        <dt>Created</dt>
        <dd>{formatDate(namespace.created_at)}</dd>
      </dl>
    </section>
  )
}

function roleOf(namespace: Namespace, members: NamespaceMember[] | null, me: string | null): NamespaceRole | null {
  if (!me) return null
  if (namespace.owner_identity_id === me) return 'owner'
  return members?.find((m) => m.identity_id === me)?.role ?? null
}
