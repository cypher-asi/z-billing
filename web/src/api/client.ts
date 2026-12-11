/**
 * HTTP client for zid-server on the same origin.
 *
 * Errors become ApiError with the server's code and a user-facing message.
 * Request and response bodies are never logged (they carry tokens and
 * signatures).
 */

const TIMEOUT_MS = 20_000

export class ApiError extends Error {
  readonly status: number
  readonly code: string

  constructor(status: number, code: string, message: string) {
    super(message)
    this.name = 'ApiError'
    this.status = status
    this.code = code
  }
}

interface ServerErrorBody {
  error?: { code?: string; message?: string }
}

const SESSION_ENDED = 'Your session has ended. Please sign in again.'
const NOT_ACCEPTED = 'Those sign-in details were not accepted.'

const FRIENDLY: Record<string, string> = {
  RATE_LIMITED: 'Too many attempts. Please wait a minute and try again.',
  IDENTITY_FROZEN: 'This account is frozen.',
  MACHINE_REVOKED: 'This device has been removed from the account.',
  INVALID_SIGNATURE: 'The signature was not accepted.',
  CHALLENGE_EXPIRED: 'That took too long. Please try again.',
  INTERNAL_ERROR: 'Something went wrong on our side. Please try again.',
  EMAIL_NOT_VERIFIED:
    'Verify your email address first: open the link we emailed you, then try again. Until then you cannot add sign-in methods or devices, or take over your keys.',
  INVALID_TOKEN: 'This link is invalid, has expired or was already used.',
}

async function toApiError(res: Response, hadToken: boolean): Promise<ApiError> {
  if (res.status === 429) return new ApiError(429, 'RATE_LIMITED', FRIENDLY.RATE_LIMITED ?? '')
  let body: ServerErrorBody = {}
  try {
    body = (await res.json()) as ServerErrorBody
  } catch {
    // Non-JSON error (e.g. a proxy page); fall back to the status below.
  }
  const code = body.error?.code ?? `HTTP_${res.status}`
  if (code === 'UNAUTHORIZED') return new ApiError(401, code, hadToken ? SESSION_ENDED : NOT_ACCEPTED)
  const message =
    FRIENDLY[code] ?? body.error?.message ?? (res.status >= 500 ? FRIENDLY.INTERNAL_ERROR : `Request failed (${res.status})`)
  return new ApiError(res.status, code, message ?? 'Request failed')
}

export interface RequestOptions {
  method?: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE'
  body?: unknown
  /** A file sent as the raw body instead of JSON (`body` is then ignored). */
  file?: Blob
  token?: string | null
}

function requestBody(options: RequestOptions): BodyInit | undefined {
  if (options.file) return options.file
  return options.body === undefined ? undefined : JSON.stringify(options.body)
}

/** Send a request; resolves to the parsed JSON body (or null for 204). */
export async function request<T>(path: string, options: RequestOptions = {}): Promise<T> {
  const headers: Record<string, string> = { Accept: 'application/json' }
  if (options.body !== undefined && !options.file) headers['Content-Type'] = 'application/json'
  if (options.token) headers.Authorization = `Bearer ${options.token}`
  const controller = new AbortController()
  const timer = setTimeout(() => controller.abort(), TIMEOUT_MS)
  let res: Response
  try {
    res = await fetch(path, {
      method: options.method ?? 'GET',
      headers,
      body: requestBody(options),
      signal: controller.signal,
      credentials: 'same-origin',
    })
  } catch {
    throw new ApiError(0, 'NETWORK', 'Could not reach the server. Check your connection and try again.')
  } finally {
    clearTimeout(timer)
  }
  if (!res.ok) throw await toApiError(res, Boolean(options.token))
  if (res.status === 204) return null as T
  const text = await res.text()
  return (text ? JSON.parse(text) : null) as T
}

/** A message suitable for display from any thrown value. */
export function errorMessage(error: unknown): string {
  if (error instanceof Error && error.message) return error.message
  return 'Something went wrong. Please try again.'
}

/** The server's error code of a thrown value, or null. */
export function errorCode(error: unknown): string | null {
  return error instanceof ApiError ? error.code : null
}
