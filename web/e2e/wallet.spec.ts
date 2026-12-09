/** Wallet (SIWE) sign-in, sign-up and linking against the real local server. */
import { expect, test, type Page } from '@playwright/test'
import { BASE_URL } from '../playwright.config'
import { createWalletAccount, isolate, signInAs, watchConsole } from './support'
import { installWallet, TestWallet } from './wallet'

test.beforeEach(async ({ page }) => {
  await isolate(page)
})

async function walletSignIn(page: Page) {
  await page.goto('/signin')
  await page.getByRole('tab', { name: 'Wallet' }).click()
  await page.getByRole('button', { name: 'Sign in with wallet' }).click()
}

async function accountId(page: Page): Promise<string> {
  const id = page.locator('dd code').first()
  await expect(id).toBeVisible()
  return (await id.textContent()) ?? ''
}

async function signOut(page: Page) {
  await page.getByRole('navigation').getByRole('button', { name: 'Sign out' }).click()
  await expect(page).toHaveURL(`${BASE_URL}/signin`)
}

test('a new wallet signs up from sign-in, then signs in again', async ({ page }) => {
  const clean = watchConsole(page)
  const wallet = new TestWallet()
  await installWallet(page, () => wallet)
  await walletSignIn(page)
  await expect(page.getByText('has no zid account yet')).toBeVisible()
  await page.getByRole('button', { name: 'Create an account with this wallet' }).click()
  await expect(page.getByText('Welcome to zid. Your account is ready.')).toBeVisible()
  const created = await accountId(page)
  await signOut(page)
  await walletSignIn(page)
  await expect(page).toHaveURL(`${BASE_URL}/account`)
  await expect(page.getByText('Signed in with a wallet')).toBeVisible()
  expect(await accountId(page)).toBe(created)
  clean()
})

test('the sign-up page creates a wallet account and refuses a known wallet', async ({ page }) => {
  const { wallet } = await createWalletAccount()
  let current = new TestWallet()
  await installWallet(page, () => current)
  await page.goto('/signup')
  await page.getByRole('button', { name: /Ethereum wallet/ }).click()
  await page.getByRole('button', { name: 'Connect wallet and create account' }).click()
  await expect(page.getByText('Welcome to zid. Your account is ready.')).toBeVisible()
  await signOut(page)
  current = wallet
  await page.goto('/signup')
  await page.getByRole('button', { name: /Ethereum wallet/ }).click()
  await page.getByRole('button', { name: 'Connect wallet and create account' }).click()
  await expect(page.getByText('This wallet already has a zid account. Sign in with it instead.')).toBeVisible()
})

test('a linked wallet signs in to the same account', async ({ page }) => {
  const first = new TestWallet()
  const second = new TestWallet()
  let current = first
  await installWallet(page, () => current)
  await walletSignIn(page)
  await page.getByRole('button', { name: 'Create an account with this wallet' }).click()
  const owner = await accountId(page)

  current = second
  await page.getByRole('button', { name: 'Link Ethereum wallet' }).click()
  await expect(page.getByText(/Wallet .* linked\. It can now sign in to this account\./)).toBeVisible()
  current = first
  await page.getByRole('button', { name: 'Link Ethereum wallet' }).click()
  await expect(page.getByText('This wallet already belongs to a zid account')).toBeVisible()

  await signOut(page)
  current = second
  await walletSignIn(page)
  await expect(page).toHaveURL(`${BASE_URL}/account`)
  expect(await accountId(page)).toBe(owner)
})

test('without a wallet the app says so', async ({ page }) => {
  await page.goto('/signin')
  await page.getByRole('tab', { name: 'Wallet' }).click()
  await expect(page.getByText('No browser wallet found.')).toBeVisible()
})

test('linking explains an unverified email (403 EMAIL_NOT_VERIFIED)', async ({ page }) => {
  const { login } = await createWalletAccount()
  const notVerified = { status: 403, json: { error: { code: 'EMAIL_NOT_VERIFIED', message: 'Email not verified' } } }
  await page.route('**/v1/credentials/wallet/nonce', (route) => route.fulfill(notVerified))
  await page.route('**/v1/credentials/oauth/google', (route) => route.fulfill(notVerified))
  const wallet = new TestWallet()
  await installWallet(page, () => wallet)
  await signInAs(page, login, '/account', true)
  await page.getByRole('button', { name: 'Link Ethereum wallet' }).click()
  await expect(page.getByText('Verify your email address first')).toBeVisible()
  await page.getByRole('button', { name: 'Link Google' }).click()
  await expect(page.getByText('Verify your email address first')).toHaveCount(2)
})
