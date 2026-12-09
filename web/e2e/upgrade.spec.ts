/**
 * Managed-to-self-custody upgrade on the account page.
 *
 * The first test runs the whole upgrade against the real local server: a
 * managed (wallet) account signs in again, generates its keys, saves its
 * phrases, upgrades, and then signs in with the new device. The others mock
 * the tier or the upgrade answer to reach states the server only gives in
 * rare cases (unverified email, expired re-authentication, a second upgrade).
 */
import { expect, test, type Page, type Route } from '@playwright/test'
import { BASE_URL } from '../playwright.config'
import { createWalletAccount, isolate, signInAs, stubBreachCheck, watchConsole } from './support'
import { installWallet } from './wallet'

const PASSPHRASE = 'quiet harbor lantern 42'
const UPGRADED = 'Your account is now self-custody'

test.beforeEach(async ({ page }) => {
  await isolate(page)
  await stubBreachCheck(page)
})

const offer = (page: Page) => page.locator('section', { has: page.getByRole('heading', { name: 'Keep your keys yourself' }) })

function tier(overrides: Record<string, unknown>) {
  return async (route: Route) =>
    route.fulfill({
      json: {
        tier: 'managed',
        auth_methods_count: 1,
        can_upgrade: true,
        upgrade_requirements: [],
        reauth_max_age_seconds: 300,
        ...overrides,
      },
    })
}

/** Fill the key setup step and wait for the recovery phrases. */
async function generateKeys(page: Page) {
  await page.getByLabel('Device name').fill('Upgrade browser')
  await page.getByLabel('Device passphrase', { exact: true }).fill(PASSPHRASE)
  await page.getByLabel('Confirm device passphrase').fill(PASSPHRASE)
  await page.getByRole('button', { name: 'Generate my keys' }).click()
  await expect(page.getByRole('heading', { name: 'Save your recovery phrases' })).toBeVisible({ timeout: 30_000 })
  await expect(page.locator('ol.phrases li')).toHaveCount(3)
}

/** Confirm the phrases are saved and send the upgrade. */
async function confirmUpgrade(page: Page) {
  const upgrade = page.getByRole('button', { name: 'Upgrade to self-custody' })
  await expect(upgrade).toBeDisabled()
  await page.getByRole('checkbox', { name: /I have saved my account ID/ }).check()
  await upgrade.click()
}

test('a managed account upgrades after signing in again, then signs in with its new device', async ({ page }) => {
  const clean = watchConsole(page)
  const { wallet, login } = await createWalletAccount()
  await installWallet(page, () => wallet)
  await signInAs(page, login)

  await expect(page.getByText('Managed by zid')).toBeVisible()
  await offer(page).getByRole('link', { name: 'Upgrade to self-custody' }).click()
  await expect(page).toHaveURL(`${BASE_URL}/account/upgrade`)

  // The stored session has no recent sign-in: sign in again first.
  await page.getByRole('button', { name: 'Sign in again' }).click()
  await expect(page.getByRole('heading', { name: 'Sign in again' })).toBeVisible()
  await page.getByRole('tab', { name: 'Wallet' }).click()
  await page.getByRole('button', { name: 'Sign in with wallet' }).click()
  await expect(page).toHaveURL(`${BASE_URL}/account/upgrade`)
  await expect(page.getByRole('timer')).toContainText(/Finish within [0-4]:\d\d/)

  await generateKeys(page)
  await confirmUpgrade(page)
  await expect(page).toHaveURL(`${BASE_URL}/account`, { timeout: 30_000 })
  await expect(page.getByText(UPGRADED)).toBeVisible()
  await expect(page.getByText('Self-custody', { exact: true })).toBeVisible()
  await expect(page.getByText('Signed in with keys on this device')).toBeVisible()
  await expect(offer(page)).toHaveCount(0)

  // The browser keeps the new device: sign out, then sign in with it.
  await page.getByRole('navigation').getByRole('button', { name: 'Sign out' }).click()
  await expect(page).toHaveURL(`${BASE_URL}/signin`)
  await page.getByLabel('Device passphrase').fill(PASSPHRASE)
  await page.getByRole('button', { name: 'Sign in with this device' }).click()
  await expect(page).toHaveURL(`${BASE_URL}/account`, { timeout: 30_000 })
  await expect(page.getByText('Signed in with keys on this device')).toBeVisible()

  // The wallet still signs in to the same account.
  await page.getByRole('navigation').getByRole('button', { name: 'Sign out' }).click()
  await page.getByRole('tab', { name: 'Wallet' }).click()
  await page.getByRole('button', { name: 'Sign in with wallet' }).click()
  await expect(page.getByText('Signed in with a wallet')).toBeVisible()
  await expect(page.getByText('Self-custody', { exact: true })).toBeVisible()
  clean()
})

