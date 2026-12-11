/**
 * A 5x5 pixel pattern derived from a string (an account ID), mirrored left
 * to right like the pixel avatars of the reference design. It stands in for
 * the profile picture until the account has one; the same seed always gives
 * the same pattern.
 */

export const IDENTICON_SIZE = 5

/** FNV-1a, 32-bit: small, stable and spread enough for 15 bits of pattern. */
function fnv1a(value: string): number {
  let hash = 0x811c9dc5
  for (let i = 0; i < value.length; i += 1) {
    hash ^= value.charCodeAt(i)
    hash = Math.imul(hash, 0x01000193) >>> 0
  }
  return hash
}

/** Rows of cells, `true` where a pixel is filled. */
export function identiconCells(seed: string): boolean[][] {
  const hash = fnv1a(seed)
  const half = Math.ceil(IDENTICON_SIZE / 2)
  const rows: boolean[][] = []
  for (let row = 0; row < IDENTICON_SIZE; row += 1) {
    const cells: boolean[] = []
    for (let col = 0; col < IDENTICON_SIZE; col += 1) {
      const source = col < half ? col : IDENTICON_SIZE - 1 - col
      cells.push(((hash >>> (row * half + source)) & 1) === 1)
    }
    rows.push(cells)
  }
  return rows
}
