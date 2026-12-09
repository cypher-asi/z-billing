import { describe, expect, it } from 'vitest'
import { credentialProvider, providerName } from './format'
import { assignableRoles, canManage, namespaceNameProblem } from './namespaces'

describe('namespaces', () => {
  it('validates names', () => {
    expect(namespaceNameProblem('  ')).toBe('Enter a name.')
    expect(namespaceNameProblem('x'.repeat(65))).toMatch(/at most/)
    expect(namespaceNameProblem(' Team ')).toBeNull()
  })

  it('follows the server role rules', () => {
    expect(assignableRoles('owner')).toEqual(['member', 'admin'])
    expect(assignableRoles('admin')).toEqual(['member'])
    expect(assignableRoles('member')).toEqual([])
    expect(canManage('owner', 'admin')).toBe(true)
    expect(canManage('admin', 'member')).toBe(true)
    expect(canManage('admin', 'admin')).toBe(false)
    expect(canManage('owner', 'owner')).toBe(false)
    expect(canManage('member', 'member')).toBe(false)
  })
})

describe('oauth providers', () => {
  it('maps listed credential IDs to route slugs', () => {
    expect(credentialProvider('Google')).toBe('google')
    expect(credentialProvider('X')).toBe('x')
    expect(credentialProvider('EpicGames')).toBe('epic')
    expect(credentialProvider('Unknown')).toBeNull()
    expect(providerName('EpicGames')).toBe('Epic Games')
  })
})
