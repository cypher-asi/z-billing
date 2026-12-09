/** Namespace display and permission rules, mirroring zid-identity-core. */
import type { NamespaceMember, NamespaceRole } from '@/api/types'

export const NAME_MAX = 64

export const ROLE_LABELS: Record<NamespaceRole, string> = { owner: 'Owner', admin: 'Admin', member: 'Member' }

/** Why `name` is not a valid namespace name, or null. */
export function namespaceNameProblem(name: string): string | null {
  const trimmed = name.trim()
  if (!trimmed) return 'Enter a name.'
  if (trimmed.length > NAME_MAX) return `Use at most ${NAME_MAX} characters.`
  return null
}

/** Roles `actor` may give when adding a member (never owner: there is one). */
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
