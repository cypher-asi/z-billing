import { describe, expect, it, vi } from 'vitest'
import { acceptInvite, createNamespace, declineInvite, inviteMember, listInvites } from './namespaces'
import type { Authed } from './zid'

/** An `Authed` requester that records its calls and answers `value`. */
function recorder(value: unknown) {
  const fn = vi.fn().mockResolvedValue(value)
  return { fn, call: fn as unknown as Authed }
}

const ID = 'a/b c'
const ENCODED = 'a%2Fb%20c'

describe('namespace api', () => {
  it('creates a namespace with only its name (never a namespace_id)', async () => {
    const { fn, call } = recorder({})
    await createNamespace(call, 'Team')
    expect(fn).toHaveBeenCalledWith('/v1/namespaces', { method: 'POST', body: { name: 'Team' } })
  })

  it('invites a member by identity and role', async () => {
    const { fn, call } = recorder({})
    await inviteMember(call, ID, 'who', 'admin')
    expect(fn).toHaveBeenCalledWith(`/v1/namespaces/${ENCODED}/members`, {
      method: 'POST',
      body: { identity_id: 'who', role: 'admin' },
    })
  })

  it('lists pending invites, unwrapped', async () => {
    const invite = { namespace_id: 'n', role: 'member' }
    const { fn, call } = recorder({ invites: [invite] })
    expect(await listInvites(call)).toEqual([invite])
    expect(fn).toHaveBeenCalledWith('/v1/namespace-invites')
  })

  it('accepts and declines an invite', async () => {
    const { fn, call } = recorder(null)
    await acceptInvite(call, ID)
    await declineInvite(call, ID)
    expect(fn).toHaveBeenNthCalledWith(1, `/v1/namespaces/${ENCODED}/invites/accept`, { method: 'POST' })
    expect(fn).toHaveBeenNthCalledWith(2, `/v1/namespaces/${ENCODED}/invites/decline`, { method: 'POST' })
  })
})
