/** Shapes of zid-server requests and responses used by the app. */

export interface LoginResponse {
  access_token: string
  refresh_token: string
  session_id: string
  machine_id: string
  expires_at: string
  warning?: string
}

export interface IdentityCreationResponse extends LoginResponse {
  identity_id: string
  namespace_id: string
  tier: string
  auth_method: string
  primary_identifier: string
  /** Email sign-ups: false until the emailed link is opened. */
  email_verified?: boolean
}

/** POST /v1/identity/email/register/finish (202), the same for every address. */
export interface EmailRegisterFinishResponse {
  status: string
  /** Sent with the emailed link when it is opened: only this browser can finish the sign-up. */
  pending_sign_up_secret: string
}

/** POST /v1/auth/email/verify */
export interface EmailVerifyResponse {
  status: string
  email: string
}

/** GET /v1/auth/email/status */
export interface EmailStatus {
  email: string
  email_verified: boolean
}

export interface CreateIdentityResponse {
  identity_id: string
  machine_id: string
  namespace_id: string
  created_at: string
}

/** GET/PATCH /v1/profile and the avatar calls: the caller's own profile. */
export interface Profile {
  identity_id: string
  name: string | null
  bio: string | null
  /** The user's own status line, not the account's status. */
  status: string | null
  /** A public link to the avatar image, usable directly in an `<img>`. */
  avatar_url: string | null
  updated_at: string | null
}

/** PATCH /v1/profile: an omitted field is kept, null or a blank string clears it. */
export interface ProfileChanges {
  name?: string | null
  bio?: string | null
  status?: string | null
}

export interface Identity {
  identity_id: string
  identity_signing_public_key: string
  status: 'active' | 'disabled' | 'frozen' | 'deleted'
  created_at: string
}

export interface TierStatus {
  tier: 'managed' | 'self_sovereign' | string
  auth_methods_count: number
  can_upgrade: boolean
  upgrade_requirements: string[]
  /** The upgrade needs a sign-in at most this many seconds old. */
  reauth_max_age_seconds?: number
}

/** POST /v1/identity/upgrade */
export interface UpgradeResponse {
  success: boolean
  identity_id: string
  tier: string
  identity_signing_public_key: string
  machine_id: string
  handover_signature: string
  previous_public_key: string
  upgraded_at: string
  message: string
}

export interface ChallengeResponse {
  challenge_id: string
  challenge: string
  expires_at: string
}

export interface RefreshResponse {
  access_token: string
  refresh_token: string
  expires_at: string
}

export interface Machine {
  machine_id: string
  device_name: string
  device_platform: string
  created_at: string
  last_used_at: string | null
  revoked: boolean
}

export interface Credential {
  method_type: 'email' | 'oauth' | 'wallet'
  method_id: string
  primary: boolean
  verified: boolean
  /** When ownership was proven; null when unverified or verified before times were recorded. */
  verified_at: string | null
  /** How ownership was proven; null only when unverified. */
  verification_method: VerificationMethod | null
  /** Provider that vouched for the account (`google`, `x`, `epic`) when the method is `oauth`. */
  verification_provider: string | null
  created_at: string
  last_used_at: string | null
}

/** How a sign-in method's ownership was proven (GET /v1/credentials). */
export type VerificationMethod = 'email_link' | 'wallet_signature' | 'oauth'

/** Answer of the OAuth initiate endpoints; the browser keeps state and verifier. */
export interface OAuthStart {
  authorization_url: string
  state: string
  code_verifier: string
}

/** A single-use nonce and the EIP-4361 (SIWE) message to sign with it. */
export interface WalletNonce {
  nonce: string
  message: string
  domain: string
  uri: string
  address: string
  chain_id: string
  issued_at: string
  expiration_time: string | null
}

export interface Namespace {
  namespace_id: string
  name: string
  owner_identity_id: string
  active: boolean
  created_at: string
}

export type NamespaceRole = 'owner' | 'admin' | 'member'

export interface NamespaceMember {
  identity_id: string
  namespace_id: string
  role: NamespaceRole
  joined_at: string
}

/** A pending invite to join a namespace; the invitee becomes a member on accept. */
export interface NamespaceInvite {
  namespace_id: string
  /** Only in the invitee's own invite list. */
  namespace_name?: string
  identity_id: string
  role: NamespaceRole
  invited_by: string
  created_at: string
  expires_at: string
}

export interface Health {
  status: string
  version: string
  timestamp: number
}

export interface Readiness {
  status: string
  database: string
  timestamp: number
}

export interface Introspection {
  active: boolean
  identity_id?: string | null
  machine_id?: string | null
  namespace_id?: string | null
  capabilities?: string[] | null
  scope?: string[] | null
  revocation_epoch?: number | null
  exp?: number | null
}
