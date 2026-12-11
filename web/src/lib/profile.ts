/**
 * Browser-side checks for profile edits, mirroring zid-server's rules so
 * most mistakes are caught before a request: values are trimmed, limits
 * count characters (code points, as the server does), single-line fields
 * take no control characters and the bio allows only newlines and tabs.
 * The server stays the authority; its errors are shown as they come.
 */
import { ApiError, errorMessage } from '@/api/client'
import type { Profile, ProfileChanges } from '@/api/types'

export const PROFILE_LIMITS = { name: 64, status: 100, bio: 500 } as const

export type ProfileField = keyof typeof PROFILE_LIMITS
export type ProfileDraft = Record<ProfileField, string>
export type DraftProblems = Partial<Record<ProfileField, string>>

const LABELS: Record<ProfileField, string> = { name: 'Name', status: 'Status', bio: 'Bio' }
const FIELDS: ProfileField[] = ['name', 'status', 'bio']

/** Largest avatar image the server accepts, in bytes (2 MiB). */
export const MAX_AVATAR_BYTES = 2 * 1024 * 1024
export const AVATAR_TYPES = ['image/png', 'image/jpeg', 'image/webp', 'image/gif'] as const

const TOO_LARGE = 'That image is too large. Choose one of 2 MB or less.'
const WRONG_TYPE = 'That file is not a PNG, JPEG, WebP or GIF image.'

const CONTROL = /\p{Cc}/u
const BIO_CONTROL = /[^\P{Cc}\n\t]/u

/** Characters in `value`, counted by code point like the server. */
export function charCount(value: string): number {
  return [...value].length
}

/** The value the server would store: trimmed, bio line endings as `\n`. */
export function normalizeField(field: ProfileField, value: string): string {
  return (field === 'bio' ? value.replace(/\r\n/g, '\n') : value).trim()
}

/** Why the server would refuse `value` for `field`, or null. */
export function fieldProblem(field: ProfileField, value: string): string | null {
  const normalized = normalizeField(field, value)
  const label = LABELS[field]
  if (field === 'bio' ? BIO_CONTROL.test(normalized) : CONTROL.test(normalized)) {
    return field === 'bio' ? `${label} must not contain control characters.` : `${label} must be a single line.`
  }
  const count = charCount(normalized)
  const max = PROFILE_LIMITS[field]
  return count > max ? `${label} is too long: ${count} of ${max} characters.` : null
}

/** The problem with each field of `draft` that has one. */
export function draftProblems(draft: ProfileDraft): DraftProblems {
  const problems: DraftProblems = {}
  for (const field of FIELDS) {
    const problem = fieldProblem(field, draft[field])
    if (problem) problems[field] = problem
  }
  return problems
}

/** The editable text of `profile`, with empty strings for unset fields. */
export function draftFromProfile(profile: Profile): ProfileDraft {
  return { name: profile.name ?? '', status: profile.status ?? '', bio: profile.bio ?? '' }
}

/** Only the fields the draft changes; a cleared field becomes null. */
export function changesFromDraft(draft: ProfileDraft, profile: Profile): ProfileChanges {
  const changes: ProfileChanges = {}
  for (const field of FIELDS) {
    const value = normalizeField(field, draft[field])
    if (value !== (profile[field] ?? '')) changes[field] = value === '' ? null : value
  }
  return changes
}

/** Why `file` cannot be an avatar, or null. An unknown type is left to the server. */
export function avatarFileProblem(file: { size: number; type: string }): string | null {
  if (file.size === 0) return 'That file is empty. Choose a PNG, JPEG, WebP or GIF image.'
  if (file.type && !(AVATAR_TYPES as readonly string[]).includes(file.type)) {
    return WRONG_TYPE
  }
  if (file.size > MAX_AVATAR_BYTES) {
    return TOO_LARGE
  }
  return null
}

/**
 * The avatar upload's error with a readable message for a too-large (413)
 * or wrong-type (415) image, keeping its status and code; other errors are
 * returned as they are.
 */
export function explainAvatarError(error: unknown): Error {
  if (!(error instanceof ApiError)) return error instanceof Error ? error : new Error(errorMessage(error))
  if (error.status === 413 || error.code === 'PAYLOAD_TOO_LARGE') {
    return new ApiError(error.status, error.code, TOO_LARGE)
  }
  if (error.status === 415 || error.code === 'UNSUPPORTED_MEDIA_TYPE') {
    return new ApiError(error.status, error.code, WRONG_TYPE)
  }
  return error
}
