import { useId, type TextareaHTMLAttributes } from 'react'

interface TextAreaProps extends TextareaHTMLAttributes<HTMLTextAreaElement> {
  label: string
  hint?: string
  error?: string | null
}

export function TextArea({ label, hint, error, id, ...area }: TextAreaProps) {
  const autoId = useId()
  const areaId = id ?? autoId
  return (
    <div className="field">
      <label htmlFor={areaId}>{label}</label>
      <textarea
        id={areaId}
        aria-invalid={error ? true : undefined}
        aria-describedby={hint ? `${areaId}-hint` : undefined}
        spellCheck={false}
        autoCapitalize="off"
        autoComplete="off"
        {...area}
      />
      {hint && (
        <span id={`${areaId}-hint`} className="hint">
          {hint}
        </span>
      )}
      {error && <span className="field-error">{error}</span>}
    </div>
  )
}
