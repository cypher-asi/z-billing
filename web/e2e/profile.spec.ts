/**
 * The profile on the account page against the real local server: editing
 * the name, status and bio, and uploading, replacing and removing a photo
 * (shown under the app's Content-Security-Policy).
 */
import { expect, test, type Page } from '@playwright/test'
import { createWalletAccount, isolate, signInAs, watchConsole } from './support'

/** A 1x1 PNG and a 1x1 GIF: the smallest images the server accepts. */
const PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
  'base64',
)
const GIF = Buffer.from('R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7', 'base64')

const TOO_LARGE = 'That image is too large. Choose one of 2 MB or less.'
const WRONG_TYPE = 'That file is not a PNG, JPEG, WebP or GIF image.'

test.beforeEach(async ({ page }) => {
  await isolate(page)
})

const profilePanel = (page: Page) =>
  page.locator('section', { has: page.getByRole('heading', { name: 'Profile', exact: true }) })

const photo = (page: Page) => profilePanel(page).getByRole('img', { name: 'Profile photo' })
const identicon = (page: Page) => profilePanel(page).locator('svg.profile-avatar')

/** Choose `buffer` as the photo file, as the file picker would. */
async function chooseFile(page: Page, name: string, mimeType: string, buffer: Buffer): Promise<void> {
  await profilePanel(page).getByLabel('Profile photo file').setInputFiles({ name, mimeType, buffer })
}

/** The shown photo's link, once the browser has actually drawn it. */
async function renderedPhoto(page: Page): Promise<string> {
  await expect(photo(page)).toBeVisible()
  await expect.poll(() => photo(page).evaluate((img: HTMLImageElement) => img.complete && img.naturalWidth)).toBe(1)
  return (await photo(page).getAttribute('src')) ?? ''
}

test('edits the name, status and bio, and clears them', async ({ page }) => {
  const checkConsole = watchConsole(page)
  const { login } = await createWalletAccount()
  await signInAs(page, login)
  const panel = profilePanel(page)
  await expect(panel.getByText('No name yet')).toBeVisible()
  await expect(panel.getByText('No bio yet.')).toBeVisible()

  await panel.getByRole('button', { name: 'Edit profile' }).click()
  await panel.getByLabel('Name').fill('a'.repeat(65))
  await expect(panel.getByText('Name is too long: 65 of 64 characters.')).toBeVisible()
  await expect(panel.getByRole('button', { name: 'Save profile' })).toBeDisabled()

  await panel.getByLabel('Name').fill('  Ada Lovelace  ')
  await expect(panel.getByText('12 / 64 characters')).toBeVisible()
  await panel.getByLabel('Status').fill('Writing notes on the Engine')
  await panel.getByLabel('Bio').fill('Mathematician.\nFirst programmer.')
  await panel.getByRole('button', { name: 'Save profile' }).click()

  await expect(panel.getByText('Ada Lovelace', { exact: true })).toBeVisible()
  await expect(panel.getByText('Writing notes on the Engine')).toBeVisible()
  await expect(panel.locator('.profile-bio')).toHaveText('Mathematician.\nFirst programmer.')
  await expect(panel.getByRole('button', { name: 'Edit profile' })).toBeFocused()
  await expect(panel.getByText('Active', { exact: true })).toBeVisible()

  await page.reload()
  await expect(panel.getByText('Ada Lovelace', { exact: true })).toBeVisible()
  await expect(panel.getByText('Writing notes on the Engine')).toBeVisible()

  await panel.getByRole('button', { name: 'Edit profile' }).click()
  await panel.getByLabel('Status').fill('')
  await panel.getByLabel('Bio').fill('   ')
  await panel.getByRole('button', { name: 'Save profile' }).click()
  await expect(panel.getByText('No bio yet.')).toBeVisible()
  await expect(panel.getByText('Writing notes on the Engine')).toHaveCount(0)
  await expect(panel.getByText('Ada Lovelace', { exact: true })).toBeVisible()

  await panel.getByRole('button', { name: 'Edit profile' }).click()
  await panel.getByLabel('Name').fill('Someone else')
  await panel.getByRole('button', { name: 'Cancel' }).click()
  await expect(panel.getByText('Ada Lovelace', { exact: true })).toBeVisible()
  checkConsole()
})

test('uploads, replaces and removes the photo, refusing bad files', async ({ page }) => {
  const checkConsole = watchConsole(page)
  const { login } = await createWalletAccount()
  await signInAs(page, login)
  const panel = profilePanel(page)
  await expect(identicon(page)).toBeVisible()
  await expect(panel.getByRole('button', { name: 'Remove photo' })).toHaveCount(0)

  await chooseFile(page, 'big.png', 'image/png', Buffer.alloc(2 * 1024 * 1024 + 1))
  await expect(panel.getByText(TOO_LARGE)).toBeVisible()
  await chooseFile(page, 'notes.txt', 'text/plain', Buffer.from('hello'))
  await expect(panel.getByText(WRONG_TYPE)).toBeVisible()

  // Claims to be a PNG, so only the server can tell: it answers 415.
  const refused = page.waitForResponse((res) => res.url().endsWith('/v1/profile/avatar') && res.status() === 415)
  await chooseFile(page, 'fake.png', 'image/png', Buffer.from('not really an image'))
  await refused
  await expect(panel.getByText(WRONG_TYPE)).toBeVisible()
  await expect(identicon(page)).toBeVisible()

  await expect(panel.getByRole('button', { name: 'Upload photo' })).toBeVisible()
  await chooseFile(page, 'me.png', 'image/png', PNG)
  const first = await renderedPhoto(page)
  await expect(panel.getByText(WRONG_TYPE)).toHaveCount(0)
  await expect(panel.getByRole('button', { name: 'Change photo' })).toBeVisible()

  await chooseFile(page, 'me.gif', 'image/gif', GIF)
  await expect(photo(page)).not.toHaveAttribute('src', first)
  const second = await renderedPhoto(page)

  await page.reload()
  expect(await renderedPhoto(page)).toBe(second)
  expect((await page.request.get(first)).status()).toBe(404)

  await panel.getByRole('button', { name: 'Remove photo' }).click()
  await expect(identicon(page)).toBeVisible()
  await expect(photo(page)).toHaveCount(0)
  await expect(panel.getByRole('button', { name: 'Upload photo' })).toBeVisible()
  await page.reload()
  await expect(identicon(page)).toBeVisible()
  checkConsole()
})
