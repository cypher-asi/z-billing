/** Shared helpers for the end-to-end tests: API calls and sessions. */
import { createHash, randomInt } from 'node:crypto'
import { expect, type Page } from '@playwright/test'
import { BASE_URL, CLIENT_IP_HEADER } from '../playwright.config'
import { TestWallet } from './wallet'

export interface Login {
  access_token: string
  refresh_token: string
  session_id: string
  machine_id: string
  expires_at: string
  identity_id?: string
}

/** A fresh client IP, so each test has its own server rate-limit bucket. */
export function freshIp(): string {
  return `10.${randomInt(256)}.${randomInt(256)}.${randomInt(1, 255)}`
}

/** Give every request of `page` its own client IP; returns it. */
export async function isolate(page: Page): Promise<string> {
  const ip = freshIp()
  await page.context().setExtraHTTPHeaders({ [CLIENT_IP_HEADER]: ip })
  return ip
}

async function post<T>(path: string, body: unknown, ip: string): Promise<T> {
  const res = await fetch(`${BASE_URL}${path}`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', [CLIENT_IP_HEADER]: ip },
    body: JSON.stringify(body),
  })
  const text = await res.text()
  if (!res.ok) throw new Error(`${path} answered ${res.status}: ${text}`)
  return JSON.parse(text) as T
}

/** Create a real account through the wallet sign-up API. */
export async function createWalletAccount(wallet = new TestWallet()): Promise<{ wallet: TestWallet; login: Login }> {
  const ip = freshIp()
  const nonce = await post<{ message: string }>('/v1/identity/wallet/challenge', { address: wallet.address }, ip)
  const login = await post<Login>(
    '/v1/identity/wallet/verify',
    { message: nonce.message, signature: wallet.signText(nonce.message), namespace_name: null },
    ip,
  )
  return { wallet, login }
}

/** Store `login` as the app's session, then open `path`. */
export async function signInAs(page: Page, login: Login, path = '/account'): Promise<void> {
  await page.goto('/status')
  await page.evaluate((l) => {
    const session = {
      accessToken: l.access_token,
      refreshToken: l.refresh_token,
      sessionId: l.session_id,
      machineId: l.machine_id,
      expiresAt: Date.parse(l.expires_at),
      method: 'wallet',
    }
    localStorage.setItem('zid.session', JSON.stringify(session))
  }, login)
  await page.goto(path)
}

/** PKCE S256 challenge of `verifier`. */
export function s256(verifier: string): string {
  return createHash('sha256').update(verifier).digest('base64url')
}

/** Fail the test on any Content-Security-Policy violation or page error. */
export function watchConsole(page: Page): () => void {
  const problems: string[] = []
  page.on('console', (msg) => {
    if (msg.type() === 'error' && /Content Security Policy|Refused to/i.test(msg.text())) problems.push(msg.text())
  })
  page.on('pageerror', (error) => problems.push(error.message))
  return () => expect(problems).toEqual([])
}
