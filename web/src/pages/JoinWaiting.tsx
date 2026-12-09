import { useNavigate } from 'react-router-dom'
import { Text } from '@cypher-asi/zui'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { CopyButton } from '@/components/CopyButton'
import { PageTitle } from '@/components/PageTitle'
import type { PreparedEnrollment } from '@/crypto/types'
import { signInWithDevice } from '@/flows/account'
import { ApiError } from '@/api/client'
import { useAction } from '@/lib/hooks'
import { useSession } from '@/session/useSession'

interface JoinWaitingProps {
  prepared: PreparedEnrollment
  passphrase: string
}

/** Shows the device code and signs in once another device approved it. */
export function JoinWaiting({ prepared, passphrase }: JoinWaitingProps) {
  const { signIn } = useSession()
  const navigate = useNavigate()
  const { busy, error, run } = useAction()

  const trySignIn = async () => {
    const login = await run(async () => {
      try {
        return await signInWithDevice(prepared.vault, passphrase)
      } catch (e) {
        if (e instanceof ApiError && e.status >= 400 && e.status < 500) {
          throw new Error('This browser has not been approved yet. Approve it on your other device, then try again.')
        }
        throw e
      }
    })
    if (login) {
      signIn(login, 'device')
      navigate('/account', { replace: true })
    }
  }

  return (
    <div>
      <PageTitle>Approve this browser</PageTitle>
      <ol className="steps">
        <li>On a device already signed in to your account, open zid and go to Devices.</li>
        <li>Choose “Approve a new device” and paste this code.</li>
        <li>Check that both devices show the same security code.</li>
      </ol>
      <div className="token-box">{prepared.token}</div>
      <div className="row">
        <CopyButton value={prepared.token} label="Copy code" />
      </div>
      <p>
        Security code: <span className="fingerprint">{prepared.fingerprint}</span>
      </p>
      {error && <Alert kind="error">{error}</Alert>}
      <Button block busy={busy} onClick={trySignIn}>
        {busy ? 'Checking…' : 'I approved it, sign me in'}
      </Button>
      <Text variant="muted" size="sm">
        You can close this page; once approved, sign in on this browser with your device passphrase.
      </Text>
    </div>
  )
}
