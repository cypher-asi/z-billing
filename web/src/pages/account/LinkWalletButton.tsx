import { useState } from 'react'
import { Text } from '@cypher-asi/zui'
import { ActionError } from '@/components/ActionError'
import { Button } from '@/components/Button'
import { linkWallet } from '@/flows/wallet'
import { hasWallet } from '@/lib/ethereum'
import { shortId } from '@/lib/format'
import { useAction } from '@/lib/hooks'
import { useSession } from '@/session/useSession'

export function LinkWalletButton({ onLinked }: { onLinked: (address: string) => void }) {
  const { call } = useSession()
  const { busy, error, errorCode, run } = useAction()
  const [available] = useState(hasWallet)

  const link = async () => {
    const address = await run(() => linkWallet(call))
    if (address) onLinked(shortId(address))
  }

  return (
    <div className="stack spaced-top">
      <ActionError error={error} code={errorCode} />
      <Button variant="secondary" block busy={busy} disabled={!available} onClick={link}>
        {busy ? 'Waiting for your wallet…' : 'Link Ethereum wallet'}
      </Button>
      {!available && <Text variant="muted" size="sm">To link a wallet, install a wallet extension such as MetaMask.</Text>}
    </div>
  )
}
