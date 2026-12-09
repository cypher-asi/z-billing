import { useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { Text } from '@cypher-asi/zui'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { PageTitle } from '@/components/PageTitle'
import { signUpWithWallet } from '@/flows/wallet'
import { hasWallet } from '@/lib/ethereum'
import { useAction } from '@/lib/hooks'
import { useSession } from '@/session/useSession'

export function WalletSignUp({ onBack }: { onBack: () => void }) {
  const { signIn } = useSession()
  const navigate = useNavigate()
  const { busy, error, run } = useAction()
  const [available] = useState(hasWallet)

  const create = async () => {
    const created = await run(() => signUpWithWallet())
    if (!created) return
    signIn(created, 'wallet')
    navigate('/account', { replace: true, state: { welcome: true } })
  }

  return (
    <div>
      <PageTitle>Create an account with a wallet</PageTitle>
      <Text variant="muted">
        zid keeps your account keys for you; you sign in by signing a message with your Ethereum wallet. Signing is
        free and sends no transaction.
      </Text>
      {error && <Alert kind="error">{error}</Alert>}
      {!available && (
        <Alert kind="info">No browser wallet found. Install a wallet extension such as MetaMask, then reload this page.</Alert>
      )}
      <div className="row">
        <Button busy={busy} disabled={!available} onClick={create}>
          {busy ? 'Waiting for your wallet…' : 'Connect wallet and create account'}
        </Button>
        <Button variant="secondary" onClick={onBack} disabled={busy}>
          Back
        </Button>
      </div>
    </div>
  )
}
