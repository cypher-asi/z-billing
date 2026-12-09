/** Namespaces: every user-facing namespace endpoint, through the UI. */
import { expect, test, type Page } from '@playwright/test'
import { createWalletAccount, isolate, signInAs, watchConsole, type Login } from './support'

test.beforeEach(async ({ page }) => {
  await isolate(page)
})

function row(page: Page, text: string) {
  return page.getByRole('listitem').filter({ hasText: text })
}

async function openNamespace(page: Page, name: string) {
  await page.goto('/account/namespaces')
  await row(page, name).getByRole('link', { name: 'Open' }).click()
  await expect(page.getByRole('heading', { level: 1, name })).toBeVisible()
}

async function addMember(page: Page, identityId: string, role: 'Admin' | 'Member') {
  await page.getByRole('textbox', { name: 'Account ID' }).fill(identityId)
  await page.getByRole('combobox', { name: 'Role', exact: true }).selectOption({ label: role })
  await page.getByRole('button', { name: 'Add member' }).click()
  await expect(page.getByText('Member added.')).toBeVisible()
}

test('owner manages a namespace and its members; a member leaves', async ({ page }) => {
  const clean = watchConsole(page)
  page.on('dialog', (dialog) => dialog.accept())
  const owner = (await createWalletAccount()).login
  const other: Login = (await createWalletAccount()).login
  const otherId = other.identity_id ?? ''

  await signInAs(page, owner, '/account/namespaces')
  await expect(page.locator('.badge', { hasText: 'Default' })).toBeVisible()
  await page.getByRole('textbox', { name: 'Name', exact: true }).fill('E2E team')
  await page.getByRole('button', { name: 'Create namespace' }).click()
  await expect(page.getByText('Namespace “E2E team” created.')).toBeVisible()
  await openNamespace(page, 'E2E team')

  await page.getByRole('textbox', { name: 'Name', exact: true }).fill('E2E crew')
  await page.getByRole('button', { name: 'Rename' }).click()
  await expect(page.getByRole('heading', { level: 1, name: 'E2E crew' })).toBeVisible()

  await addMember(page, otherId, 'Admin')
  await expect(row(page, otherId).getByLabel(`Role of ${otherId}`)).toHaveValue('admin')
  await row(page, otherId).getByLabel(`Role of ${otherId}`).selectOption('member')
  await expect(page.getByText('Role changed to Member.')).toBeVisible()
  await row(page, otherId).getByRole('button', { name: 'Remove' }).click()
  await expect(page.getByText('Member removed.')).toBeVisible()
  await expect(row(page, otherId)).toHaveCount(0)

  await page.getByRole('button', { name: 'Deactivate' }).click()
  await expect(page.getByText('This namespace is deactivated.')).toBeVisible()
  await page.getByRole('button', { name: 'Reactivate' }).click()
  await expect(page.getByRole('heading', { name: 'Members' })).toBeVisible()

  await addMember(page, otherId, 'Member')
  await expect(page.getByRole('button', { name: 'Delete namespace' })).toHaveCount(0)

  // The member sees the namespace and leaves it.
  await signInAs(page, other, '/account/namespaces')
  await openNamespace(page, 'E2E crew')
  await expect(page.getByRole('heading', { name: 'Settings' })).toHaveCount(0)
  await page.getByRole('button', { name: 'Leave' }).click()
  await expect(page.getByRole('heading', { level: 1, name: 'Namespaces' })).toBeVisible()
  await expect(row(page, 'E2E crew')).toHaveCount(0)

  // Back as the owner, now alone in it: delete.
  await signInAs(page, owner, '/account/namespaces')
  await openNamespace(page, 'E2E crew')
  await page.getByRole('button', { name: 'Delete namespace' }).click()
  await expect(page.getByRole('heading', { level: 1, name: 'Namespaces' })).toBeVisible()
  await expect(row(page, 'E2E crew')).toHaveCount(0)
  clean()
})
