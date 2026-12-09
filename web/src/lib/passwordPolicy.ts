/**
 * Password and passphrase policy, enforced in the browser.
 *
 * Decision: with OPAQUE the server never sees the password, so this is the
 * only place strength can be checked. Policy (NIST SP 800-63B style, no
 * composition rules):
 * - 12 to 128 characters.
 * - Not one repeated character, and not built from the email's name part.
 * - Not on a common-password list: the NCSC/SecLists "100k most used"
 *   passwords of 12+ characters (common-passwords.txt, MIT licensed,
 *   github.com/danielmiessler/SecLists), compared case-insensitively.
 * - Not in a known breach: Have I Been Pwned's k-anonymity range API. Only
 *   the first 5 hex characters of the SHA-1 are sent (with response
 *   padding); the password and its full hash never leave the browser. If the
 *   API cannot be reached the check is skipped (fail open) so sign-up does
 *   not depend on a third party; the length and list checks still apply.
 * The same policy covers the self-custody device passphrase.
 */

export const MIN_LENGTH = 12
export const MAX_LENGTH = 128
const PWNED_RANGE_URL = 'https://api.pwnedpasswords.com/range/'
const PWNED_TIMEOUT_MS = 4000

let commonList: Promise<Set<string>> | null = null

function loadCommonList(): Promise<Set<string>> {
  commonList ??= import('./common-passwords.txt?raw').then(
    (m) => new Set(m.default.split('\n').map((line) => line.trim()).filter(Boolean)),
  )
  return commonList
}

/** Problems that can be found without any lookup; empty when none. */
export function localProblem(password: string, email?: string): string | null {
  const length = [...password].length
  if (length < MIN_LENGTH) return `Use at least ${MIN_LENGTH} characters.`
  if (length > MAX_LENGTH) return `Use at most ${MAX_LENGTH} characters.`
  if (new Set(password).size === 1) return 'Avoid repeating a single character.'
  const name = email?.split('@')[0]?.toLowerCase() ?? ''
  if (name.length >= 4 && password.toLowerCase().includes(name)) {
    return 'Avoid using your email address in your password.'
  }
  return null
}

async function sha1Hex(text: string): Promise<string> {
  const digest = await globalThis.crypto.subtle.digest('SHA-1', new TextEncoder().encode(text))
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, '0')).join('').toUpperCase()
}

/** Whether a range response lists `suffix` with a non-zero count. */
export function rangeContains(body: string, suffix: string): boolean {
  return body.split('\n').some((line) => {
    const [hashSuffix, count] = line.trim().split(':')
    return hashSuffix === suffix && Number(count) > 0
  })
}

/** True when the password appears in a known breach; null when unknown. */
export async function isBreached(password: string): Promise<boolean | null> {
  const hash = await sha1Hex(password)
  const controller = new AbortController()
  const timer = setTimeout(() => controller.abort(), PWNED_TIMEOUT_MS)
  try {
    const res = await fetch(PWNED_RANGE_URL + hash.slice(0, 5), {
      headers: { 'Add-Padding': 'true' },
      signal: controller.signal,
      credentials: 'omit',
      referrerPolicy: 'no-referrer',
    })
    if (!res.ok) return null
    return rangeContains(await res.text(), hash.slice(5))
  } catch {
    return null
  } finally {
    clearTimeout(timer)
  }
}

/** Full check; resolves to a user-facing problem, or null if acceptable. */
export async function checkPassword(password: string, email?: string): Promise<string | null> {
  const local = localProblem(password, email)
  if (local) return local
  const common = await loadCommonList()
  if (common.has(password.toLowerCase())) {
    return 'This is one of the most common passwords. Choose something less predictable.'
  }
  if (await isBreached(password)) {
    return 'This password has appeared in a data breach. Choose a different one.'
  }
  return null
}
