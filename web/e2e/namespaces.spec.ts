/**
 * Namespaces: every user-facing namespace endpoint, through the UI.
 *
 * Inviting a member sends an invite (202); the invitee becomes a member only
 * once they accept it. The first test accepts through the API
 * (acceptInvite) to stay on the owner's flow; the second has the invitee
 * accept and decline on their Namespaces page.
 */
import { expect, test, type Page } from '@playwright/test'
import { acceptInvite, createWalletAccount, isolate, signInAs, watchConsole, type Login } from './support'

test.beforeEach(async ({ page }) => {
  await isolate(page)
})

const INVITE_SENT = 'Invite sent. They become a member once they accept it on their Namespaces page.'

function row(page: Page, text: string) {
  return page.getByRole('listitem').filter({ hasText: text })
}

async function openNamespace(page: Page, name: string) {
  await page.goto('/account/namespaces')
  await row(page, name).getByRole('link', { name: 'Open' }).click()
  await expect(page.getByRole('heading', { level: 1, name })).toBeVisible()
}

/** Create the namespace `name` on /account/namespaces and open it; returns its id. */
async function createAndOpen(page: Page, name: string): Promise<string> {
  await page.goto('/account/namespaces')
  await page.getByRole('textbox', { name: 'Name', exact: true }).fill(name)
  await page.getByRole('button', { name: 'Create namespace' }).click()
  await expect(page.getByText(`Namespace “${name}” created.`)).toBeVisible()
  await openNamespace(page, name)
  return openNamespaceId(page)
}

/** The id of the namespace whose page is open (/account/namespaces/:namespaceId). */
function openNamespaceId(page: Page): string {
  return decodeURIComponent(new URL(page.url()).pathname.split('/').at(-1) ?? '')
}

/** Fill and submit the invite form; the caller checks the outcome. */
async function submitInvite(page: Page, identityId: string, role: 'Admin' | 'Member') {
  await page.getByRole('textbox', { name: 'Account ID' }).fill(identityId)
  await page.getByRole('combobox', { name: 'Role', exact: true }).selectOption({ label: role })
  await page.getByRole('button', { name: 'Invite member' }).click()
}

/** Invite `identityId` from the invite form; the server answers 202. */
async function inviteMember(page: Page, identityId: string, role: 'Admin' | 'Member') {
  const invited = page.waitForResponse(
    (res) => res.request().method() === 'POST' && /\/v1\/namespaces\/[^/]+\/members$/.test(new URL(res.url()).pathname),
  )
  await submitInvite(page, identityId, role)
  expect((await invited).status()).toBe(202)
  await expect(page.getByText(INVITE_SENT)).toBeVisible()
}

/** Invite `invitee`, check they are not listed yet, accept as them and reload. */
async function inviteAndAccept(page: Page, invitee: Login, role: 'Admin' | 'Member') {
  const inviteeId = invitee.identity_id ?? ''
  await inviteMember(page, inviteeId, role)
  await expect(row(page, inviteeId)).toHaveCount(0)
  await acceptInvite(invitee, openNamespaceId(page))
  await page.reload()
  await expect(row(page, inviteeId)).toBeVisible()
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

  await inviteAndAccept(page, other, 'Admin')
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

  await inviteAndAccept(page, other, 'Member')
  await expect(row(page, otherId).getByLabel(`Role of ${otherId}`)).toHaveValue('member')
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

test('an invitee accepts and declines invites on the Namespaces page', async ({ page }) => {
  const clean = watchConsole(page)
  page.on('dialog', (dialog) => dialog.accept())
  const owner = (await createWalletAccount()).login
  const other = (await createWalletAccount()).login
  const otherId = other.identity_id ?? ''

  // No invites: the page has no Pending invites section.
  await signInAs(page, owner, '/account/namespaces')
  await expect(page.getByRole('heading', { name: 'Your namespaces' })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Pending invites' })).toHaveCount(0)

  await createAndOpen(page, 'Join team')
  await inviteMember(page, otherId, 'Admin')
  await createAndOpen(page, 'Skip team')
  await inviteMember(page, otherId, 'Member')
  const voidId = await createAndOpen(page, 'Void team')
  await inviteMember(page, otherId, 'Member')

  await signInAs(page, other, '/account/namespaces')
  await expect(page.getByRole('heading', { name: 'Pending invites' })).toBeVisible()
  await expect(row(page, 'Join team').getByText('Admin', { exact: true })).toBeVisible()

  // An invite that became void after the page loaded: a clear error, and its row goes.
  await acceptInvite(other, voidId)
  await page.getByRole('button', { name: 'Accept invite to Void team' }).click()
  await expect(page.getByText('This invite has expired or is no longer valid.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Accept invite to Void team' })).toHaveCount(0)

  await page.getByRole('button', { name: 'Accept invite to Join team' }).click()
  await expect(page.getByText('You joined “Join team” as Admin.')).toBeVisible()
  await expect(row(page, 'Join team').getByRole('link', { name: 'Open' })).toBeVisible()

  await page.getByRole('button', { name: 'Decline invite to Skip team' }).click()
  await expect(page.getByText('Invite declined.')).toBeVisible()
  await expect(page.getByText('No more pending invites.')).toBeVisible()
  await expect(row(page, 'Skip team')).toHaveCount(0)

  // Back as the owner: inviting a member again says so.
  await signInAs(page, owner, '/account/namespaces')
  await openNamespace(page, 'Join team')
  await submitInvite(page, otherId, 'Member')
  await expect(page.getByText('That account is already a member of this namespace.')).toBeVisible()
  clean()
})

test('the personal namespace offers no deactivate or delete', async ({ page }) => {
  const owner = (await createWalletAccount()).login
  await signInAs(page, owner, `/account/namespaces/${owner.identity_id ?? ''}`)
  await expect(page.getByText("This is your personal namespace, so it can't be deactivated or deleted.")).toBeVisible()
  await expect(page.getByRole('button', { name: 'Deactivate' })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Delete namespace' })).toHaveCount(0)
})
