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
}

export interface CreateIdentityResponse {
  identity_id: string
  machine_id: string
  namespace_id: string
  created_at: string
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
  created_at: string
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
