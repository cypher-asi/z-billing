/**
 * Multi-step account flows: each combines the crypto worker with API calls.
 *
 * Self-custody: private keys are made and used in the worker; only public
 * keys and signatures are sent. The encrypted vault is saved in this browser
 * only after the server accepted the request it belongs to.
 * Email: OPAQUE, so the password itself is never sent.
 */
import type { EmailRegisterFinishResponse, LoginResponse } from '@/api/types'
import {
  addEmailFinish,
  addEmailInit,
  emailLoginFinish,
  emailLoginInit,
  emailRegisterFinish,
  emailRegisterInit,
  enrollMachine,
  getChallenge,
  loginMachine,
  recoverIdentity,
  registerIdentity,
  type Authed,
} from '@/api/zid'
import { crypto, nowSeconds } from '@/crypto/zid'
import type { CreatedIdentity, DeviceLabel, PreparedEnrollment } from '@/crypto/types'
import { savePendingSignUp } from '@/lib/pendingSignUp'
import { saveVault, vaultSummary } from '@/session/storage'

const PERSONAL_NAMESPACE = 'Personal'

/** The label of this browser as a device named `deviceName`. */
export function deviceLabel(deviceName: string): DeviceLabel {
  return { device_name: deviceName.trim(), device_platform: 'web' }
}

/** Sign in with the self-custody keys stored in this browser. */
export async function signInWithDevice(vault: string, passphrase: string): Promise<LoginResponse> {
  const summary = vaultSummary(vault)
  if (!summary) throw new Error('The keys saved in this browser could not be read.')
  const challenge = await getChallenge(summary.machine_id)
  const signature = await crypto('signChallenge', { vault, passphrase, challenge: challenge.challenge })
  return loginMachine({ challenge_id: challenge.challenge_id, machine_id: summary.machine_id, signature })
}

/** Create a self-custody account with this browser as its first device. */
export async function createSelfCustodyAccount(deviceName: string, passphrase: string): Promise<CreatedIdentity> {
  const created = await crypto('createIdentity', {
    device: deviceLabel(deviceName),
    namespace: PERSONAL_NAMESPACE,
    passphrase,
    now: nowSeconds(),
  })
  await registerIdentity(created.request)
  saveVault(created.vault)
  return created
}

/** Recover an account onto this browser from recovery phrases. */
export async function recoverAccount(
  identityId: string,
  phrases: string[],
  deviceName: string,
  passphrase: string,
): Promise<CreatedIdentity> {
  const recovered = await crypto('recoverIdentity', {
    identityId,
    shards: phrases,
    device: deviceLabel(deviceName),
    passphrase,
    now: nowSeconds(),
  })
  await recoverIdentity(recovered.request)
  saveVault(recovered.vault)
  return recovered
}

/** Make this browser's keys and the code another device approves. */
export async function prepareJoin(identityId: string, deviceName: string, passphrase: string): Promise<PreparedEnrollment> {
  const prepared = await crypto('prepareEnrollment', { identityId, device: deviceLabel(deviceName), passphrase })
  saveVault(prepared.vault)
  return prepared
}

/** Approve another device's code from this (signed-in, self-custody) browser. */
export async function approveDevice(
  call: Authed,
  vault: string,
  passphrase: string,
  code: string,
  phrases: string[],
): Promise<void> {
  const body = await crypto('authorizeEnrollment', { vault, passphrase, token: code, shards: phrases, now: nowSeconds() })
  await enrollMachine(call, body)
}

/** Run an OPAQUE registration and hand the upload to `finish`. */
async function opaqueRegister<T>(
  password: string,
  init: (request: string) => Promise<{ registration_response: string }>,
  finish: (upload: string) => Promise<T>,
): Promise<T> {
  const { handle, request } = await crypto('opaqueRegisterStart', { password })
  try {
    const { registration_response } = await init(request)
    const upload = await crypto('opaqueRegisterFinish', { handle, password, response: registration_response })
    return await finish(upload)
  } finally {
    void crypto('opaqueDiscard', { handle })
  }
}

/**
 * Start a managed account with email and password. The server answers the
 * same for every address and emails a link; the account exists once the
 * link is opened in this browser (which keeps the sign-up's secret, replacing
 * any earlier one), then the user signs in.
 */
export async function signUpWithEmail(email: string, password: string): Promise<EmailRegisterFinishResponse> {
  const address = email.trim()
  const finished = await opaqueRegister(
    password,
    (request) => emailRegisterInit(address, request),
    (upload) => emailRegisterFinish(address, upload),
  )
  savePendingSignUp(finished.pending_sign_up_secret, address)
  return finished
}

/** Add an email and password sign-in to the signed-in account. */
export function addEmailSignIn(call: Authed, email: string, password: string): Promise<{ message: string }> {
  const address = email.trim()
  return opaqueRegister(
    password,
    (request) => addEmailInit(call, address, request),
    (upload) => addEmailFinish(call, address, upload),
  )
}

/** Sign in with email and password. */
export async function signInWithEmail(email: string, password: string): Promise<LoginResponse> {
  const { handle, request } = await crypto('opaqueLoginStart', { password })
  try {
    const init = await emailLoginInit(email.trim(), request)
    const finalization = await crypto('opaqueLoginFinish', { handle, password, response: init.credential_response })
    return await emailLoginFinish(init.login_state_id, finalization)
  } finally {
    void crypto('opaqueDiscard', { handle })
  }
}
