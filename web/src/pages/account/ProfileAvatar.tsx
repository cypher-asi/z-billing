import { IDENTICON_SIZE, identiconCells } from '@/lib/identicon'

interface ProfileAvatarProps {
  /** The account ID: it seeds the pixel pattern shown until a picture is set. */
  seed: string
  /** The profile picture, once accounts can upload one. */
  src?: string
}

/** The profile picture, or a pixel pattern unique to the account. */
export function ProfileAvatar({ seed, src }: ProfileAvatarProps) {
  if (src) {
    return <img className="profile-avatar" src={src} alt="" />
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
