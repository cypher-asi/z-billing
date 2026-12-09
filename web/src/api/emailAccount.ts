/**
 * Email verification, password reset and change-password endpoints.
 *
 * OPAQUE messages are base64 strings produced and consumed by the crypto
 * worker. The endpoints that take an address from anyone (resend, reset
 * request) answer 202 whether or not the address exists.
 */
import { request } from './client'
import type { EmailStatus, EmailVerifyResponse } from './types'
import type { Authed } from './zid'

/**
 * Open a verification link: marks the address verified (or attaches it).
 * A sign-up link also needs the secret this browser got when it started the
 * sign-up; the server ignores it for other links.
 */
export const verifyEmail = (token: string, pendingSignUpSecret?: string) =>
  request<EmailVerifyResponse>('/v1/auth/email/verify', {
    method: 'POST',
    body: pendingSignUpSecret ? { token, pending_sign_up_secret: pendingSignUpSecret } : { token },
  })

export const resendVerification = (email: string) =>
  request<{ status: string }>('/v1/auth/email/verify/resend', { method: 'POST', body: { email } })

/** The caller's email and whether it is verified; 404 when it has none. */
export const getEmailStatus = (call: Authed) => call<EmailStatus>('/v1/auth/email/status')

export const requestPasswordReset = (email: string) =>
  request<{ status: string }>('/v1/auth/password/reset/request', { method: 'POST', body: { email } })

export const passwordResetInit = (token: string, registrationRequest: string) =>
  request<{ registration_response: string }>('/v1/auth/password/reset/init', {
    method: 'POST',
    body: { token, registration_request: registrationRequest },
  })

export const passwordResetFinish = (token: string, registrationUpload: string) =>
  request<{ status: string }>('/v1/auth/password/reset/finish', {
    method: 'POST',
    body: { token, registration_upload: registrationUpload },
  })

export interface ChangePasswordInit {
  credential_response: string
  registration_response: string
  login_state_id: string
}

export const changePasswordInit = (
  call: Authed,
  body: { email: string; credential_request: string; registration_request: string },
) => call<ChangePasswordInit>('/v1/auth/password/change/init', { method: 'POST', body })

export const changePasswordFinish = (
  call: Authed,
  body: { login_state_id: string; credential_finalization: string; registration_upload: string },
) => call<{ status: string }>('/v1/auth/password/change/finish', { method: 'POST', body })
