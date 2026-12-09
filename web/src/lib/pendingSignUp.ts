/**
 * Email sign-ups waiting for their emailed link, kept in localStorage.
 *
 * Finishing an email sign-up returns a secret that must go with the emailed
 * link when it is opened (POST /v1/auth/email/verify), so only the browser
 * that started the sign-up can complete it. The link usually opens in a new
 * tab, hence localStorage rather than sessionStorage.
 *
 * Several are kept: the server sends at most one sign-up email per address
 * a minute, so a sign-up repeated within that minute gets no email of its
 * own, and the link that does arrive belongs to an earlier secret.
 *
 * Invariants:
 * - At most `MAX_PENDING_SIGN_UPS` entries, newest first.
 * - Each lives as long as its link (24 hours); expired or unreadable
 *   entries are ignored and dropped on the next save.
 * - The entries of an address are forgotten once its link was opened.
 */

const KEY = 'zid.pendingSignUps'
/** The emailed link's lifetime. */
export const PENDING_SIGN_UP_LIFETIME_MS = 24 * 60 * 60_000
/** Most sign-ups kept at once. */
export const MAX_PENDING_SIGN_UPS = 5
/** The server's answer to a sign-up link opened without its sign-up's secret; the link is still unused. */
export const SIGN_UP_RESTART_REQUIRED = 'SIGN_UP_RESTART_REQUIRED'

export interface PendingSignUp {
  secret: string
  email: string
  /** ms since epoch */
  expiresAt: number
}

type KeyValueStore = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>

/** This browser's localStorage, or null where there is none (tests) or it is blocked. */
function browserStore(): KeyValueStore | null {
  try {
    return typeof localStorage === 'undefined' ? null : localStorage
  } catch {
    return null
  }
}

function isPendingSignUp(value: unknown): value is PendingSignUp {
  const p = value as Partial<PendingSignUp> | null
  return Boolean(
    p &&
      typeof p.secret === 'string' &&
      p.secret.length > 0 &&
      typeof p.email === 'string' &&
      typeof p.expiresAt === 'number' &&
      Number.isFinite(p.expiresAt),
  )
}

function sameAddress(a: string, b: string): boolean {
  return a.trim().toLowerCase() === b.trim().toLowerCase()
}

function write(entries: PendingSignUp[], store: KeyValueStore | null): void {
  try {
    if (entries.length === 0) store?.removeItem(KEY)
    else store?.setItem(KEY, JSON.stringify(entries))
  } catch {
    // Storage full or blocked: the link then asks to sign up again.
  }
}

/** The unexpired sign-ups, newest first; none when storage is missing or unreadable. */
export function loadPendingSignUps(now = Date.now(), store = browserStore()): PendingSignUp[] {
  try {
    const raw = store?.getItem(KEY)
    if (!raw) return []
    const value: unknown = JSON.parse(raw)
    if (!Array.isArray(value)) return []
    return value
      .filter(isPendingSignUp)
      .filter((p) => p.expiresAt > now)
      .slice(0, MAX_PENDING_SIGN_UPS)
      .map(({ secret, email, expiresAt }) => ({ secret, email, expiresAt }))
  } catch {
    return []
  }
}

/** Keep the secret of the sign-up just started for `email`, ahead of the earlier ones. */
export function savePendingSignUp(secret: string, email: string, now = Date.now(), store = browserStore()): void {
  const entry: PendingSignUp = { secret, email, expiresAt: now + PENDING_SIGN_UP_LIFETIME_MS }
  write([entry, ...loadPendingSignUps(now, store)].slice(0, MAX_PENDING_SIGN_UPS), store)
}

/** Forget the sign-ups for `email`, once its link was opened. */
export function forgetPendingSignUps(email: string, now = Date.now(), store = browserStore()): void {
  write(
    loadPendingSignUps(now, store).filter((p) => !sameAddress(p.email, email)),
    store,
  )
}
