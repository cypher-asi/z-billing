import { useState, type ChangeEvent, type FormEvent } from 'react'
import { updateProfile } from '@/api/profile'
import type { Profile } from '@/api/types'
import { ActionError } from '@/components/ActionError'
import { Button } from '@/components/Button'
import { Field } from '@/components/Field'
import { TextArea } from '@/components/TextArea'
import { useAction } from '@/lib/hooks'
import {
  PROFILE_LIMITS,
  changesFromDraft,
  charCount,
  draftFromProfile,
  draftProblems,
  normalizeField,
  type DraftProblems,
  type ProfileDraft,
  type ProfileField,
} from '@/lib/profile'
import { useSession } from '@/session/useSession'

interface ProfileFormProps {
  profile: Profile
  /** Called with the saved profile (the same one when nothing changed). */
  onSaved: (profile: Profile) => void
  onCancel: () => void
}

/** How much of a field's limit its (trimmed) value uses. */
function usage(field: ProfileField, value: string): string {
  return `${charCount(normalizeField(field, value))} / ${PROFILE_LIMITS[field]} characters`
}

/**
 * Edit the name, status and bio. Limits are checked as the user types; only
 * changed fields are sent, and a field left blank is cleared.
 */
export function ProfileForm({ profile, onSaved, onCancel }: ProfileFormProps) {
  const { call } = useSession()
  const { busy, error, errorCode, run } = useAction()
  const [draft, setDraft] = useState<ProfileDraft>(() => draftFromProfile(profile))
  const problems = draftProblems(draft)
  const invalid = Object.keys(problems).length > 0

  const edit = (field: ProfileField) => (event: ChangeEvent<HTMLInputElement | HTMLTextAreaElement>) => {
    const { value } = event.target
    setDraft((current) => ({ ...current, [field]: value }))
  }

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    if (invalid) return
    const changes = changesFromDraft(draft, profile)
    if (Object.keys(changes).length === 0) {
      onSaved(profile)
      return
    }
    const saved = await run(() => updateProfile(call, changes))
    if (saved) onSaved(saved)
  }

  return (
    <form className="profile-form stack" aria-label="Edit profile" onSubmit={submit} noValidate>
      <ActionError error={error} code={errorCode} />
      <ProfileFields draft={draft} problems={problems} edit={edit} />
      <div className="row">
        <Button type="submit" size="sm" busy={busy} disabled={invalid}>
          {busy ? 'Saving…' : 'Save profile'}
        </Button>
        <Button variant="secondary" size="sm" onClick={onCancel} disabled={busy}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

interface ProfileFieldsProps {
  draft: ProfileDraft
  problems: DraftProblems
  edit: (field: ProfileField) => (event: ChangeEvent<HTMLInputElement | HTMLTextAreaElement>) => void
}

/** The name, status and bio fields, each with its usage and any problem. */
function ProfileFields({ draft, problems, edit }: ProfileFieldsProps) {
  return (
    <>
        <Field
          label="Name"
          autoComplete="name"
          autoFocus
          value={draft.name}
          onChange={edit('name')}
          hint={usage('name', draft.name)}
          error={problems.name}
        />
        <Field
          label="Status"
          autoComplete="off"
          placeholder="What are you up to?"
          value={draft.status}
          onChange={edit('status')}
          hint={usage('status', draft.status)}
          error={problems.status}
        />
        <TextArea
          label="Bio"
          rows={4}
          spellCheck
          autoCapitalize="sentences"
          value={draft.bio}
          onChange={edit('bio')}
          hint={usage('bio', draft.bio)}
          error={problems.bio}
        />
    </>
  )
}
