/**
 * Wallet sign-in, sign-up and linking: connect the wallet, get a nonce and
 * message from the server, check the message, sign it, send it back.
 */
import { ApiError } from '@/api/client'
import type { IdentityCreationResponse, LoginResponse, WalletNonce } from '@/api/types'
import {
  walletLink,
  walletLinkNonce,
  walletSignIn,
  walletSignInNonce,
  walletSignUp,
  walletSignUpNonce,
  type SignedMessage,
} from '@/api/wallet'
import type { Authed } from '@/api/zid'
import { connectWallet, nonceProblem, signMessage } from '@/lib/ethereum'

const HAS_ACCOUNT = 'This wallet already has a zid account. Sign in with it instead.'
const LINKED_ELSEWHERE = 'This wallet already belongs to a zid account, so it cannot be linked to this one.'

/** Call `action`, turning the server's "wallet already linked" (409) into `conflict`. */
async function withConflict<T>(conflict: string, action: () => Promise<T>): Promise<T> {
  try {
    return await action()
  } catch (error) {
    if (error instanceof ApiError && error.status === 409) throw new Error(conflict)
    throw error
  }
}

async function signNonce(address: string, getNonce: (address: string) => Promise<WalletNonce>): Promise<SignedMessage> {
  const nonce = await getNonce(address)
  const problem = nonceProblem(nonce, window.location.host, address)
  if (problem) throw new Error(problem)
  return { message: nonce.message, signature: await signMessage(address, nonce.message) }
}

export type WalletSignInResult = { kind: 'signed-in'; login: LoginResponse } | { kind: 'no-account'; address: string }

/** Sign in with the wallet; a wallet without an account is reported, not an error. */
export async function signInWithWallet(): Promise<WalletSignInResult> {
  const address = await connectWallet()
  const signed = await signNonce(address, walletSignInNonce)
  try {
    return { kind: 'signed-in', login: await walletSignIn(signed) }
  } catch (error) {
    if (error instanceof ApiError && error.status === 404) return { kind: 'no-account', address }
    throw error
  }
}

/** Create an account for the wallet (`address`, or the one the wallet picks). */
export async function signUpWithWallet(address?: string): Promise<IdentityCreationResponse> {
  const account = address ?? (await connectWallet())
  return withConflict(HAS_ACCOUNT, async () => walletSignUp(await signNonce(account, walletSignUpNonce)))
}

/** Link the wallet to the signed-in account. */
export async function linkWallet(call: Authed): Promise<string> {
  const address = await connectWallet()
  await withConflict(LINKED_ELSEWHERE, async () =>
    walletLink(call, await signNonce(address, (a) => walletLinkNonce(call, a))),
  )
  return address
}
