import { Text } from '@cypher-asi/zui'
import { useOAuthProviders } from '@/lib/useOAuthProviders'
import { OAuthButtons } from './OAuthButtons'

interface OAuthSectionProps {
  title: string
  /** Where to go after signing in. */
  returnTo?: string
}

/**
 * Sign-in with OAuth providers under a divider and a title. Absent while
 * the providers load, when none is configured or when they cannot be loaded.
 */
export function OAuthSection({ title, returnTo }: OAuthSectionProps) {
  const providers = useOAuthProviders()
  if (!providers || providers.length === 0) return null
  return (
    <section className="divided" aria-labelledby="oauth-title">
      <Text as="h2" id="oauth-title" variant="muted" size="sm" weight="medium">
        {title}
      </Text>
      <OAuthButtons purpose="signin" returnTo={returnTo} />
    </section>
  )
}
