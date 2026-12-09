import { useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { Code, Text } from '@cypher-asi/zui'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { signInWithWallet, signUpWithWallet } from '@/flows/wallet'
import { hasWallet } from '@/lib/ethereum'
import { shortId } from '@/lib/format'
import { useAction } from '@/lib/hooks'
import { useSession } from '@/session/useSession'

export function WalletSignInForm({ onSignedIn }: { onSignedIn: () => void }) {
  const { signIn } = useSession()
  const navigate = useNavigate()
  const { busy, error, run } = useAction()
  const [unknownAddress, setUnknownAddress] = useState<string | null>(null)
  const [available] = useState(hasWallet)

  const connect = async () => {
    setUnknownAddress(null)
    const result = await run(signInWithWallet)
    if (result?.kind === 'signed-in') {
      signIn(result.login, 'wallet')
      onSignedIn()
    } else if (result?.kind === 'no-account') {
      setUnknownAddress(result.address)
    }
  }

  const create = async (address: string) => {
    const created = await run(() => signUpWithWallet(address))
    if (created) {
      signIn(created, 'wallet')
      navigate('/account', { replace: true, state: { welcome: true } })
    }
  }

  if (!available) {
    return (
      <Text variant="muted">
        No browser wallet found. Install a wallet extension such as MetaMask, then reload this page.
      </Text>
    )
  }

  return (
    <div className="stack">
      {error && <Alert kind="error">{error}</Alert>}
      {unknownAddress ? (
        <NoAccountYet
          address={unknownAddress}
          busy={busy}
          onCreate={() => create(unknownAddress)}
          onCancel={() => setUnknownAddress(null)}
        />
      ) : (
        <>
          <Text variant="muted">Your wallet asks you to sign a message. Signing is free and sends no transaction.</Text>
          <Button block busy={busy} onClick={connect}>
            {busy ? 'Waiting for your wallet…' : 'Sign in with wallet'}
          </Button>
        </>
      )}
    </div>
  )
}

interface NoAccountYetProps {
  address: string
  busy: boolean
  onCreate: () => void
  onCancel: () => void
}

function NoAccountYet({ address, busy, onCreate, onCancel }: NoAccountYetProps) {
  return (
    <>
      <Alert kind="info">
        The wallet <Code>{shortId(address)}</Code> has no zid account yet. You can create one with it; your wallet asks
        you to sign once more.
      </Alert>
      <Button block busy={busy} onClick={onCreate}>
        {busy ? 'Creating account…' : 'Create an account with this wallet'}
      </Button>
      <Button variant="secondary" block disabled={busy} onClick={onCancel}>
        Use another wallet
      </Button>
    </>
  )
}
