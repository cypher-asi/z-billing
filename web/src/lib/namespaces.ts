/** Namespace display and permission rules, mirroring zid-identity-core. */
import type { Namespace, NamespaceInvite, NamespaceMember, NamespaceRole } from '@/api/types'
import { shortId } from './format'

export const NAME_MAX = 64

export const ROLE_LABELS: Record<NamespaceRole, string> = { owner: 'Owner', admin: 'Admin', member: 'Member' }

/** Why `name` is not a valid namespace name, or null. */
export function namespaceNameProblem(name: string): string | null {
  const trimmed = name.trim()
  if (!trimmed) return 'Enter a name.'
  if (trimmed.length > NAME_MAX) return `Use at most ${NAME_MAX} characters.`
  return null
}

/** Roles `actor` may give when inviting a member (never owner: there is one). */
export function assignableRoles(actor: NamespaceRole | null): NamespaceRole[] {
  if (actor === 'owner') return ['member', 'admin']
  if (actor === 'admin') return ['member']
  return []
}

/** Whether `actor` may change the role of, or remove, `target`. */
export function canManage(actor: NamespaceRole | null, target: NamespaceMember['role']): boolean {
  if (target === 'owner') return false
  if (actor === 'owner') return true
  return actor === 'admin' && target === 'member'
}

/** A personal namespace has its owner's identity ID; it can't be deactivated or deleted. */
export function isPersonalNamespace(namespace: Namespace): boolean {
  return namespace.namespace_id === namespace.owner_identity_id
}

/** What to call the namespace of an invite: its name, else its short ID. */
export function inviteNamespaceLabel(invite: NamespaceInvite): string {
  return invite.namespace_name?.trim() || shortId(invite.namespace_id)
}

const ALREADY_MEMBER = 'Member already exists'

/** The error to show for a failed invite; unknown errors keep the server's message. */
export function inviteErrorText(code: string | null, message: string): string {
  if (code === 'CONFLICT' && message === ALREADY_MEMBER) return 'That account is already a member of this namespace.'
  return message
}

/** The error to show when accepting or declining an invite fails. */
export function inviteActionErrorText(code: string | null, message: string): string {
  if (code === 'NOT_FOUND') return 'This invite has expired or is no longer valid.'
  return message
}
