/**
 * zid-server wallet endpoints (Sign-In with Ethereum, EIP-4361).
 *
 * Each flow asks for a nonce and the exact message to sign, then posts the
 * message with the wallet's signature. Sign-in, sign-up and linking nonces
 * are separate: a message signed for one is refused by the others.
 */
import { request } from './client'
import type { IdentityCreationResponse, LoginResponse, WalletNonce } from './types'
import type { Authed } from './zid'

export interface SignedMessage {
  message: string
  signature: string
}

export const walletSignInNonce = (address: string) =>
  request<WalletNonce>('/v1/auth/wallet/nonce', { method: 'POST', body: { address } })

export const walletSignIn = (signed: SignedMessage) =>
  request<LoginResponse>('/v1/auth/login/wallet', { method: 'POST', body: signed })

export const walletSignUpNonce = (address: string) =>
  request<WalletNonce>('/v1/identity/wallet/challenge', { method: 'POST', body: { address } })

export const walletSignUp = (signed: SignedMessage) =>
  request<IdentityCreationResponse>('/v1/identity/wallet/verify', {
    method: 'POST',
    body: { ...signed, namespace_name: null },
  })

export const walletLinkNonce = (call: Authed, address: string) =>
  call<WalletNonce>('/v1/credentials/wallet/nonce', { method: 'POST', body: { address } })

export const walletLink = (call: Authed, signed: SignedMessage) =>
  call<{ message: string }>('/v1/credentials/wallet', { method: 'POST', body: signed })
