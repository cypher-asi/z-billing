import { Code } from '@cypher-asi/zui'
import { AsyncView } from '@/components/AsyncView'
import { CopyButton } from '@/components/CopyButton'
import { Fact, Facts } from '@/components/Facts'
import { Section } from '@/components/Section'
import { getMyIdentity, getTier } from '@/api/zid'
import { formatDate, tierLabel } from '@/lib/format'
import { useLoad } from '@/lib/hooks'
import { useSession } from '@/session/useSession'

const STATUS_LABELS: Record<string, string> = {
  active: 'Active',
  frozen: 'Frozen',
  disabled: 'Disabled',
  deleted: 'Deleted',
}

export function Overview() {
  const { call } = useSession()
  const [state, reload] = useLoad(() => Promise.all([getMyIdentity(call), getTier(call)]), [call])

  return (
    <Section title="Account">
      <AsyncView state={state} onRetry={reload}>
        {([identity, tier]) => (
          <Facts>
            <Fact label="Account ID">
              <div className="row">
                <Code>{identity.identity_id}</Code>
                <CopyButton value={identity.identity_id} />
              </div>
            </Fact>
            <Fact label="Keys">{tierLabel(tier.tier)}</Fact>
            <Fact label="Status">{STATUS_LABELS[identity.status] ?? identity.status}</Fact>
            <Fact label="Created">{formatDate(identity.created_at)}</Fact>
          </Facts>
        )}
      </AsyncView>
    </Section>
  )
}
