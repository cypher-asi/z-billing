import type { ReactNode } from 'react'
import { Text } from '@cypher-asi/zui'
import type { TierStatus } from '@/api/types'
import { getTier } from '@/api/zid'
import { Alert } from '@/components/Alert'
import { AsyncView } from '@/components/AsyncView'
import { ButtonLink } from '@/components/ButtonLink'
import { Layout } from '@/components/Layout'
import { PageTitle } from '@/components/PageTitle'
import { DEFAULT_REAUTH_MAX_AGE_SECONDS } from '@/flows/upgrade'
import { useLoad } from '@/lib/hooks'
import { tokenSubject } from '@/lib/jwt'
import { useSession } from '@/session/useSession'
import { Requirements } from './account/UpgradeOffer'
import { UpgradeWizard } from './upgrade/UpgradeWizard'

/** /account/upgrade: move a managed account to self-custody. */
export function Upgrade() {
  const { call } = useSession()
  const [state, reload] = useLoad(() => getTier(call), [call])

  return (
    <Layout narrow>
      <AsyncView state={state} onRetry={reload}>
        {(tier) => <UpgradeView tier={tier} />}
      </AsyncView>
    </Layout>
  )
}

function UpgradeView({ tier }: { tier: TierStatus }) {
  const { session } = useSession()
  const identityId = session ? tokenSubject(session.accessToken) : null

  if (tier.tier === 'self_sovereign') {
    return (
      <Notice>
        <Alert kind="info">Your account already uses self-custody keys. There is nothing to upgrade.</Alert>
      </Notice>
    )
  }
  if (!tier.can_upgrade || !identityId) {
    return (
      <Notice>
        {tier.upgrade_requirements.length > 0 ? (
          <Requirements requirements={tier.upgrade_requirements} />
        ) : (
          <Text variant="muted">This account cannot be upgraded right now.</Text>
        )}
      </Notice>
    )
  }
  const maxAgeSeconds = tier.reauth_max_age_seconds ?? DEFAULT_REAUTH_MAX_AGE_SECONDS
  return <UpgradeWizard identityId={identityId} maxAgeSeconds={maxAgeSeconds} />
}

function Notice({ children }: { children: ReactNode }) {
  return (
    <div className="stack">
      <PageTitle>Upgrade to self-custody</PageTitle>
      {children}
      <div className="row">
        <ButtonLink to="/account" variant="secondary">
          Back to your account
        </ButtonLink>
      </div>
    </div>
  )
}
