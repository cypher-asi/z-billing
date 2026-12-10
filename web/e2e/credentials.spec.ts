/**
 * Sign-in methods on the account page against the real local server:
 * listing, choosing the primary method and removing methods, and signing in
 * again before adding one.
 */
import { expect, test, type Page } from '@playwright/test'
import { BASE_URL } from '../playwright.config'
import {
  createEmailAccount,
  createWalletAccount,
  emailedLink,
  freshEmail,
  freshPassword,
  isolate,
  signInAs,
  stubBreachCheck,
  watchConsole,
} from './support'
import { installWallet, TestWallet } from './wallet'

const LAST_METHOD = 'This is your only way to sign in, so it cannot be removed.'
/** Verification lines of methods verified just now (credentials.ts verificationSummary). */
const VERIFIED_BY_WALLET = /Verified by wallet signature on \S/
const VERIFIED_BY_EMAIL = /Verified by email link on \S/

test.beforeEach(async ({ page }) => {
  await isolate(page)
  await stubBreachCheck(page)
})

/** The label the app shows for a wallet (format.ts shortId). */
const walletLabel = (wallet: TestWallet) => `${wallet.address.slice(0, 8)}…${wallet.address.slice(-4)}`

/** The sign-in methods list's row for `label`. */
const methodRow = (page: Page, label: string) =>
  page.locator('section', { has: page.getByRole('heading', { name: 'Sign-in methods' }) }).getByRole('listitem').filter({ hasText: label })

/** Accept every confirm prompt, recording its question. */
function acceptPrompts(page: Page): string[] {
  const questions: string[] = []
  page.on('dialog', async (dialog) => {
    questions.push(dialog.message())
    await dialog.accept()
  })
  return questions
}

test('wallets are listed, one is made primary and the other removed; the last one stays', async ({ page }) => {
  const clean = watchConsole(page)
  const { wallet: first, login } = await createWalletAccount()
  const second = new TestWallet()
  await installWallet(page, () => second)
  const questions = acceptPrompts(page)
  await signInAs(page, login, '/account', true)

  const firstRow = methodRow(page, walletLabel(first))
  await expect(firstRow).toContainText('Ethereum wallet')
  await expect(firstRow).toContainText(VERIFIED_BY_WALLET)
  await expect(firstRow.getByText('Primary', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: `Make ${walletLabel(first)} primary` })).toHaveCount(0)

  // The only method cannot be removed (409).
  await page.getByRole('button', { name: `Remove ${walletLabel(first)}` }).click()
  await expect(page.getByText(LAST_METHOD)).toBeVisible()
  expect(questions.at(-1)).toContain('It is your primary sign-in method')

  await page.getByRole('button', { name: 'Link Ethereum wallet' }).click()
  const secondRow = methodRow(page, walletLabel(second))
  await expect(secondRow).toBeVisible()
  await expect(secondRow.getByText('Primary', { exact: true })).toHaveCount(0)
  await expect(secondRow).toContainText(VERIFIED_BY_WALLET)

  await page.getByRole('button', { name: `Make ${walletLabel(second)} primary` }).click()
  await expect(secondRow.getByText('Primary', { exact: true })).toBeVisible()
  await expect(firstRow.getByText('Primary', { exact: true })).toHaveCount(0)

  await page.getByRole('button', { name: `Remove ${walletLabel(first)}` }).click()
  expect(questions.at(-1)).toBe(`Remove wallet ${walletLabel(first)}? It will no longer sign in to this account.`)
  await expect(firstRow).toHaveCount(0)
  await expect(secondRow.getByText('Primary', { exact: true })).toBeVisible()

  // Still listed after a reload: the server kept the change.
  await page.reload()
  await expect(methodRow(page, walletLabel(second)).getByText('Primary', { exact: true })).toBeVisible()
  await expect(methodRow(page, walletLabel(first))).toHaveCount(0)
  clean()
})

async function addEmail(page: Page, email: string) {
  await page.getByRole('button', { name: 'Add email' }).click()
  const form = page.locator('form', { has: page.getByRole('heading', { name: 'Add email sign-in' }) })
  await form.getByLabel('Email', { exact: true }).fill(email)
  const password = freshPassword()
  await form.getByLabel('Password', { exact: true }).fill(password)
  await form.getByLabel('Confirm password').fill(password)
  await form.getByRole('button', { name: 'Add email' }).click()
  await expect(page.getByText(`Check ${email} for a link`)).toBeVisible()
}

