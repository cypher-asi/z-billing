/** zid-server namespace and namespace member endpoints (all authenticated). */
import type { Namespace, NamespaceMember, NamespaceRole } from './types'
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

export const addMember = (call: Authed, id: string, identityId: string, role: NamespaceRole) =>
  call<NamespaceMember>(`${base(id)}/members`, { method: 'POST', body: { identity_id: identityId, role } })

export const updateMember = (call: Authed, id: string, identityId: string, role: NamespaceRole) =>
  call<NamespaceMember>(`${base(id)}/members/${enc(identityId)}`, { method: 'PATCH', body: { role } })

export const removeMember = (call: Authed, id: string, identityId: string) =>
  call<null>(`${base(id)}/members/${enc(identityId)}`, { method: 'DELETE' })
