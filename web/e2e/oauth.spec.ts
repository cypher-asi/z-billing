/**
 * OAuth: the app starts flows on the real local server (which issues state
 * and the PKCE verifier), keeps them in sessionStorage, and checks state on
 * return. Google's consent page and the server's code exchange are mocked:
 * the server can only exchange codes with the real Google.
 */
import { expect, test, type Page, type Route } from '@playwright/test'
import { BASE_URL } from '../playwright.config'
import { createWalletAccount, isolate, s256, signInAs, watchConsole } from './support'

const CALLBACK = `${BASE_URL}/oauth/google/callback`

interface Started {
  state: string | null
  challenge: string | null
}

/** Mock Google's consent page: redirect back with a code and `state` (or `tamper(state)`). */
async function mockGoogle(page: Page, tamper: (state: string) => string = (s) => s): Promise<Started> {
  const started: Started = { state: null, challenge: null }
  await page.route('https://accounts.google.com/**', async (route) => {
    const url = new URL(route.request().url())
    expect(url.searchParams.get('redirect_uri')).toBe(CALLBACK)
    expect(url.searchParams.get('code_challenge_method')).toBe('S256')
    started.state = url.searchParams.get('state')
    started.challenge = url.searchParams.get('code_challenge')
    const location = `${CALLBACK}?code=e2e-code&state=${encodeURIComponent(tamper(started.state ?? ''))}`
    await route.fulfill({ status: 302, headers: { location } })
  })
  return started
}

/** Check a callback request carries the code, the state and the matching verifier. */
function expectExchange(route: Route, started: Started) {
  const body = route.request().postDataJSON() as { code: string; state: string; code_verifier: string }
  expect(body.code).toBe('e2e-code')
  expect(body.state).toBe(started.state)
  expect(s256(body.code_verifier)).toBe(started.challenge)
}

test.beforeEach(async ({ page }) => {
  await isolate(page)
})

test('only configured providers are offered', async ({ page }) => {
  const clean = watchConsole(page)
  for (const path of ['/signin', '/signup']) {
    await page.goto(path)
    await expect(page.getByRole('button', { name: 'Continue with Google' })).toBeVisible()
    await expect(page.getByRole('button', { name: /Continue with (X|Epic Games)/ })).toHaveCount(0)
  }
  clean()
})

test('with no provider configured, no OAuth section is shown', async ({ page }) => {
  await page.route('**/v1/auth/oauth/providers', (route) => route.fulfill({ json: { providers: [] } }))
  const answered = page.waitForResponse('**/v1/auth/oauth/providers')
  await page.goto('/signin')
  await answered
  await expect(page.getByRole('tab', { name: 'Email' })).toBeVisible()
  await expect(page.getByRole('link', { name: 'Create an account' })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Or continue with' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: /^Continue with/ })).toHaveCount(0)
  await page.getByRole('link', { name: 'Create an account' }).click()
  await expect(page.getByRole('button', { name: /Email and password/ })).toBeVisible()
  await expect(page.getByRole('heading', { name: /Or sign up with/ })).toHaveCount(0)
})

test('a failed provider list hides OAuth without breaking the page', async ({ page }) => {
  await page.route('**/v1/auth/oauth/providers', (route) => route.abort())
  const failed = page.waitForEvent('requestfailed', (request) => request.url().endsWith('/v1/auth/oauth/providers'))
  await page.goto('/signin')
  await failed
  await expect(page.getByRole('tab', { name: 'Email' })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Or continue with' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: /^Continue with/ })).toHaveCount(0)
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('Google sign-in returns to the app and signs in', async ({ page }) => {
  const clean = watchConsole(page)
  const { login } = await createWalletAccount()
  const started = await mockGoogle(page)
  await page.route('**/v1/auth/oauth/google/callback', async (route) => {
    expectExchange(route, started)
    await route.fulfill({ json: login })
  })
  await page.goto('/signin')
  await page.getByRole('button', { name: 'Continue with Google' }).click()
  await expect(page).toHaveURL(`${BASE_URL}/account`)
  await expect(page.getByRole('heading', { name: 'Your account' })).toBeVisible()
  await expect(page.getByText(login.identity_id ?? '')).toBeVisible()
  await expect(page.getByText('Signed in with a connected account')).toBeVisible()
  expect(await page.evaluate(() => sessionStorage.getItem('zid.oauth'))).toBeNull()
  clean()
})

test('a state mismatch stops the flow before any request', async ({ page }) => {
  await mockGoogle(page, (state) => `${state}-tampered`)
  let exchanged = false
  await page.route('**/v1/auth/oauth/google/callback', async (route) => {
    exchanged = true
    await route.abort()
  })
  await page.goto('/signin')
  await page.getByRole('button', { name: 'Continue with Google' }).click()
  await expect(page.getByText('did not match the request')).toBeVisible()
  await expect(page).toHaveURL(`${BASE_URL}/oauth/google/callback`)
  expect(exchanged).toBe(false)
  // The flow is single-use: going back to the callback does not retry it.
  await page.reload()
  await expect(page.getByText('can no longer be completed')).toBeVisible()
})

test('Google linking runs on the signed-in account', async ({ page }) => {
  const { login } = await createWalletAccount()
  const started = await mockGoogle(page)
  await page.route('**/v1/credentials/oauth/google/callback', async (route) => {
    expect(route.request().headers().authorization).toMatch(/^Bearer /)
    expectExchange(route, started)
    await route.fulfill({ json: { message: 'OAuth credential linked successfully' } })
  })
  await signInAs(page, login, '/account', true)
  await page.getByRole('button', { name: 'Link Google' }).click()
  await expect(page.getByText('Your Google account is linked.')).toBeVisible()
  await expect(page.getByRole('button', { name: /^Link (X|Epic Games)$/ })).toHaveCount(0)
})

test('connected accounts are removed and made primary by provider slug', async ({ page }) => {
  const { login } = await createWalletAccount()
  await page.route('**/v1/credentials', (route) =>
    route.fulfill({
      json: {
        credentials: [
          {
            method_type: 'oauth',
            method_id: 'EpicGames',
            primary: false,
            verified: true,
            verified_at: null,
            verification_method: 'oauth',
            verification_provider: 'epic',
            created_at: '2026-01-01T00:00:00Z',
            last_used_at: null,
          },
        ],
      },
    }),
  )
  const calls: string[] = []
  await page.route('**/v1/credentials/oauth/**', async (route) => {
    const method = route.request().method()
    if (method !== 'DELETE' && method !== 'PUT') return route.fallback()
    calls.push(`${method} ${new URL(route.request().url()).pathname}`)
    await route.fulfill(method === 'PUT' ? { json: { message: 'Primary credential updated' } } : { status: 204 })
  })
  page.on('dialog', (dialog) => dialog.accept())
  await signInAs(page, login)
  await expect(page.getByText('Epic Games', { exact: true })).toBeVisible()
  await expect(page.getByText('Verified by signing in with Epic Games, date unknown')).toBeVisible()
  await page.getByRole('button', { name: 'Make Epic Games primary' }).click()
  await expect.poll(() => calls).toEqual(['PUT /v1/credentials/oauth/epic/primary'])
  await page.getByRole('button', { name: 'Remove Epic Games' }).click()
  await expect.poll(() => calls.at(-1)).toBe('DELETE /v1/credentials/oauth/epic')
})
