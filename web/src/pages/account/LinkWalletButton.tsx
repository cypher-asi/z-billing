import { useState } from 'react'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { linkWallet } from '@/flows/wallet'
import { hasWallet } from '@/lib/ethereum'
import { shortId } from '@/lib/format'
import { useAction } from '@/lib/hooks'
import { useSession } from '@/session/useSession'

export function LinkWalletButton({ onLinked }: { onLinked: (address: string) => void }) {
  const { call } = useSession()
  const { busy, error, run } = useAction()
  const [available] = useState(hasWallet)

  const link = async () => {
    const address = await run(() => linkWallet(call))
    if (address) onLinked(shortId(address))
  }

  return (
    <div className="stack spaced-top">
      {error && <Alert kind="error">{error}</Alert>}
      <Button variant="secondary" block busy={busy} disabled={!available} onClick={link}>
        {busy ? 'Waiting for your wallet…' : 'Link Ethereum wallet'}
      </Button>
      {!available && <p className="muted small">To link a wallet, install a wallet extension such as MetaMask.</p>}
    </div>
  )
}
