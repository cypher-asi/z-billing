import { useRef, useState, type ChangeEvent } from 'react'
import { removeAvatar, uploadAvatar } from '@/api/profile'
import type { Profile } from '@/api/types'
import { ActionError } from '@/components/ActionError'
import { Button } from '@/components/Button'
import { useAction } from '@/lib/hooks'
import { AVATAR_TYPES, avatarFileProblem, explainAvatarError } from '@/lib/profile'
import { useSession } from '@/session/useSession'

type Doing = 'upload' | 'remove'

interface AvatarControlsProps {
  hasAvatar: boolean
  /** Called with the profile the server returns after a change. */
  onChanged: (profile: Profile) => void
}

/**
 * Upload, replace or remove the profile photo. Each takes effect at once:
 * a chosen file is checked in the browser (type and size) and uploaded.
 */
export function AvatarControls({ hasAvatar, onChanged }: AvatarControlsProps) {
  const { doing, busy, error, errorCode, upload, remove } = useAvatarActions(onChanged)
  const input = useRef<HTMLInputElement>(null)

  const pick = (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0]
    // Cleared so choosing the same file again (after an error) still fires.
    event.target.value = ''
    if (file) upload(file)
  }

  return (
    <div className="profile-photo-actions">
      <input
        ref={input}
        type="file"
        accept={AVATAR_TYPES.join(',')}
        className="visually-hidden"
        tabIndex={-1}
        aria-label="Profile photo file"
        onChange={pick}
      />
      <PhotoButtons
        hasAvatar={hasAvatar}
        doing={doing}
        busy={busy}
        onChoose={() => input.current?.click()}
        onRemove={remove}
      />
      <span className="hint">PNG, JPEG, WebP or GIF, up to 2 MB.</span>
      <ActionError error={error} code={errorCode} />
    </div>
  )
}

/** Upload (after the browser's checks) and remove, one at a time. */
function useAvatarActions(onChanged: (profile: Profile) => void) {
  const { call } = useSession()
  const { busy, error, errorCode, setError, run } = useAction()
  const [doing, setDoing] = useState<Doing | null>(null)
  const change = async (kind: Doing, action: () => Promise<Profile>) => {
    setDoing(kind)
    const updated = await run(action)
    setDoing(null)
    if (updated) onChanged(updated)
  }

  const upload = (file: File) => {
    const problem = avatarFileProblem(file)
    if (problem) {
      setError(problem)
      return
    }
    void change('upload', () =>
      uploadAvatar(call, file).catch((e: unknown) => {
        throw explainAvatarError(e)
      }),
    )
  }

  const remove = () => void change('remove', () => removeAvatar(call))
  return { doing, busy, error, errorCode, upload, remove }
}

interface PhotoButtonsProps {
  hasAvatar: boolean
  doing: Doing | null
  busy: boolean
  onChoose: () => void
  onRemove: () => void
}

/** Upload (or change) and remove, each showing when it is under way. */
function PhotoButtons({ hasAvatar, doing, busy, onChoose, onRemove }: PhotoButtonsProps) {
  return (
    <div className="row">
      <Button variant="secondary" size="sm" busy={doing === 'upload'} disabled={busy} onClick={onChoose}>
        {doing === 'upload' ? 'Uploading…' : hasAvatar ? 'Change photo' : 'Upload photo'}
      </Button>
      {hasAvatar && (
        <Button variant="link" busy={doing === 'remove'} disabled={busy} onClick={onRemove}>
          {doing === 'remove' ? 'Removing…' : 'Remove photo'}
        </Button>
      )}
    </div>
  )
}
