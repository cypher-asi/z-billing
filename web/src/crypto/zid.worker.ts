/// <reference lib="webworker" />
/**
 * Crypto worker: loads zid-web (WebAssembly) and answers CryptoOps.
 *
 * Secrets (passphrases, passwords, vault contents) arrive here and are only
 * handed to WASM; nothing is logged. Errors carry zid-web's user-safe text.
 */
import init, {
  createIdentity,
  inspectEnrollmentToken,
  OpaqueLogin,
  OpaqueRegistration,
  prepareEnrollment,
  recoverIdentity,
  UnlockedDevice,
  upgradeIdentity,
} from '../wasm/pkg/zid_web.js'
import wasmUrl from '../wasm/pkg/zid_web_bg.wasm?url'
import type { CryptoOp, CryptoOps, WorkerRequest, WorkerResponse } from './types'

const ready = init({ module_or_path: wasmUrl })
const registrations = new Map<number, OpaqueRegistration>()
const logins = new Map<number, OpaqueLogin>()
let nextHandle = 1

function withDevice<T>(vault: string, passphrase: string, action: (device: UnlockedDevice) => T): T {
  const device = UnlockedDevice.unlock(vault, passphrase)
  try {
    return action(device)
  } finally {
    device.free()
  }
}

function take<T>(map: Map<number, T>, handle: number): T {
  const value = map.get(handle)
  map.delete(handle)
  if (!value) throw new Error('This step expired. Please start again.')
  return value
}

const ops: CryptoOps = {
  createIdentity: ({ device, namespace, passphrase, now }) =>
    JSON.parse(createIdentity(JSON.stringify(device), namespace, passphrase, now)),
  recoverIdentity: ({ identityId, shards, device, passphrase, now }) =>
    JSON.parse(recoverIdentity(identityId, JSON.stringify(shards), JSON.stringify(device), passphrase, now)),
  upgradeIdentity: ({ identityId, device, passphrase, now }) =>
    JSON.parse(upgradeIdentity(identityId, JSON.stringify(device), passphrase, now)),
  prepareEnrollment: ({ identityId, device, passphrase }) =>
    JSON.parse(prepareEnrollment(identityId, JSON.stringify(device), passphrase)),
  inspectEnrollmentToken: ({ token }) => JSON.parse(inspectEnrollmentToken(token)),
  signChallenge: ({ vault, passphrase, challenge }) =>
    withDevice(vault, passphrase, (device) => device.signChallenge(challenge)),
  authorizeEnrollment: ({ vault, passphrase, token, shards, now }) =>
    withDevice(vault, passphrase, (device) =>
      JSON.parse(device.authorizeEnrollment(token, JSON.stringify(shards), now)),
    ),
  reseal: ({ vault, passphrase, newPassphrase }) =>
    withDevice(vault, passphrase, (device) => device.reseal(newPassphrase)),
  opaqueRegisterStart: ({ password }) => {
    const registration = new OpaqueRegistration(password)
    const handle = nextHandle++
    registrations.set(handle, registration)
    return { handle, request: registration.request }
  },
  opaqueRegisterFinish: ({ handle, password, response }) => take(registrations, handle).finish(password, response),
  opaqueLoginStart: ({ password }) => {
    const login = new OpaqueLogin(password)
    const handle = nextHandle++
    logins.set(handle, login)
    return { handle, request: login.request }
  },
  opaqueLoginFinish: ({ handle, password, response }) => take(logins, handle).finish(password, response),
  opaqueDiscard: ({ handle }) => {
    registrations.get(handle)?.free()
    logins.get(handle)?.free()
    registrations.delete(handle)
    logins.delete(handle)
    return null
  },
}

function run<K extends CryptoOp>(op: K, args: Parameters<CryptoOps[K]>[0]): unknown {
  const fn = ops[op] as (a: Parameters<CryptoOps[K]>[0]) => unknown
  return fn(args)
}

self.onmessage = async (event: MessageEvent<WorkerRequest>) => {
  const { id, op, args } = event.data
  let reply: WorkerResponse
  try {
    await ready
    reply = { id, ok: true, value: run(op, args) }
  } catch (error) {
    reply = { id, ok: false, error: error instanceof Error ? error.message : 'Unexpected error' }
  }
  self.postMessage(reply)
}
