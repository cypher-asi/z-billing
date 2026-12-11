import { describe, expect, it } from 'vitest'
import { IDENTICON_SIZE, identiconCells } from './identicon'

describe('identiconCells', () => {
  it('is a square grid of the identicon size', () => {
    const cells = identiconCells('0b4c7f3e-9a1d-4e2b-8c6f-5d3a2e1f0a9b')
    expect(cells).toHaveLength(IDENTICON_SIZE)
    for (const row of cells) expect(row).toHaveLength(IDENTICON_SIZE)
  })

  it('mirrors every row left to right', () => {
    for (const row of identiconCells('some-account')) expect(row).toEqual([...row].reverse())
  })

  it('gives the same pattern for the same seed and differs between seeds', () => {
    expect(identiconCells('account-a')).toEqual(identiconCells('account-a'))
    expect(identiconCells('account-a')).not.toEqual(identiconCells('account-b'))
  })
})
