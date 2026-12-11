import { describe, expect, it } from 'vitest'
import { ApiError } from '@/api/client'
import type { Profile } from '@/api/types'
import {
  MAX_AVATAR_BYTES,
  avatarFileProblem,
  changesFromDraft,
  charCount,
  draftFromProfile,
  draftProblems,
  explainAvatarError,
  fieldProblem,
} from './profile'

const profile: Profile = {
  identity_id: 'id',
  name: 'Ada',
  bio: null,
  status: 'Busy',
  avatar_url: null,
  updated_at: null,
}

describe('fieldProblem', () => {
  it('accepts values at the limit, counting code points', () => {
    expect(fieldProblem('name', 'a'.repeat(64))).toBeNull()
    expect(fieldProblem('name', '😀'.repeat(64))).toBeNull()
    expect(charCount('😀')).toBe(1)
  })

  it('refuses values over the limit after trimming', () => {
    expect(fieldProblem('name', ` ${'a'.repeat(64)} `)).toBeNull()
    expect(fieldProblem('name', 'a'.repeat(65))).toBe('Name is too long: 65 of 64 characters.')
    expect(fieldProblem('status', 'a'.repeat(101))).toBe('Status is too long: 101 of 100 characters.')
    expect(fieldProblem('bio', 'a'.repeat(501))).toBe('Bio is too long: 501 of 500 characters.')
  })

  it('keeps single-line fields on one line', () => {
    expect(fieldProblem('name', 'Ada\nLovelace')).toBe('Name must be a single line.')
    expect(fieldProblem('status', 'a\tb')).toBe('Status must be a single line.')
  })

  it('allows newlines and tabs in the bio but no other control characters', () => {
    expect(fieldProblem('bio', 'one\r\ntwo\tthree')).toBeNull()
    expect(fieldProblem('bio', 'bell\u0007')).toBe('Bio must not contain control characters.')
  })

  it('collects the problems of a draft by field', () => {
    expect(draftProblems({ name: 'ok', status: 'x'.repeat(101), bio: '' })).toEqual({
      status: 'Status is too long: 101 of 100 characters.',
    })
  })
})

describe('changesFromDraft', () => {
  it('sends only changed fields, trimmed, with blanks as null', () => {
    const draft = { ...draftFromProfile(profile), status: '   ', bio: ' Hello\r\nworld ' }
    expect(changesFromDraft(draft, profile)).toEqual({ status: null, bio: 'Hello\nworld' })
  })

  it('sends nothing when nothing changed', () => {
    expect(changesFromDraft({ ...draftFromProfile(profile), name: ' Ada ' }, profile)).toEqual({})
  })
})

describe('avatarFileProblem', () => {
  it('accepts supported images up to 2 MiB', () => {
    expect(avatarFileProblem({ size: MAX_AVATAR_BYTES, type: 'image/png' })).toBeNull()
    expect(avatarFileProblem({ size: 10, type: '' })).toBeNull()
  })

  it('refuses large, empty and unsupported files', () => {
    expect(avatarFileProblem({ size: 3 * 1024 * 1024, type: 'image/jpeg' })).toBe(
      'That image is too large. Choose one of 2 MB or less.',
    )
    expect(avatarFileProblem({ size: 0, type: 'image/png' })).toMatch(/^That file is empty/)
    expect(avatarFileProblem({ size: 10, type: 'image/svg+xml' })).toBe(
      'That file is not a PNG, JPEG, WebP or GIF image.',
    )
  })
})

describe('explainAvatarError', () => {
  it('explains too-large and wrong-type answers, keeping the code', () => {
    const large = explainAvatarError(new ApiError(413, 'PAYLOAD_TOO_LARGE', 'too large (max 2097152 bytes)'))
    expect(large).toMatchObject({ code: 'PAYLOAD_TOO_LARGE', message: 'That image is too large. Choose one of 2 MB or less.' })
    const wrong = explainAvatarError(new ApiError(415, 'HTTP_415', 'Request failed (415)'))
    expect(wrong).toMatchObject({ status: 415, message: 'That file is not a PNG, JPEG, WebP or GIF image.' })
  })

  it('leaves other errors alone', () => {
    const frozen = new ApiError(403, 'IDENTITY_FROZEN', 'This account is frozen.')
    expect(explainAvatarError(frozen)).toBe(frozen)
  })
})
