/**
 * Signing in again for actions that need a recent sign-in (the server's 401
 * REAUTH_REQUIRED): where the sign-in page sends the user back to.
 */

/** The error code of an action refused for want of a recent sign-in. */
export const REAUTH_REQUIRED = 'REAUTH_REQUIRED'

/**
 * The server's recent sign-in limit for changing sign-in methods (add,
 * remove, set primary) and removing devices.
 */
export const RECENT_SIGN_IN_MAX_AGE_SECONDS = 300

/** Navigation state the sign-in page reads (pages/SignIn.tsx). */
export interface ReauthSignInState {
  from: string
  reauth: true
}

const OAUTH_CALLBACK = /^\/oauth\/[^/]+\/callback\/?$/

/**
 * The page to come back to after signing in again: the current one, except
 * an OAuth callback, whose flow is single-use (linking starts on the account).
 */
export function reauthReturnPath(pathname: string): string {
  if (!pathname.startsWith('/') || pathname.startsWith('//') || OAUTH_CALLBACK.test(pathname)) return '/account'
  return pathname
}

/** The sign-in page's state for signing in again from `pathname`. */
export function reauthSignInState(pathname: string): ReauthSignInState {
  return { from: reauthReturnPath(pathname), reauth: true }
}