test('email addresses are listed and removed, the primary one with a warning', async ({ page }) => {
  const clean = watchConsole(page)
  const first = freshEmail('first')
  const second = freshEmail('second')
  const questions = acceptPrompts(page)
  // A sign-in made just now: removing a method needs a recent one.
  await createEmailAccount(page, first, freshPassword())

  const firstRow = methodRow(page, first)
  await expect(firstRow).toContainText('Email and password')
  await expect(firstRow).toContainText(VERIFIED_BY_EMAIL)
  await expect(firstRow.getByText('Primary', { exact: true })).toBeVisible()

  await addEmail(page, second)
  await page.goto(await emailedLink(second, 'verify-email'))
  // Wait for the link's answer: leaving the page earlier can cancel it.
  await expect(page.getByText(`${second} is verified`)).toBeVisible()
  await page.goto('/account')
  const secondRow = methodRow(page, second)
  await expect(secondRow).toBeVisible()
  await expect(secondRow).toContainText(VERIFIED_BY_EMAIL)
  await expect(secondRow.getByText('Primary', { exact: true })).toHaveCount(0)

  await page.getByRole('button', { name: `Remove ${first}` }).click()
  expect(questions.at(-1)).toBe(
    `Remove ${first}? It will no longer sign in to this account. It is your primary sign-in method, so another of your methods becomes primary.`,
  )
  await expect(firstRow).toHaveCount(0)
  await expect(secondRow.getByText('Primary', { exact: true })).toBeVisible()
  clean()
})

test('a method removed elsewhere is explained and the list refreshed (404)', async ({ page }) => {
  const { wallet, login } = await createWalletAccount()
  await page.route('**/v1/credentials/wallet/*', (route) =>
    route.request().method() === 'DELETE'
      ? route.fulfill({ status: 404, json: { error: { code: 'NOT_FOUND', message: 'Sign-in method not found' } } })
      : route.fallback(),
  )
  acceptPrompts(page)
  await signInAs(page, login)
  await page.getByRole('button', { name: `Remove ${walletLabel(wallet)}` }).click()
  await expect(page.getByText('This sign-in method is no longer on your account.')).toBeVisible()
  await expect(methodRow(page, walletLabel(wallet))).toBeVisible()
})

const CONFIRM = 'For your security, confirm it is you: sign in again'

test('an older sign-in is asked to sign in again before adding a method, then comes back', async ({ page }) => {
  const clean = watchConsole(page)
  const { wallet, login } = await createWalletAccount()
  await installWallet(page, () => wallet)
  await signInAs(page, login)

  // No recent sign-in: the add buttons give way to the confirm step.
  await expect(page.getByText(CONFIRM)).toBeVisible()
  await expect(page.getByRole('button', { name: 'Add email' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Link Ethereum wallet' })).toHaveCount(0)
  // Existing methods are still listed and managed as before.
  await expect(methodRow(page, walletLabel(wallet)).getByText('Primary', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: `Remove ${walletLabel(wallet)}` })).toBeVisible()

  await page.getByRole('button', { name: 'Sign in again' }).click()
  await expect(page.getByRole('heading', { name: 'Sign in again' })).toBeVisible()
  await page.getByRole('tab', { name: 'Wallet' }).click()
  await page.getByRole('button', { name: 'Sign in with wallet' }).click()
  await expect(page).toHaveURL(`${BASE_URL}/account`)
  await expect(page.getByRole('button', { name: 'Link Ethereum wallet' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Add email' })).toBeVisible()
  await expect(page.getByText(CONFIRM)).toHaveCount(0)
  clean()
})

test('REAUTH_REQUIRED from the server offers to sign in again and return', async ({ page }) => {
  const { login } = await createWalletAccount()
  await page.route('**/v1/credentials/wallet/nonce', (route) =>
    route.fulfill({
      status: 401,
      json: {
        error: { code: 'REAUTH_REQUIRED', message: 'Sign in again: this needs a sign-in from the last 300 seconds' },
      },
    }),
  )
  const wallet = new TestWallet()
  await installWallet(page, () => wallet)
  await signInAs(page, login, '/account', true)
  await page.getByRole('button', { name: 'Link Ethereum wallet' }).click()
  const refused = page.getByRole('alert').filter({ hasText: 'needs a sign-in from the last 300 seconds' })
  await expect(refused).toBeVisible()
  await refused.getByRole('button', { name: 'Sign in again' }).click()
  await expect(page).toHaveURL(`${BASE_URL}/signin`)
  await expect(page.getByRole('heading', { name: 'Sign in again' })).toBeVisible()
  // Still signed in: only a new sign-in is asked for.
  expect(await page.evaluate(() => localStorage.getItem('zid.session'))).not.toBeNull()
})
