import { describe, expect, it } from 'vitest'
import { reauthReturnPath, reauthSignInState } from './reauth'

describe('reauthReturnPath', () => {
  it('returns to the page the action was refused on', () => {
    expect(reauthReturnPath('/account')).toBe('/account')
    expect(reauthReturnPath('/account/upgrade')).toBe('/account/upgrade')
    expect(reauthReturnPath('/account/devices')).toBe('/account/devices')
  })

  it('sends a refused OAuth callback back to the account, not to the used callback', () => {
    expect(reauthReturnPath('/oauth/google/callback')).toBe('/account')
    expect(reauthReturnPath('/oauth/epic/callback/')).toBe('/account')
  })

  it('never returns to something that is not an app path', () => {
    expect(reauthReturnPath('')).toBe('/account')
    expect(reauthReturnPath('https://evil.example/account')).toBe('/account')
    expect(reauthReturnPath('//evil.example/account')).toBe('/account')
  })
})

describe('reauthSignInState', () => {
  it('asks the sign-in page for a new sign-in and the way back', () => {
    expect(reauthSignInState('/account')).toEqual({ from: '/account', reauth: true })
    expect(reauthSignInState('/oauth/google/callback')).toEqual({ from: '/account', reauth: true })
  })
})
