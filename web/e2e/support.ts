/** Shared helpers for the end-to-end tests: API calls and sessions. */
import { createHash, randomInt } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { expect, type Page } from '@playwright/test'
import { BASE_URL, CLIENT_IP_HEADER, SERVER_LOG } from '../playwright.config'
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

async function post<T>(path: string, body: unknown, ip: string, token?: string): Promise<T> {
  const res = await fetch(`${BASE_URL}${path}`, {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
      [CLIENT_IP_HEADER]: ip,
      ...(token ? { Authorization: `Bearer ${token}` } : {}),
    },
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

/** Accept, as `login`, its pending invite to the namespace `namespaceId`. */
export async function acceptInvite(login: Login, namespaceId: string): Promise<void> {
  await post(`/v1/namespaces/${encodeURIComponent(namespaceId)}/invites/accept`, {}, freshIp(), login.access_token)
}

/**
 * Store `login` as the app's session, then open `path`. With `fresh`, the
 * session counts as a sign-in made just now (as actions that need a recent
 * sign-in, such as the upgrade, check).
 */
export async function signInAs(page: Page, login: Login, path = '/account', fresh = false): Promise<void> {
  await page.goto('/status')
  await page.evaluate(
    ([l, isFresh]) => {
      const session = {
        accessToken: l.access_token,
        refreshToken: l.refresh_token,
        sessionId: l.session_id,
        machineId: l.machine_id,
        expiresAt: Date.parse(l.expires_at),
        method: 'wallet',
        ...(isFresh ? { signedInAt: Date.now() } : {}),
      }
      localStorage.setItem('zid.session', JSON.stringify(session))
    },
    [login, fresh] as const,
  )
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

/** A fresh, unique email address for one test. */
export function freshEmail(label: string): string {
  return `${label}-${Date.now().toString(36)}-${randomInt(1_000_000)}@e2e.example.com`
}

/** A password the app's policy accepts (the breach check is mocked out). */
export function freshPassword(): string {
  return `lantern walrus ${randomInt(1_000_000)} orbit`
}

/** Answer the password breach check (an external API) with "no breach". */
export async function stubBreachCheck(page: Page): Promise<void> {
  await page.route('https://api.pwnedpasswords.com/**', (route) => route.fulfill({ status: 200, body: '' }))
}

const ANSI = new RegExp(`${String.fromCharCode(27)}\\[[0-9;]*m`, 'g')

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

/** Links of `kind` emailed to `to`, oldest first, from the server log. */
function linksInLog(to: string, kind: 'verify-email' | 'reset-password'): string[] {
  let log = ''
  try {
    log = readFileSync(SERVER_LOG, 'utf8').replace(ANSI, '')
  } catch {
    return []
  }
  const pattern = new RegExp(`to=${escapeRegExp(to)} (?:(?!to=)[\\s\\S])*?(${escapeRegExp(BASE_URL)}/${kind}\\?token=[0-9A-Za-z_-]+)`, 'g')
  return [...log.matchAll(pattern)].map((m) => m[1] ?? '')
}

/**
 * The newest `kind` link emailed to `to` (the server's `log` email
 * provider). Emails are sent in the background, so this waits for it; pass
 * `count` to wait for that many links to `to` in total.
 */
export async function emailedLink(to: string, kind: 'verify-email' | 'reset-password', count = 1): Promise<string> {
  await expect.poll(() => linksInLog(to, kind).length, { timeout: 10_000 }).toBeGreaterThanOrEqual(count)
  return linksInLog(to, kind).at(-1) ?? ''
}

/**
 * Start an email sign-up on /signup. No account exists yet: it is created
 * once the emailed link is opened in this browser, which keeps the
 * sign-up's secret (web/src/lib/pendingSignUp.ts).
 */
export async function startEmailSignUp(page: Page, email: string, password: string): Promise<void> {
  await page.goto('/signup')
  await page.getByRole('button', { name: /Email and password/ }).click()
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByLabel('Password', { exact: true }).fill(password)
  await page.getByLabel('Confirm password').fill(password)
  await page.getByRole('button', { name: 'Create account' }).click()
  await expect(page.getByRole('heading', { name: 'Check your email' })).toBeVisible()
  await expect(page.getByText(`We sent an email to ${email}`)).toBeVisible()
}

/** Submit the email tab of /signin; the caller checks the outcome. */
export async function signInWithEmail(page: Page, email: string, password: string): Promise<void> {
  await page.goto('/signin')
  await page.getByRole('tab', { name: 'Email' }).click()
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByLabel('Password', { exact: true }).fill(password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
}

/**
 * Create a verified email account through the UI (sign up, open the emailed
 * link in the same browser, sign in) and end on /account, signed in just now.
 */
export async function createEmailAccount(page: Page, email: string, password: string): Promise<void> {
  await startEmailSignUp(page, email, password)
  await page.goto(await emailedLink(email, 'verify-email'))
  await expect(page.getByText(`${email} is verified`)).toBeVisible()
  await signInWithEmail(page, email, password)
  await expect(page).toHaveURL(`${BASE_URL}/account`)
}
