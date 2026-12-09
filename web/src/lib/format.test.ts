import { describe, expect, it } from 'vitest'
import { defaultDeviceName, isAccountId, tierLabel } from './format'

describe('format', () => {
  it('names the device from the user agent', () => {
    const mac = 'Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/605.1.15 Version/17.0 Safari/605.1.15'
    const win = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/120.0 Safari/537.36'
    expect(defaultDeviceName(mac)).toBe('Safari on macOS')
    expect(defaultDeviceName(win)).toBe('Chrome on Windows')
    expect(defaultDeviceName('curl/8')).toBe('Browser')
  })

  it('recognises account IDs', () => {
    expect(isAccountId(' 1fc7ad20-98c9-42a0-a92c-5de979e6699a ')).toBe(true)
    expect(isAccountId('1fc7ad20')).toBe(false)
  })

  it('labels tiers', () => {
    expect(tierLabel('self_sovereign')).toBe('Self-custody')
    expect(tierLabel('managed')).toBe('Managed by zid')
  })
})
