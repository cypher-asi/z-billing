import { Field } from './Field'
import { MIN_LENGTH } from '@/lib/passwordPolicy'

export interface NewSecretValue {
  secret: string
  confirm: string
}

interface NewSecretFieldsProps {
  label: string
  value: NewSecretValue
  onChange: (value: NewSecretValue) => void
  error?: string | null
  hint?: string
}

/** A new password or passphrase with confirmation. */
export function NewSecretFields({ label, value, onChange, error, hint }: NewSecretFieldsProps) {
  const mismatch = value.confirm.length > 0 && value.confirm !== value.secret
  return (
    <>
      <Field
        label={label}
        type="password"
        autoComplete="new-password"
        required
        value={value.secret}
        onChange={(e) => onChange({ ...value, secret: e.target.value })}
        hint={hint ?? `At least ${MIN_LENGTH} characters. A few unrelated words work well.`}
        error={error}
      />
      <Field
        label={`Confirm ${label.toLowerCase()}`}
        type="password"
        autoComplete="new-password"
        required
        value={value.confirm}
        onChange={(e) => onChange({ ...value, confirm: e.target.value })}
        error={mismatch ? 'Does not match.' : null}
      />
    </>
  )
}
