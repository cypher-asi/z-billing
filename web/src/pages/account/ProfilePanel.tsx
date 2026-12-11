import { Code } from '@cypher-asi/zui'
import type { Identity, TierStatus } from '@/api/types'
import { getMyIdentity, getTier } from '@/api/zid'
import { AsyncView } from '@/components/AsyncView'
import { CopyButton } from '@/components/CopyButton'
import { Fact, Facts } from '@/components/Facts'
import { Section } from '@/components/Section'
import { formatDate, shortId, tierLabel } from '@/lib/format'
import { useLoad } from '@/lib/hooks'
import type { EmailState } from '@/session/EmailStatusContext'
import { useEmailStatus } from '@/session/useEmailStatus'
import { useSession } from '@/session/useSession'
import { ProfileAvatar } from './ProfileAvatar'

const STATUS_LABELS: Record<Identity['status'], string> = {
  active: 'Active',
  frozen: 'Frozen',
  disabled: 'Disabled',
  deleted: 'Deleted',
}

/**
 * The profile panel: the account's picture, name, status and bio over its
 * ID, keys and creation date. Accounts have no name, picture or bio yet, so
 * those slots show placeholders (and the picture a pattern made from the
 * account ID) until the server returns them.
 */
export function ProfilePanel() {
  const { call } = useSession()
  const { state: email } = useEmailStatus()
  const [state, reload] = useLoad(() => Promise.all([getMyIdentity(call), getTier(call)]), [call])

  return (
    <Section title="Profile" className="account-profile">
      <AsyncView state={state} onRetry={reload}>
        {([identity, tier]) => (
          <>
            <ProfileIdentity identity={identity} email={email} />
            <ProfileFacts identity={identity} tier={tier} />
          </>
        )}
      </AsyncView>
    </Section>
  )
}

interface ProfileIdentityProps {
  identity: Identity
  email: EmailState
}

/** Picture, name, the address the account signs in with, status and bio. */
function ProfileIdentity({ identity, email }: ProfileIdentityProps) {
  const identifier = email.status === 'known' ? email.email : shortId(identity.identity_id)
  return (
    <div className="profile-identity">
      <ProfileAvatar seed={identity.identity_id} />
      <p className="profile-name profile-placeholder">No name yet</p>
      <p className="profile-identifier">{identifier}</p>
      <p className="profile-status">
        <span className={`status-dot status-${identity.status}`} aria-hidden="true" />
        {STATUS_LABELS[identity.status] ?? identity.status}
      </p>
      <p className="profile-bio profile-placeholder">No bio yet.</p>
    </div>
  )
}

/** The account's ID (copyable), key custody and creation date. */
function ProfileFacts({ identity, tier }: { identity: Identity; tier: TierStatus }) {
  return (
    <div className="profile-facts">
      <Facts>
        <Fact label="Account ID">
          <div className="row">
            <Code>{identity.identity_id}</Code>
            <CopyButton value={identity.identity_id} />
          </div>
        </Fact>
        <Fact label="Keys">{tierLabel(tier.tier)}</Fact>
        <Fact label="Created">{formatDate(identity.created_at)}</Fact>
      </Facts>
    </div>
  )
}
