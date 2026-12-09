/** Throwaway: screenshots of every page. Not committed. SHOTS_DIR=... */
import { expect, test, type Page } from '@playwright/test'
import { createWalletAccount, isolate, signInAs, stubBreachCheck } from './support'

const DIR = process.env.SHOTS_DIR ?? '/tmp/zauth-shots'

async function shot(page: Page, name: string) {
  await page.waitForTimeout(400)
  await page.screenshot({ path: `${DIR}/${name}.png`, fullPage: true })
}

test.use({ viewport: { width: 1280, height: 860 } })

test.beforeEach(async ({ page }) => {
  await isolate(page)
  await stubBreachCheck(page)
})

test('public pages', async ({ page }) => {
  const pages: [string, string][] = [
    ['01-welcome', '/'],
    ['02-signin-email', '/signin'],
    ['05-signup', '/signup'],
    ['09-forgot-password', '/forgot-password'],
    ['10-reset-password', '/reset-password'],
    ['11-verify-email', '/verify-email'],
    ['12-recover', '/recover'],
    ['13-join', '/join'],
    ['14-status', '/status'],
    ['15-oauth-callback', '/oauth/google/callback?state=x&code=y'],
    ['16-not-found', '/no-such-page'],
  ]
  for (const [name, path] of pages) {
    await page.goto(path)
    await shot(page, name)
  }
  await page.goto('/signin')
  await page.getByRole('tab', { name: 'Wallet' }).click()
  await shot(page, '03-signin-wallet')
  await page.goto('/signup')
  await page.getByRole('button', { name: /Email and password/ }).click()
  await shot(page, '06-signup-email')
  await page.goto('/signup')
  await page.getByRole('button', { name: /Ethereum wallet/ }).click()
  await shot(page, '07-signup-wallet')
  await page.goto('/signup')
  await page.getByRole('button', { name: /Keep the keys myself/ }).click()
  await shot(page, '08-signup-self')
})

test('self-custody account', async ({ page }) => {
  await page.goto('/signup')
  await page.getByRole('button', { name: /Keep the keys myself/ }).click()
  await page.getByLabel('Device passphrase', { exact: true }).fill('lantern walrus orbit 4417')
  await page.getByLabel('Confirm device passphrase').fill('lantern walrus orbit 4417')
  await page.getByRole('button', { name: 'Create account' }).click()
  await expect(page.getByRole('checkbox')).toBeVisible({ timeout: 30_000 })
  await shot(page, '17-signup-phrases')
  await page.getByRole('checkbox').check()
  await page.getByRole('button', { name: 'Continue' }).click()
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible()
  await shot(page, '20-account-self-custody')
  await page.goto('/account/devices')
  await shot(page, '22-devices')
  await page.getByRole('button', { name: 'Sign out' }).click()
  await page.goto('/signin')
  await shot(page, '04-signin-device')
})

test('wallet account', async ({ page }) => {
  const { login } = await createWalletAccount()
  await signInAs(page, login, '/account')
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible()
  await shot(page, '18-account')
  await page.getByRole('button', { name: 'Add email' }).click()
  await shot(page, '19-account-add-email')
  await page.goto('/account/devices')
  await shot(page, '21-devices-wallet')
  await page.goto('/account/namespaces')
  await page.getByRole('textbox', { name: 'Name', exact: true }).fill('Design team')
  await page.getByRole('button', { name: 'Create namespace' }).click()
  await expect(page.getByText('Namespace “Design team” created.')).toBeVisible()
  await shot(page, '23-namespaces')
  await page.getByRole('listitem').filter({ hasText: 'Design team' }).getByRole('link', { name: 'Open' }).click()
  await expect(page.getByRole('heading', { level: 1, name: 'Design team' })).toBeVisible()
  await shot(page, '24-namespace-detail')
})
