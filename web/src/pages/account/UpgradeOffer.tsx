import { Text } from '@cypher-asi/zui'
import { getTier } from '@/api/zid'
import { ButtonLink } from '@/components/ButtonLink'
import { ResendVerificationButton } from '@/components/ResendVerificationButton'
import { Section } from '@/components/Section'
import { useLoad } from '@/lib/hooks'
import { useEmailStatus } from '@/session/useEmailStatus'
import { useSession } from '@/session/useSession'

/** The server's wording of the email requirement (GET /v1/identity/tier). */
export const VERIFY_EMAIL_REQUIREMENT = 'Verify your email address'

/**
 * Offers managed accounts the upgrade to self-custody, with any unmet
 * requirements. Shown only once the tier is known to be managed: it is an
 * offer, so a failed load leaves it out (the Account section reports it).
 */
export function UpgradeOffer() {
  const { call } = useSession()
  const [state] = useLoad(() => getTier(call), [call])
  if (state.status !== 'ready' || state.data.tier !== 'managed') return null
  const tier = state.data

  return (
    <Section title="Keep your keys yourself">
      <p>
        zid holds your account key for you today. Upgrade to self-custody to replace it with a key generated in this
        browser that only you hold. Your current sign-in methods keep working.
      </p>
      {tier.can_upgrade ? (
        <div className="row">
          <ButtonLink to="/account/upgrade">Upgrade to self-custody</ButtonLink>
        </div>
      ) : (
        <Requirements requirements={tier.upgrade_requirements} />
      )}
    </Section>
  )
}

/** What the user must do before the upgrade is offered. */
export function Requirements({ requirements }: { requirements: string[] }) {
  const { state } = useEmailStatus()
  const resendTo =
    requirements.includes(VERIFY_EMAIL_REQUIREMENT) && state.status === 'known' && !state.verified ? state.email : null
  return (
    <div className="stack">
      <Text variant="muted">Before you can upgrade:</Text>
      <ul aria-label="Upgrade requirements">
        {requirements.map((requirement) => (
          <li key={requirement}>{requirement}</li>
        ))}
      </ul>
      {resendTo && <ResendVerificationButton email={resendTo} />}
    </div>
  )
}
