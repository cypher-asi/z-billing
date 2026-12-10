/** zid-server namespace and namespace member endpoints (all authenticated). */
import type { Namespace, NamespaceInvite, NamespaceMember, NamespaceRole } from './types'
import type { Authed } from './zid'

const enc = encodeURIComponent
const base = (id: string) => `/v1/namespaces/${enc(id)}`

export const listNamespaces = (call: Authed) =>
  call<{ namespaces: Namespace[] }>('/v1/namespaces').then((r) => r.namespaces)

export const createNamespace = (call: Authed, name: string) =>
  call<Namespace>('/v1/namespaces', { method: 'POST', body: { name } })

export const getNamespace = (call: Authed, id: string) => call<Namespace>(base(id))

export const renameNamespace = (call: Authed, id: string, name: string) =>
  call<Namespace>(base(id), { method: 'PATCH', body: { name } })

export const deactivateNamespace = (call: Authed, id: string) =>
  call<null>(`${base(id)}/deactivate`, { method: 'POST' })

export const reactivateNamespace = (call: Authed, id: string) =>
  call<null>(`${base(id)}/reactivate`, { method: 'POST' })

export const deleteNamespace = (call: Authed, id: string) => call<null>(base(id), { method: 'DELETE' })

export const listMembers = (call: Authed, id: string) =>
  call<{ members: NamespaceMember[] }>(`${base(id)}/members`).then((r) => r.members)

/** Invite an account; it becomes a member only once it accepts (202, the same answer whether or not it exists). */
export const inviteMember = (call: Authed, id: string, identityId: string, role: NamespaceRole) =>
  call<NamespaceInvite>(`${base(id)}/members`, { method: 'POST', body: { identity_id: identityId, role } })

/** The signed-in account's pending invites. */
export const listInvites = (call: Authed) =>
  call<{ invites: NamespaceInvite[] }>('/v1/namespace-invites').then((r) => r.invites)

export const acceptInvite = (call: Authed, id: string) =>
  call<NamespaceMember>(`${base(id)}/invites/accept`, { method: 'POST' })

export const declineInvite = (call: Authed, id: string) =>
  call<null>(`${base(id)}/invites/decline`, { method: 'POST' })

export const updateMember = (call: Authed, id: string, identityId: string, role: NamespaceRole) =>
  call<NamespaceMember>(`${base(id)}/members/${enc(identityId)}`, { method: 'PATCH', body: { role } })

export const removeMember = (call: Authed, id: string, identityId: string) =>
  call<null>(`${base(id)}/members/${enc(identityId)}`, { method: 'DELETE' })
