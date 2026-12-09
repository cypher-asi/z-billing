import { useState } from 'react'
import { OAUTH_PROVIDERS, type OAuthProvider } from '@/api/oauth'
import { beginOAuth, isProviderUnavailable, unavailableMessage } from '@/flows/oauth'
import { providerName } from '@/lib/format'
import { useAction } from '@/lib/hooks'
import { useSession } from '@/session/useSession'
import { ActionError } from './ActionError'
import { Alert } from './Alert'
import { Button } from './Button'

interface OAuthButtonsProps {
  purpose: 'signin' | 'link'
  /** Where to go after signing in (sign-in only). */
  returnTo?: string
}

/** One button per OAuth provider; each leaves for the provider. */
export function OAuthButtons({ purpose, returnTo = '/account' }: OAuthButtonsProps) {
  const { call } = useSession()
  const { busy, error, errorCode, setError, run } = useAction()
  const [pending, setPending] = useState<OAuthProvider | null>(null)
  const [unavailable, setUnavailable] = useState<string | null>(null)

  const start = async (provider: OAuthProvider) => {
    setPending(provider)
    setUnavailable(null)
    await run(async () => {
      try {
        await beginOAuth(provider, purpose === 'link' ? { purpose, call } : { purpose, returnTo })
      } catch (e) {
        if (!isProviderUnavailable(e)) throw e
        setUnavailable(unavailableMessage(provider, purpose))
        setError(null)
      }
    })
    setPending(null)
  }

  return (
    <div className="stack">
      {unavailable && <Alert kind="info">{unavailable}</Alert>}
      <ActionError error={error} code={errorCode} />
      <div className="oauth-buttons">
        {OAUTH_PROVIDERS.map((provider) => (
          <Button key={provider} variant="secondary" busy={busy && pending === provider} disabled={busy} onClick={() => start(provider)}>
            {purpose === 'link' ? `Link ${providerName(provider)}` : `Continue with ${providerName(provider)}`}
          </Button>
        ))}
      </div>
    </div>
  )
}
