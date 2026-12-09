/** Display helpers. */
import type { OAuthProvider } from '@/api/oauth'

export function formatDate(value: string | number | null | undefined): string {
  if (value === null || value === undefined || value === '') return '—'
  const date = typeof value === 'number' ? new Date(value * 1000) : new Date(value)
  if (Number.isNaN(date.getTime())) return '—'
  return date.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
}

export function shortId(id: string): string {
  return id.length > 13 ? `${id.slice(0, 8)}…${id.slice(-4)}` : id
}

const PROVIDER_NAMES: Record<string, string> = {
  google: 'Google',
  x: 'X',
  epic: 'Epic Games',
  epic_games: 'Epic Games',
  epicgames: 'Epic Games',
}

export function providerName(provider: string): string {
  return PROVIDER_NAMES[provider.toLowerCase()] ?? provider
}

const PROVIDER_SLUGS: Record<string, OAuthProvider> = { google: 'google', x: 'x', epic: 'epic', epic_games: 'epic', epicgames: 'epic' }

/**
 * The provider slug of a listed OAuth credential. The server lists links by
 * its enum name ("Google", "X", "EpicGames"), which is not always a name its
 * own DELETE route accepts ("EpicGames" is not), so removal uses the slug.
 */
export function credentialProvider(methodId: string): OAuthProvider | null {
  return PROVIDER_SLUGS[methodId.toLowerCase()] ?? null
}

export function tierLabel(tier: string): string {
  return tier === 'self_sovereign' ? 'Self-custody' : tier === 'managed' ? 'Managed by zid' : tier
}

/** A default device name from the browser, e.g. "Chrome on macOS". */
export function defaultDeviceName(userAgent: string = navigator.userAgent): string {
  const browser = /Edg\//.test(userAgent)
    ? 'Edge'
    : /Firefox\//.test(userAgent)
      ? 'Firefox'
      : /Chrome\//.test(userAgent)
        ? 'Chrome'
        : /Safari\//.test(userAgent)
          ? 'Safari'
          : 'Browser'
  const os = /Windows/.test(userAgent)
    ? 'Windows'
    : /iPhone|iPad/.test(userAgent)
      ? 'iOS'
      : /Mac OS X/.test(userAgent)
        ? 'macOS'
        : /Android/.test(userAgent)
          ? 'Android'
          : /Linux/.test(userAgent)
            ? 'Linux'
            : ''
  return os ? `${browser} on ${os}` : browser
}

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

/** Whether `value` looks like an account (identity) ID. */
export function isAccountId(value: string): boolean {
  return UUID_PATTERN.test(value.trim())
}
