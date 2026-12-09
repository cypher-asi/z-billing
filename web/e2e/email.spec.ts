/**
 * Email verification, password reset and change-password against the real
 * local server. Links come from the server log (EMAIL_PROVIDER=log).
 */
import { expect, test, type Page } from '@playwright/test'
import { BASE_URL } from '../playwright.config'
import {
  createWalletAccount,
  emailedLink,
  freshEmail,
  freshPassword,
  isolate,
  signInAs,
  stubBreachCheck,
  watchConsole,
} from './support'

const BANNER = 'Verify your email.'
const USED_LINK = 'This link is invalid, has expired or was already used.'

test.beforeEach(async ({ page }) => {
  await isolate(page)
  await stubBreachCheck(page)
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

async function signInWithEmail(page: Page, email: string, password: string) {
  await page.goto('/signin')
  await page.getByRole('tab', { name: 'Email' }).click()
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByLabel('Password', { exact: true }).fill(password)
  await page.getByRole('button', { name: 'Sign in', exact: true }).click()
}

async function signOut(page: Page) {
  await page.getByRole('navigation').getByRole('button', { name: 'Sign out' }).click()
  await expect(page).toHaveURL(`${BASE_URL}/signin`)
}

async function fillNewPassword(page: Page, password: string) {
  await page.getByLabel('New password', { exact: true }).fill(password)
  await page.getByLabel('Confirm new password').fill(password)
}

test('email sign-up asks for verification until the emailed link is opened', async ({ page }) => {
  const clean = watchConsole(page)
  const email = freshEmail('signup')
  await signUpWithEmail(page, email, freshPassword())
  await expect(page.getByText(`We emailed a link to ${email}`)).toBeVisible()
  await expect(page.getByText(BANNER)).toBeVisible()
  await expect(page.getByText(`You sign in as ${email} (not verified yet).`)).toBeVisible()

  // Unverified accounts cannot add sign-in methods (403 EMAIL_NOT_VERIFIED).
  await page.getByRole('button', { name: 'Add email' }).click()
  const form = page.locator('form', { has: page.getByRole('heading', { name: 'Add email sign-in' }) })
  await form.getByLabel('Email', { exact: true }).fill(freshEmail('second'))
  const second = freshPassword()
  await form.getByLabel('Password', { exact: true }).fill(second)
  await form.getByLabel('Confirm password').fill(second)
  await form.getByRole('button', { name: 'Add email' }).click()
  await expect(form.getByText('Verify your email address first')).toBeVisible()
  await form.getByRole('button', { name: 'Resend verification email' }).click()
  await expect(form.getByText(`We sent a new link to ${email}`)).toBeVisible()

  const link = await emailedLink(email, 'verify-email')
  await page.goto(link)
  await expect(page).toHaveURL(`${BASE_URL}/verify-email`)
  await expect(page.getByText(`${email} is verified`)).toBeVisible()
  await page.getByRole('link', { name: 'Go to your account' }).click()
  await expect(page.getByText(`You sign in as ${email}.`)).toBeVisible()
  await expect(page.getByText(BANNER)).toHaveCount(0)

  // Links work once.
  await page.goto(link)
  await expect(page.getByText(USED_LINK)).toBeVisible()
  clean()
})

test('a bad or incomplete verification link offers a new one', async ({ page }) => {
  await page.goto(`/verify-email?token=${'0'.repeat(64)}`)
  await expect(page.getByText(USED_LINK)).toBeVisible()
  await expect(page).toHaveURL(`${BASE_URL}/verify-email`)
  const email = freshEmail('nobody')
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByRole('button', { name: 'Send a new link' }).click()
  await expect(page.getByText(`If ${email} is waiting to be verified`)).toBeVisible()

  await page.goto('/verify-email')
  await expect(page.getByText('This link is incomplete.')).toBeVisible()
})

test('forgot password: reset by email, then sign in with the new password', async ({ page }) => {
  const clean = watchConsole(page)
  const email = freshEmail('reset')
  const oldPassword = freshPassword()
  const newPassword = freshPassword()
  await signUpWithEmail(page, email, oldPassword)
  await signOut(page)

  await page.getByRole('tab', { name: 'Email' }).click()
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByRole('link', { name: 'Forgot your password?' }).click()
  await expect(page.getByLabel('Email', { exact: true })).toHaveValue(email)
  await page.getByRole('button', { name: 'Email me a reset link' }).click()
  await expect(page.getByText(`If an account signs in with ${email}`)).toBeVisible()

  const link = await emailedLink(email, 'reset-password')
  await page.goto(link)
  await expect(page).toHaveURL(`${BASE_URL}/reset-password`)
  await fillNewPassword(page, newPassword)
  await page.getByRole('button', { name: 'Save new password' }).click()
  await expect(page.getByText('Your password is changed.')).toBeVisible()

  await signInWithEmail(page, email, oldPassword)
  await expect(page.getByRole('alert')).toBeVisible()
  await expect(page).toHaveURL(`${BASE_URL}/signin`)
  await signInWithEmail(page, email, newPassword)
  await expect(page).toHaveURL(`${BASE_URL}/account`)
  // Opening the reset link proved the mailbox, so the address is verified.
  await expect(page.getByText(`You sign in as ${email}.`)).toBeVisible()
  await expect(page.getByText(BANNER)).toHaveCount(0)

  await signOut(page)
  await page.goto(link)
  await fillNewPassword(page, freshPassword())
  await page.getByRole('button', { name: 'Save new password' }).click()
  await expect(page.getByText(USED_LINK)).toBeVisible()
  await expect(page.getByRole('link', { name: 'Get a new reset link' })).toBeVisible()
  clean()
})

test('a signed-in user changes their password and stays signed in', async ({ page }) => {
  const clean = watchConsole(page)
  const email = freshEmail('change')
  const oldPassword = freshPassword()
  const newPassword = freshPassword()
  await signUpWithEmail(page, email, oldPassword)

  await page.getByRole('button', { name: 'Change password' }).click()
  await page.getByLabel('Current password').fill('not my password at all')
  await fillNewPassword(page, newPassword)
  await page.getByRole('button', { name: 'Change password' }).click()
  await expect(page.getByText('Your current password is not correct.')).toBeVisible()

  await page.getByLabel('Current password').fill(oldPassword)
  await page.getByRole('button', { name: 'Change password' }).click()
  await expect(page.getByText('Password changed.')).toBeVisible()
  await page.reload()
  await expect(page).toHaveURL(`${BASE_URL}/account`)
  await expect(page.getByText(`You sign in as ${email}`)).toBeVisible()

  await signOut(page)
  await signInWithEmail(page, email, oldPassword)
  await expect(page.getByRole('alert')).toBeVisible()
  await signInWithEmail(page, email, newPassword)
  await expect(page).toHaveURL(`${BASE_URL}/account`)
  clean()
})

test('an email added from the account attaches once its link is opened', async ({ page }) => {
  const clean = watchConsole(page)
  const { login } = await createWalletAccount()
  await signInAs(page, login, '/account', true)
  const email = freshEmail('attach')
  const password = freshPassword()

  await page.getByRole('button', { name: 'Add email' }).click()
  await page.getByLabel('Email', { exact: true }).fill(email)
  await page.getByLabel('Password', { exact: true }).fill(password)
  await page.getByLabel('Confirm password').fill(password)
  await page.getByRole('button', { name: 'Add email' }).last().click()
  await expect(page.getByText(`Check ${email} for a link to confirm this address.`)).toBeVisible()
  await expect(page.getByText('Email sign-in added.')).toHaveCount(0)

  // Not usable before the link is opened.
  await page.getByRole('navigation').getByRole('button', { name: 'Sign out' }).click()
  await signInWithEmail(page, email, password)
  await expect(page.getByRole('alert')).toBeVisible()

  await page.goto(await emailedLink(email, 'verify-email'))
  await expect(page.getByText(`${email} is verified`)).toBeVisible()
  await signInWithEmail(page, email, password)
  await expect(page).toHaveURL(`${BASE_URL}/account`)
  await expect(page.getByText(`You sign in as ${email}.`)).toBeVisible()
  clean()
})
