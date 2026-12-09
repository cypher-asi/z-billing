/**
 * Sign-in methods on the account page against the real local server:
 * listing, choosing the primary method and removing methods.
 */
import { expect, test, type Page } from '@playwright/test'
import { BASE_URL } from '../playwright.config'
import { createWalletAccount, emailedLink, freshEmail, freshPassword, isolate, signInAs, stubBreachCheck, watchConsole } from './support'
import { installWallet, TestWallet } from './wallet'

const LAST_METHOD = 'This is your only way to sign in, so it cannot be removed.'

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
  await signInAs(page, login)

  const firstRow = methodRow(page, walletLabel(first))
  await expect(firstRow).toContainText('Ethereum wallet')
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

async function signUpWithEmail(page: Page, email: string, password: string) {
  await page.goto('/signup')
  await page.getByRole('button', { name: /Email and password/ }).click()
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByLabel('Password', { exact: true }).fill(password)
  await page.getByLabel('Confirm password').fill(password)
  await page.getByRole('button', { name: 'Create account' }).click()
  await expect(page).toHaveURL(`${BASE_URL}/account`)
}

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
  await signUpWithEmail(page, first, freshPassword())
  await page.goto(await emailedLink(first, 'verify-email'))
  await expect(page.getByText(`${first} is verified`)).toBeVisible()
  await page.goto('/account')

  const firstRow = methodRow(page, first)
  await expect(firstRow).toContainText('Email and password')
  await expect(firstRow.getByText('Primary', { exact: true })).toBeVisible()

  await addEmail(page, second)
  await page.goto(await emailedLink(second, 'verify-email'))
  await page.goto('/account')
  const secondRow = methodRow(page, second)
  await expect(secondRow).toBeVisible()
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
