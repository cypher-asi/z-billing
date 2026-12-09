import { useState } from 'react'
import { Heading } from '@cypher-asi/zui'
import { Alert } from '@/components/Alert'
import { AsyncView } from '@/components/AsyncView'
import { Button } from '@/components/Button'
import { OAuthButtons } from '@/components/OAuthButtons'
import { Section } from '@/components/Section'
import { listCredentials } from '@/api/zid'
import { useLoad } from '@/lib/hooks'
import { RECENT_SIGN_IN_MAX_AGE_SECONDS } from '@/lib/reauth'
import { useRecentSignIn } from '@/session/useRecentSignIn'
import { useSession } from '@/session/useSession'
import { AddEmailForm } from './AddEmailForm'
import { ConfirmItsYou } from './ConfirmItsYou'
import { CredentialList } from './CredentialList'
import { LinkWalletButton } from './LinkWalletButton'

/**
 * Sign-in methods: every email address, wallet and connected account
 * (GET /v1/credentials), the primary one marked. An added email is listed
 * only once the link emailed to it is opened, so the notice asks the user
 * to check that inbox.
 *
 * Adding a method needs a sign-in from the last 5 minutes (the server
 * answers 401 REAUTH_REQUIRED otherwise), so an older session is asked to
 * sign in again instead of being offered the add buttons. Removing methods
 * and choosing the primary one need a recent sign-in too; their refusal
 * offers to sign in again and come back (CredentialList).
 */
export function SignInMethods() {
  const { call } = useSession()
  const [state, reload] = useLoad(() => listCredentials(call), [call])
  const recent = useRecentSignIn(RECENT_SIGN_IN_MAX_AGE_SECONDS)
  const [adding, setAdding] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)

  const onEmailAdded = (email: string) => {
    setAdding(false)
    setNotice(`Check ${email} for a link to confirm this address. It becomes a way to sign in once you open the link.`)
  }

  const onWalletLinked = (address: string) => {
    setNotice(`Wallet ${address} linked. It can now sign in to this account.`)
    reload()
  }

  return (
    <Section
      title="Sign-in methods"
      actions={
        recent &&
        !adding && (
          <Button variant="secondary" size="sm" onClick={() => setAdding(true)}>
            Add email
          </Button>
        )
      }
    >
      {notice && <Alert kind="success">{notice}</Alert>}
      {recent && adding && <AddEmailForm onAdded={onEmailAdded} onCancel={() => setAdding(false)} />}
      <AsyncView state={state} onRetry={reload}>
        {(credentials) => <CredentialList credentials={credentials} onChanged={reload} />}
      </AsyncView>
      <div className="divided">
        <Heading level={3}>Link another way to sign in</Heading>
        {recent ? (
          <>
            <OAuthButtons purpose="link" />
            <LinkWalletButton onLinked={onWalletLinked} />
          </>
        ) : (
          <ConfirmItsYou />
        )}
      </div>
    </Section>
  )
}
