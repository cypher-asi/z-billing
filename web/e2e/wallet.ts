/**
 * A test Ethereum wallet: a random secp256k1 key that signs EIP-191
 * `personal_sign` messages, plus a mock EIP-1193 `window.ethereum` for pages.
 */
import { secp256k1 } from '@noble/curves/secp256k1.js'
import { keccak_256 } from '@noble/hashes/sha3.js'
import type { Page } from '@playwright/test'

const hex = (bytes: Uint8Array) => Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('')

function fromHex(value: string): Uint8Array {
  const clean = value.startsWith('0x') ? value.slice(2) : value
  return Uint8Array.from(clean.match(/../g) ?? [], (pair) => parseInt(pair, 16))
}

export class TestWallet {
  readonly privateKey = secp256k1.utils.randomSecretKey()
  readonly address: string

  constructor() {
    const publicKey = secp256k1.getPublicKey(this.privateKey, false).slice(1)
    this.address = `0x${hex(keccak_256(publicKey).slice(-20))}`
  }

  /** EIP-191 signature of `message` (UTF-8 bytes), as 0x r||s||v. */
  sign(message: Uint8Array): string {
    const prefix = new TextEncoder().encode(`\x19Ethereum Signed Message:\n${message.length}`)
    const digest = keccak_256(new Uint8Array([...prefix, ...message]))
    const recovered = secp256k1.sign(digest, this.privateKey, { prehash: false, format: 'recovered' })
    const signature = secp256k1.Signature.fromBytes(recovered, 'recovered')
    const recovery = signature.recovery ?? 0
    return `0x${hex(signature.toBytes('compact'))}${(27 + recovery).toString(16)}`
  }

  signText(message: string): string {
    return this.sign(new TextEncoder().encode(message))
  }

  /** Answer the wallet requests the app makes. */
  handle(method: string, params: unknown[]): unknown {
    if (method === 'eth_requestAccounts' || method === 'eth_accounts') return [this.address]
    if (method === 'personal_sign') return this.sign(fromHex(String(params[0])))
    throw Object.assign(new Error(`Unsupported method ${method}`), { code: 4200 })
  }
}

/**
 * Give `page` a `window.ethereum` backed by the wallet `current()` returns
 * at the time of each request (so a test can switch wallets).
 */
export async function installWallet(page: Page, current: () => TestWallet): Promise<void> {
  await page.exposeFunction('__e2eWallet', (method: string, params: unknown[]) => current().handle(method, params))
  await page.addInitScript(() => {
    const bridge = (window as unknown as { __e2eWallet: (m: string, p: unknown[]) => Promise<unknown> }).__e2eWallet
    ;(window as unknown as { ethereum: unknown }).ethereum = {
      request: ({ method, params }: { method: string; params?: unknown[] }) => bridge(method, params ?? []),
    }
  })
}
