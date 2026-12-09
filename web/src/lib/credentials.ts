/** How sign-in methods (GET /v1/credentials) are named and acted on. */
import { ApiError, errorMessage } from '@/api/client'
import type { Credential } from '@/api/types'
import { credentialProvider, providerName, shortId } from './format'

/** What the user calls the method: the address, wallet or provider name. */
export function credentialLabel(credential: Credential): string {
  switch (credential.method_type) {
    case 'oauth':
      return providerName(credential.method_id)
    case 'wallet':
      return shortId(credential.method_id)
    default:
      return credential.method_id
  }
}

/** The kind of method, shown under its name. */
export function credentialKind(credential: Credential): string {
  switch (credential.method_type) {
    case 'oauth':
      return 'Connected account'
    case 'wallet':
      return 'Ethereum wallet'
    default:
      return 'Email and password'
  }
}

/**
 * The `:method_id` the remove and primary routes take, or null when the app
 * cannot name it. OAuth links may be listed by the server's enum name
 * ("EpicGames"), which its routes refuse, so they use the provider slug.
 */
export function credentialPathId(credential: Credential): string | null {
  if (credential.method_type === 'oauth') return credentialProvider(credential.method_id)
  return credential.method_id
}

/** Stable key of a listed method. */
export function credentialKey(credential: Credential): string {
  return `${credential.method_type}:${credential.method_id}`
}

/** The question asked before removing `credential`. */
export function removalQuestion(credential: Credential): string {
  const label = credentialLabel(credential)
  const subject = { oauth: `your ${label} account`, wallet: `wallet ${label}`, email: label }[credential.method_type]
  const question = `Remove ${subject}? It will no longer sign in to this account.`
  if (!credential.primary) return question
  return `${question} It is your primary sign-in method, so another of your methods becomes primary.`
}

const LAST_METHOD =
  'This is your only way to sign in, so it cannot be removed. Add another email, wallet or connected account first.'
const IN_PROGRESS = 'Another change to your sign-in methods is in progress. Try again in a moment.'
const GONE = 'This sign-in method is no longer on your account. The list has been refreshed.'

/**
 * A clear message for a failed remove or set-primary. The server answers
 * 404 when the method is not on the account and 409 with fixed messages
 * when it is the last one or another change holds the account.
 */
export function credentialActionError(error: unknown): { message: string; gone: boolean } {
  if (error instanceof ApiError && error.status === 404) return { message: GONE, gone: true }
  if (error instanceof ApiError && error.status === 409) {
    const last = /last sign-in method/i.test(error.message)
    return { message: last ? LAST_METHOD : IN_PROGRESS, gone: false }
  }
  return { message: errorMessage(error), gone: false }
}
