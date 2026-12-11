import { useState } from 'react'
import { Code } from '@cypher-asi/zui'
import { getProfile } from '@/api/profile'
import type { Identity, Profile, TierStatus } from '@/api/types'
import { getMyIdentity, getTier } from '@/api/zid'
import { AsyncView } from '@/components/AsyncView'
import { Button } from '@/components/Button'
import { CopyButton } from '@/components/CopyButton'
import { Fact, Facts } from '@/components/Facts'
import { Section } from '@/components/Section'
import { formatDate, shortId, tierLabel } from '@/lib/format'
import { useLoad } from '@/lib/hooks'
import type { EmailState } from '@/session/EmailStatusContext'
import { useEmailStatus } from '@/session/useEmailStatus'
import { useSession } from '@/session/useSession'
import { AvatarControls } from './AvatarControls'
import { ProfileAvatar } from './ProfileAvatar'
import { ProfileForm } from './ProfileForm'

const STATUS_LABELS: Record<Identity['status'], string> = {
  active: 'Active',
  frozen: 'Frozen',
  disabled: 'Disabled',
  deleted: 'Deleted',
}

/**
 * The profile panel: the account's picture, name, own status line and bio
 * (all editable here) over its ID, keys and creation date. Without a
 * picture it shows a pattern made from the account ID.
 */
export function ProfilePanel() {
  const { call } = useSession()
  const { state: email } = useEmailStatus()
  const [state, reload] = useLoad(
    () => Promise.all([getMyIdentity(call), getTier(call), getProfile(call)]),
    [call],
  )

  return (
    <Section title="Profile" className="account-profile">
      <AsyncView state={state} onRetry={reload}>
        {([identity, tier, profile]) => (
          <>
            <ProfileIdentity identity={identity} email={email} loaded={profile} />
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
  /** The profile as first loaded; edits replace it with the server's answer. */
  loaded: Profile
}

/** Picture with its actions, then the profile text or the form editing it. */
function ProfileIdentity({ identity, email, loaded }: ProfileIdentityProps) {
  const [profile, setProfile] = useState(loaded)
  const [editing, setEditing] = useState(false)
  // After the form closes, focus goes back to its Edit button, not the page.
  const [closedForm, setClosedForm] = useState(false)
  const identifier = email.status === 'known' ? email.email : shortId(identity.identity_id)

  const close = () => {
    setEditing(false)
    setClosedForm(true)
  }
  const saved = (updated: Profile) => {
    setProfile(updated)
    close()
  }

  return (
    <div className="profile-identity">
      <div className="profile-picture">
        <ProfileAvatar seed={identity.identity_id} src={profile.avatar_url ?? undefined} />
        <AvatarControls hasAvatar={profile.avatar_url !== null} onChanged={setProfile} />
      </div>
      <div className="profile-text">
        {editing ? (
          <ProfileForm profile={profile} onSaved={saved} onCancel={close} />
        ) : (
          <ProfileDetails
            profile={profile}
            identity={identity}
            identifier={identifier}
            focusEdit={closedForm}
            onEdit={() => setEditing(true)}
          />
        )}
      </div>
    </div>
  )
}

interface ProfileDetailsProps {
  profile: Profile
  identity: Identity
  identifier: string
  /** Focus the Edit button on mount (when the form just closed). */
  focusEdit: boolean
  onEdit: () => void
}

/** Name, the user's own status, sign-in address, account status and bio. */
function ProfileDetails({ profile, identity, identifier, focusEdit, onEdit }: ProfileDetailsProps) {
  return (
    <>
      <p className={profile.name ? 'profile-name' : 'profile-name profile-placeholder'}>{profile.name ?? 'No name yet'}</p>
      {profile.status && (
        <p className="profile-user-status">
          <span className="visually-hidden">Status: </span>
          {profile.status}
        </p>
      )}
      <p className="profile-identifier">{identifier}</p>
      <p className="profile-status">
        <span className={`status-dot status-${identity.status}`} aria-hidden="true" />
        {STATUS_LABELS[identity.status] ?? identity.status}
      </p>
      <p className={profile.bio ? 'profile-bio' : 'profile-bio profile-placeholder'}>{profile.bio ?? 'No bio yet.'}</p>
      <div className="row profile-edit">
        <Button variant="secondary" size="sm" autoFocus={focusEdit} onClick={onEdit}>
          Edit profile
        </Button>
      </div>
    </>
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
