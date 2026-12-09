/**
 * Where the app keeps state in this browser.
 *
 * - Session tokens: localStorage `zid.session`, so a sign-in survives reloads
 *   and is shared across tabs. Cleared on sign-out or when refresh fails.
 * - Device vault: localStorage `zid.device`, the passphrase-encrypted
 *   self-custody vault (see crates/zid-web/src/vault.rs). Its clear part
 *   holds only IDs and the device name.
 */
import type { LoginResponse } from '@/api/types'

const SESSION_KEY = 'zid.session'
const VAULT_KEY = 'zid.device'

export type SignInMethod = 'device' | 'email' | 'oauth' | 'wallet'

export interface Session {
  accessToken: string
  refreshToken: string
  sessionId: string
  machineId: string
  /** Access token expiry, ms since epoch. */
  expiresAt: number
  method: SignInMethod
  /**
   * When this session's sign-in happened, ms since epoch (kept across token
   * refreshes). Absent on sessions stored before it was recorded.
   */
  signedInAt?: number
}

export interface VaultSummary {
  identity_id: string
  machine_id: string
  device_name: string
  has_shards: boolean
}

function readJson<T>(storage: Storage, key: string): T | null {
  try {
    const raw = storage.getItem(key)
    return raw ? (JSON.parse(raw) as T) : null
  } catch {
    return null
  }
}

export function sessionFromLogin(login: LoginResponse, method: SignInMethod, now = Date.now()): Session {
  return {
    accessToken: login.access_token,
    refreshToken: login.refresh_token,
    sessionId: login.session_id,
    machineId: login.machine_id,
    expiresAt: Date.parse(login.expires_at) || now + 10 * 60_000,
    method,
    signedInAt: now,
  }
}

export function isSession(value: unknown): value is Session {
  const s = value as Partial<Session> | null
  return Boolean(
    s &&
      typeof s.accessToken === 'string' &&
      typeof s.refreshToken === 'string' &&
      typeof s.sessionId === 'string' &&
      typeof s.machineId === 'string' &&
      typeof s.expiresAt === 'number',
  )
}

export function loadSession(): Session | null {
  const value = readJson<unknown>(localStorage, SESSION_KEY)
  return isSession(value) ? value : null
}

export function saveSession(session: Session | null): void {
  if (session) localStorage.setItem(SESSION_KEY, JSON.stringify(session))
  else localStorage.removeItem(SESSION_KEY)
}

export const SESSION_STORAGE_KEY = SESSION_KEY

export function loadVault(): string | null {
  return localStorage.getItem(VAULT_KEY)
}

export function saveVault(vault: string | null): void {
  if (vault) localStorage.setItem(VAULT_KEY, vault)
  else localStorage.removeItem(VAULT_KEY)
}

/** Clear metadata of the stored vault, or null if none or unreadable. */
export function vaultSummary(vault: string | null = loadVault()): VaultSummary | null {
  if (!vault) return null
  try {
    const v = JSON.parse(vault) as Partial<VaultSummary>
    if (typeof v.identity_id !== 'string' || typeof v.machine_id !== 'string') return null
    return {
      identity_id: v.identity_id,
      machine_id: v.machine_id,
      device_name: typeof v.device_name === 'string' ? v.device_name : 'This device',
      has_shards: v.has_shards === true,
    }
  } catch {
    return null
  }
}
