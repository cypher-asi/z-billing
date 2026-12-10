import { describe, expect, it } from 'vitest'
import type { NamespaceInvite } from '@/api/types'
import { credentialProvider, providerName } from './format'
import {
  assignableRoles,
  canManage,
  inviteActionErrorText,
  inviteErrorText,
  inviteNamespaceLabel,
  isPersonalNamespace,
  namespaceNameProblem,
} from './namespaces'

const invite: NamespaceInvite = {
  namespace_id: '1fc7ad20-98c9-4a1b-9c3d-0123456789ab',
  identity_id: 'me',
  role: 'member',
  invited_by: 'them',
  created_at: '2026-01-01T00:00:00Z',
  expires_at: '2026-01-08T00:00:00Z',
}

describe('namespaces', () => {
  it('labels an invite by name, else by short ID', () => {
    expect(inviteNamespaceLabel({ ...invite, namespace_name: 'Team' })).toBe('Team')
    expect(inviteNamespaceLabel(invite)).toBe('1fc7ad20…89ab')
    expect(inviteNamespaceLabel({ ...invite, namespace_name: ' ' })).toBe('1fc7ad20…89ab')
  })

  it('words invite errors for people', () => {
    expect(inviteErrorText('CONFLICT', 'Member already exists')).toBe(
      'That account is already a member of this namespace.',
    )
    const race = 'The record changed during the update; try again'
    expect(inviteErrorText('CONFLICT', race)).toBe(race)
    expect(inviteErrorText('NOT_FOUND', 'Namespace not found')).toBe('Namespace not found')
    expect(inviteActionErrorText('NOT_FOUND', 'Invite not found')).toBe('This invite has expired or is no longer valid.')
    expect(inviteActionErrorText('CONFLICT', race)).toBe(race)
  })

  it('recognises a personal namespace by its owner ID', () => {
    const ns = { namespace_id: 'a', name: 'A', owner_identity_id: 'a', active: true, created_at: '' }
    expect(isPersonalNamespace(ns)).toBe(true)
    expect(isPersonalNamespace({ ...ns, namespace_id: 'b' })).toBe(false)
  })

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
