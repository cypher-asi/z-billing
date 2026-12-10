/**
 * zid-server endpoints used by the app.
 *
 * Deferred (not offered in the app yet): Google/X/Epic OAuth and wallet
 * sign-in, whose server shapes are changing (PKCE, Sign-In with Ethereum).
 * Namespace calls live in `./namespaces`.
 *
 * Public calls use `request` directly; account calls take an `Authed`
 * requester from the session, which adds and refreshes the access token.
 */
import { request, type RequestOptions } from './client'
import type {
  ChallengeResponse,
  CreateIdentityResponse,
  Credential,
  EmailRegisterFinishResponse,
  Health,
  Identity,
  Introspection,
  LoginResponse,
  Machine,
  Readiness,
  RefreshResponse,
  TierStatus,
  UpgradeResponse,
} from './types'

export type Authed = <T>(path: string, options?: Omit<RequestOptions, 'token'>) => Promise<T>

const enc = encodeURIComponent

// --- Service status -------------------------------------------------------

export const getHealth = () => request<Health>('/health')
export const getReadiness = () => request<Readiness>('/ready')
export const getJwks = () => request<{ keys: Record<string, string>[] }>('/.well-known/jwks.json')

// --- Self-custody identities -----------------------------------------------

export const registerIdentity = (body: Record<string, unknown>) =>
  request<CreateIdentityResponse>('/v1/identity', { method: 'POST', body })

export const recoverIdentity = (body: Record<string, unknown>) =>
  request<{ identity_id: string; machine_id: string }>('/v1/identity/recovery', { method: 'POST', body })

export const getChallenge = (machineId: string) =>
  request<ChallengeResponse>(`/v1/auth/challenge?machine_id=${enc(machineId)}`)

export const loginMachine = (body: { challenge_id: string; machine_id: string; signature: string }) =>
  request<LoginResponse>('/v1/auth/login/machine', { method: 'POST', body })

// --- Email (OPAQUE) ---------------------------------------------------------

export const emailRegisterInit = (email: string, registrationRequest: string) =>
  request<{ registration_response: string }>('/v1/identity/email/register/init', {
    method: 'POST',
    body: { email, registration_request: registrationRequest },
  })

export const emailRegisterFinish = (email: string, registrationUpload: string) =>
  request<EmailRegisterFinishResponse>('/v1/identity/email/register/finish', {
    method: 'POST',
    body: { email, registration_upload: registrationUpload, namespace_name: null },
  })

export const emailLoginInit = (email: string, credentialRequest: string) =>
  request<{ credential_response: string; login_state_id: string }>('/v1/auth/login/email/init', {
    method: 'POST',
    body: { email, credential_request: credentialRequest },
  })

export const emailLoginFinish = (loginStateId: string, credentialFinalization: string) =>
  request<LoginResponse>('/v1/auth/login/email/finish', {
    method: 'POST',
    body: { login_state_id: loginStateId, credential_finalization: credentialFinalization, machine_id: null },
  })

// --- Sessions -------------------------------------------------------------------

export const refreshSession = (body: { refresh_token: string; session_id: string; machine_id: string }) =>
  request<RefreshResponse>('/v1/auth/refresh', { method: 'POST', body })

export const revokeSession = (call: Authed, sessionId: string) =>
  call<null>('/v1/session/revoke', { method: 'POST', body: { session_id: sessionId } })

export const revokeAllSessions = (call: Authed) => call<null>('/v1/session/revoke-all', { method: 'POST' })

export const introspect = (call: Authed, token: string) =>
  call<Introspection>('/v1/auth/introspect', { method: 'POST', body: { token } })

// --- Account --------------------------------------------------------------------

export const getMyIdentity = (call: Authed) => call<Identity>('/v1/identity')
export const getTier = (call: Authed) => call<TierStatus>('/v1/identity/tier')

export const upgradeIdentity = (call: Authed, body: Record<string, unknown>) =>
  call<UpgradeResponse>('/v1/identity/upgrade', { method: 'POST', body })

export const listMachines = (call: Authed) =>
  call<{ machines: Machine[] }>('/v1/machines').then((r) => r.machines)

export const enrollMachine = (call: Authed, body: Record<string, unknown>) =>
  call<{ machine_id: string; namespace_id: string; enrolled_at: string }>('/v1/machines/enroll', {
    method: 'POST',
    body,
  })

export const revokeMachine = (call: Authed, machineId: string, reason: string) =>
  call<null>(`/v1/machines/${enc(machineId)}`, { method: 'DELETE', body: { reason } })

export const listCredentials = (call: Authed) =>
  call<{ credentials: Credential[] }>('/v1/credentials').then((r) => r.credentials)

export const addEmailInit = (call: Authed, email: string, registrationRequest: string) =>
  call<{ registration_response: string }>('/v1/credentials/email/register/init', {
    method: 'POST',
    body: { email, registration_request: registrationRequest },
  })

export const addEmailFinish = (call: Authed, email: string, registrationUpload: string) =>
  call<{ message: string }>('/v1/credentials/email/register/finish', {
    method: 'POST',
    body: { email, registration_upload: registrationUpload },
  })

export const removeCredential = (call: Authed, methodType: string, methodId: string) =>
  call<null>(`/v1/credentials/${enc(methodType)}/${enc(methodId)}`, { method: 'DELETE' })

export const setPrimaryCredential = (call: Authed, methodType: string, methodId: string) =>
  call<{ message: string }>(`/v1/credentials/${enc(methodType)}/${enc(methodId)}/primary`, { method: 'PUT' })
