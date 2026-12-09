import { useNavigate } from 'react-router-dom'
import { Alert } from '@/components/Alert'
import { RecoveryPhrases } from '@/components/RecoveryPhrases'
import type { CreatedIdentity } from '@/crypto/types'
import { signInWithDevice } from '@/flows/account'
import { useAction } from '@/lib/hooks'
import { useSession } from '@/session/useSession'

interface NewPhrasesStepProps {
  created: CreatedIdentity
  passphrase: string
  welcome?: boolean
}

/** Show the new recovery phrases, then sign in with the new device keys. */
export function NewPhrasesStep({ created, passphrase, welcome }: NewPhrasesStepProps) {
  const { signIn } = useSession()
  const navigate = useNavigate()
  const { busy, error, run } = useAction()

  const finish = async () => {
    const login = await run(() => signInWithDevice(created.vault, passphrase))
    if (!login) return
    signIn(login, 'device')
    navigate('/account', { replace: true, state: { welcome } })
  }

  return (
    <>
      {error && <Alert kind="error">{error}</Alert>}
      {busy && <Alert kind="info">Signing you in…</Alert>}
      <RecoveryPhrases identityId={created.identity_id} phrases={created.user_shards} onDone={finish} />
    </>
  )
}