test('the offer lists unmet requirements instead of the upgrade', async ({ page }) => {
  const { login } = await createWalletAccount()
  await page.route('**/v1/identity/tier', tier({ can_upgrade: false, upgrade_requirements: ['Verify your email address'] }))
  await signInAs(page, login)
  await expect(offer(page).getByRole('list', { name: 'Upgrade requirements' })).toContainText('Verify your email address')
  await expect(offer(page).getByRole('link', { name: 'Upgrade to self-custody' })).toHaveCount(0)
})

test('self-custody accounts see no offer, and the upgrade page says so', async ({ page }) => {
  const { login } = await createWalletAccount()
  await page.route('**/v1/identity/tier', tier({ tier: 'self_sovereign', can_upgrade: false }))
  await signInAs(page, login)
  await expect(page.getByText('Self-custody', { exact: true })).toBeVisible()
  await expect(offer(page)).toHaveCount(0)
  await page.goto('/account/upgrade')
  await expect(page.getByText('Your account already uses self-custody keys. There is nothing to upgrade.')).toBeVisible()
})

test('the upgrade request carries the new keys and signatures (mocked answer)', async ({ page }) => {
  const { login } = await createWalletAccount()
  const bodies: Record<string, unknown>[] = []
  await page.route('**/v1/identity/upgrade', async (route) => {
    bodies.push(route.request().postDataJSON() as Record<string, unknown>)
    await route.fulfill({
      json: { success: true, tier: 'self_sovereign', machine_id: '00000000-0000-4000-8000-000000000000' },
    })
  })
  await signInAs(page, login, '/account/upgrade', true)
  await generateKeys(page)
  await confirmUpgrade(page)
  await expect(page.getByText(UPGRADED)).toBeVisible({ timeout: 30_000 })

  const body = bodies[0] ?? {}
  // An encoded ML-DSA-87 public key (2592 key bytes) and a BLAKE3 commitment (32 bytes).
  expect(body.new_isk_public).toMatch(/^([0-9a-f]{2}){2592,}$/)
  expect(body.commitment).toMatch(/^[0-9a-f]{64}$/)
  expect(body.new_isk_signature).toMatch(/^[0-9a-f]+$/)
  expect(body.machine_authorization_signature).toMatch(/^[0-9a-f]+$/)
  expect(typeof body.created_at).toBe('number')
  expect(body.machine_key).toMatchObject({
    capabilities: ['AUTHENTICATE', 'SIGN', 'ENCRYPT'],
    device_name: 'Upgrade browser',
    device_platform: 'web',
  })
})

test('REAUTH_REQUIRED from the server leads back to signing in again', async ({ page }) => {
  const { login } = await createWalletAccount()
  await page.route('**/v1/identity/upgrade', (route) =>
    route.fulfill({
      status: 401,
      json: {
        error: { code: 'REAUTH_REQUIRED', message: 'Sign in again', details: { max_age_seconds: 300 } },
      },
    }),
  )
  await signInAs(page, login, '/account/upgrade', true)
  await generateKeys(page)
  await confirmUpgrade(page)
  await expect(page.getByText('the upgrade needs a sign-in from the last 5 minutes')).toBeVisible()
  await page.getByRole('button', { name: 'Sign in again' }).click()
  await expect(page.getByRole('heading', { name: 'Sign in again' })).toBeVisible()
  // Still signed in: only a new sign-in is asked for.
  expect(await page.evaluate(() => localStorage.getItem('zid.session'))).not.toBeNull()
})

test('a second upgrade is explained (409 ALREADY_SELF_SOVEREIGN)', async ({ page }) => {
  const { login } = await createWalletAccount()
  await page.route('**/v1/identity/upgrade', (route) =>
    route.fulfill({ status: 409, json: { error: { code: 'ALREADY_SELF_SOVEREIGN', message: 'already' } } }),
  )
  await signInAs(page, login, '/account/upgrade', true)
  await generateKeys(page)
  await confirmUpgrade(page)
  await expect(page.getByText('Your account already uses self-custody keys. Nothing was changed.')).toBeVisible()
  await expect(page.getByRole('link', { name: 'Back to your account' })).toBeVisible()
  expect(await page.evaluate(() => localStorage.getItem('zid.device'))).toBeNull()
})
