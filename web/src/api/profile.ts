/** zid-server profile endpoints: the signed-in account's own profile. */
import type { Profile, ProfileChanges } from './types'
import type { Authed } from './zid'

export const getProfile = (call: Authed) => call<Profile>('/v1/profile')

export const updateProfile = (call: Authed, changes: ProfileChanges) =>
  call<Profile>('/v1/profile', { method: 'PATCH', body: changes })

/** Upload the avatar: the image file itself is the body (not JSON or multipart). */
export const uploadAvatar = (call: Authed, file: Blob) =>
  call<Profile>('/v1/profile/avatar', { method: 'PUT', file })

export const removeAvatar = (call: Authed) => call<Profile>('/v1/profile/avatar', { method: 'DELETE' })
