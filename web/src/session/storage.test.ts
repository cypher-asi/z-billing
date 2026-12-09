import { describe, expect, it } from 'vitest'
import { isSession, sessionFromLogin } from './storage'

const login = {
  access_token: 'access',
  refresh_token: 'refresh',
  session_id: 's-1',
  machine_id: 'm-1',
  expires_at: '2026-01-01T00:15:00Z',
}

describe('sessionFromLogin', () => {
  it('records when the sign-in happened, for actions that need a recent one', () => {
    const now = Date.parse('2026-01-01T00:00:00Z')
    const session = sessionFromLogin(login, 'email', now)
    expect(session).toEqual({
      accessToken: 'access',
      refreshToken: 'refresh',
      sessionId: 's-1',
      machineId: 'm-1',
      expiresAt: Date.parse(login.expires_at),
      method: 'email',
      signedInAt: now,
    })
  })

  it('still accepts sessions stored before the sign-in time was kept', () => {
    const older: Record<string, unknown> = { ...sessionFromLogin(login, 'wallet', 0) }
    delete older.signedInAt
    expect(isSession(older)).toBe(true)
  })
})
