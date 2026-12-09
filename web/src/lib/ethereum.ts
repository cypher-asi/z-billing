/**
 * The browser wallet (EIP-1193 `window.ethereum`): connect an account and
 * sign a Sign-In with Ethereum message with `personal_sign`.
 *
 * Messages come from zid-server; before asking the wallet to sign, the app
 * checks the message is for this site and this address, so a signature
 * made here can only sign in here.
 */
import type { WalletNonce } from '@/api/types'

interface Eip1193Provider {
  request(args: { method: string; params?: unknown[] }): Promise<unknown>
}

const ADDRESS = /^0x[0-9a-fA-F]{40}$/
const SIGNATURE = /^0x[0-9a-fA-F]{128,130}$/

function provider(): Eip1193Provider | null {
  const candidate: unknown = (window as { ethereum?: unknown }).ethereum
  if (candidate && typeof candidate === 'object' && typeof (candidate as Eip1193Provider).request === 'function') {
    return candidate as Eip1193Provider
  }
  return null
}

/** Whether this browser has a wallet extension. */
export function hasWallet(): boolean {
  return provider() !== null
}

/** A message for display from a wallet (EIP-1193) error. */
export function walletErrorMessage(error: unknown): string {
  const code = (error as { code?: unknown } | null)?.code
  if (code === 4001) return 'You cancelled the request in your wallet.'
  if (code === -32002) return 'Your wallet already has a request open. Finish or close it, then try again.'
  if (code === 4100) return 'Your wallet did not allow this site to use the account. Unlock it and try again.'
  return 'Your wallet could not complete the request. Please try again.'
}

async function walletRequest(method: string, params?: unknown[]): Promise<unknown> {
  const wallet = provider()
  if (!wallet) throw new Error('No browser wallet found. Install a wallet extension such as MetaMask, then reload this page.')
  try {
    return await wallet.request(params ? { method, params } : { method })
  } catch (error) {
    throw new Error(walletErrorMessage(error))
  }
}

/** Ask the wallet for an account; resolves to its address. */
export async function connectWallet(): Promise<string> {
  const accounts = await walletRequest('eth_requestAccounts')
  const address = Array.isArray(accounts) ? accounts[0] : undefined
  if (typeof address !== 'string' || !ADDRESS.test(address)) throw new Error('Your wallet did not share an account.')
  return address
}

/** UTF-8 text as 0x-prefixed hex, the form `personal_sign` expects. */
export function utf8ToHex(text: string): string {
  const bytes = new TextEncoder().encode(text)
  return `0x${Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('')}`
}

/** Sign `message` with `address`; resolves to the hex signature. */
export async function signMessage(address: string, message: string): Promise<string> {
  const signature = await walletRequest('personal_sign', [utf8ToHex(message), address])
  if (typeof signature !== 'string' || !SIGNATURE.test(signature)) throw new Error('Your wallet returned an invalid signature.')
  return signature
}

/** Why `nonce` must not be signed on `host` by `address`, or null when it may. */
export function nonceProblem(nonce: WalletNonce, host: string, address: string): string | null {
  if (nonce.domain !== host || !nonce.message.startsWith(`${host} wants you to sign in with your `)) {
    return 'The message to sign is for another site, so it was not sent to your wallet.'
  }
  if (nonce.address.toLowerCase() !== address.toLowerCase() || !nonce.message.includes(`\n${nonce.address}\n`)) {
    return 'The message to sign names another address, so it was not sent to your wallet.'
  }
  if (!nonce.message.includes(`Nonce: ${nonce.nonce}`)) return 'The message to sign is malformed.'
  return null
}
