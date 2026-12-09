import { useState } from 'react'
import type { OAuthProvider } from '@/api/oauth'
import { beginOAuth, isProviderUnavailable, unavailableMessage } from '@/flows/oauth'
import { providerName } from '@/lib/format'
import { useAction } from '@/lib/hooks'
import { useOAuthProviders } from '@/lib/useOAuthProviders'
import { useSession } from '@/session/useSession'
import { ActionError } from './ActionError'
import { Alert } from './Alert'
import { Button } from './Button'

interface OAuthButtonsProps {
  purpose: 'signin' | 'link'
  /** Where to go after signing in (sign-in only). */
  returnTo?: string
}

/**
 * One button per provider the server has configured; each leaves for the
 * provider. Renders nothing while loading or when none is configured.
 */
export function OAuthButtons({ purpose, returnTo = '/account' }: OAuthButtonsProps) {
  const providers = useOAuthProviders()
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

  if (!providers || providers.length === 0) return null
  return (
    <div className="stack">
      {unavailable && <Alert kind="info">{unavailable}</Alert>}
      <ActionError error={error} code={errorCode} />
      <div className="oauth-buttons">
        {providers.map((provider) => (
          <Button key={provider} variant="secondary" busy={busy && pending === provider} disabled={busy} onClick={() => start(provider)}>
            {purpose === 'link' ? `Link ${providerName(provider)}` : `Continue with ${providerName(provider)}`}
          </Button>
        ))}
      </div>
    </div>
  )
}
