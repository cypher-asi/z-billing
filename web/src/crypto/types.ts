/**
 * Messages between the page and the crypto worker (zid.worker.ts).
 *
 * The worker runs zid-web (WebAssembly) off the main thread so key
 * generation and the Argon2id passphrase hash never freeze the page.
 * Every operation is stateless except OPAQUE, whose client state lives in
 * the worker between the two network round trips, keyed by a handle.
 */

export interface DeviceLabel {
  device_name: string
  device_platform: string
}

/** A new or recovered self-custody identity. */
export interface CreatedIdentity {
  /** Body for POST /v1/identity or /v1/identity/recovery. */
  request: Record<string, unknown>
  /** Encrypted device vault JSON (stored in this browser). */
  vault: string
  /** The three recovery phrases the user keeps; shown once. */
  user_shards: string[]
  identity_id: string
  machine_id: string
  fingerprint: string
}

export interface PreparedEnrollment {
  token: string
  vault: string
  machine_id: string
  fingerprint: string
}

export interface EnrollmentSummary {
  identity_id: string
  machine_id: string
  device_name: string
  device_platform: string
  fingerprint: string
}

export interface CryptoOps {
  createIdentity: (a: { device: DeviceLabel; namespace: string; passphrase: string; now: number }) => CreatedIdentity
  recoverIdentity: (a: {
    identityId: string
    shards: string[]
    device: DeviceLabel
    passphrase: string
    now: number
  }) => CreatedIdentity
  /** New keys for a managed identity's upgrade; `request` is the upgrade body. */
  upgradeIdentity: (a: { identityId: string; device: DeviceLabel; passphrase: string; now: number }) => CreatedIdentity
  prepareEnrollment: (a: { identityId: string; device: DeviceLabel; passphrase: string }) => PreparedEnrollment
  inspectEnrollmentToken: (a: { token: string }) => EnrollmentSummary
  signChallenge: (a: { vault: string; passphrase: string; challenge: string }) => string
  authorizeEnrollment: (a: {
    vault: string
    passphrase: string
    token: string
    shards: string[]
    now: number
  }) => Record<string, unknown>
  reseal: (a: { vault: string; passphrase: string; newPassphrase: string }) => string
  opaqueRegisterStart: (a: { password: string }) => { handle: number; request: string }
  opaqueRegisterFinish: (a: { handle: number; password: string; response: string }) => string
  opaqueLoginStart: (a: { password: string }) => { handle: number; request: string }
  opaqueLoginFinish: (a: { handle: number; password: string; response: string }) => string
  opaqueDiscard: (a: { handle: number }) => null
}

export type CryptoOp = keyof CryptoOps

export interface WorkerRequest<K extends CryptoOp = CryptoOp> {
  id: number
  op: K
  args: Parameters<CryptoOps[K]>[0]
}

export type WorkerResponse =
  | { id: number; ok: true; value: unknown }
  | { id: number; ok: false; error: string }
