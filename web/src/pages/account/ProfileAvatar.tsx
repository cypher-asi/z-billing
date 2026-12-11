import { useState } from 'react'
import { IDENTICON_SIZE, identiconCells } from '@/lib/identicon'

interface ProfileAvatarProps {
  /** The account ID: it seeds the pixel pattern shown when there is no picture. */
  seed: string
  /** The profile picture's link, if one is set. */
  src?: string
}

/**
 * The profile picture, or a pixel pattern unique to the account. A picture
 * that fails to load (removed elsewhere, offline) falls back to the pattern.
 */
export function ProfileAvatar({ seed, src }: ProfileAvatarProps) {
  const [failed, setFailed] = useState<string | null>(null)
  if (src && src !== failed) {
    return <img className="profile-avatar" src={src} alt="Profile photo" onError={() => setFailed(src)} />
  }
  const cells = identiconCells(seed)
  return (
    <svg
      className="profile-avatar"
      viewBox={`-1 -1 ${IDENTICON_SIZE + 2} ${IDENTICON_SIZE + 2}`}
      shapeRendering="crispEdges"
      aria-hidden="true"
    >
      {cells.flatMap((row, y) =>
        row.map((filled, x) => (filled ? <rect key={`${x}-${y}`} x={x} y={y} width={1} height={1} /> : null)),
      )}
    </svg>
  )
}
