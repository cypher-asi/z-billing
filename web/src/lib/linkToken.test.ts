import { describe, expect, it } from 'vitest'
import { linkToken } from './linkToken'

const HEX = 'a'.repeat(64)

describe('linkToken', () => {
  it('reads the token of an emailed link', () => {
    expect(linkToken(`?token=${HEX}`)).toBe(HEX)
    expect(linkToken(`?utm=x&token=${HEX}`)).toBe(HEX)
  })

  it('rejects missing, empty and malformed tokens', () => {
    expect(linkToken('')).toBeNull()
    expect(linkToken('?token=')).toBeNull()
    expect(linkToken('?token=short')).toBeNull()
    expect(linkToken(`?token=${HEX}%3Cscript%3E`)).toBeNull()
    expect(linkToken(`?token=${'a'.repeat(300)}`)).toBeNull()
  })
})
