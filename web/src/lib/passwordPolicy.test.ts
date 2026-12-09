import { describe, expect, it } from 'vitest'
import { localProblem, MIN_LENGTH, rangeContains } from './passwordPolicy'

describe('localProblem', () => {
  it('rejects short passwords', () => {
    expect(localProblem('a'.repeat(MIN_LENGTH - 1) + 'b')).toBeNull()
    expect(localProblem('short')).toMatch(/at least/)
  })

  it('rejects a single repeated character', () => {
    expect(localProblem('x'.repeat(20))).toMatch(/repeating/)
  })

  it('rejects passwords containing the email name', () => {
    expect(localProblem('my-alice-password-1', 'alice@example.com')).toMatch(/email/)
    expect(localProblem('violet-harbor-lantern', 'alice@example.com')).toBeNull()
  })

  it('counts characters, not UTF-16 units', () => {
    expect(localProblem('😀'.repeat(11) + 'a')).toBeNull()
  })
})

describe('rangeContains', () => {
  const body = '0018A45C4D1DEF81644B54AB7F969B88D65:10\r\n00D4F6E8FA6EECAD2A3AA415EEC418D38EC:0\r\n'

  it('finds a listed suffix with a positive count', () => {
    expect(rangeContains(body, '0018A45C4D1DEF81644B54AB7F969B88D65')).toBe(true)
  })

  it('ignores padding entries with a zero count', () => {
    expect(rangeContains(body, '00D4F6E8FA6EECAD2A3AA415EEC418D38EC')).toBe(false)
  })

  it('returns false for an absent suffix', () => {
    expect(rangeContains(body, 'FFFF')).toBe(false)
  })
})
