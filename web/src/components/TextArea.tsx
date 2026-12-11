import { useId, type TextareaHTMLAttributes } from 'react'
import { Textarea } from '@cypher-asi/zui'

interface TextAreaProps extends TextareaHTMLAttributes<HTMLTextAreaElement> {
  label: string
  hint?: string
  error?: string | null
}

/** A labelled ZUI Textarea, for phrases and keys. */
export function TextArea({ label, hint, error, id, ...area }: TextAreaProps) {
  const autoId = useId()
  const areaId = id ?? autoId
  const hintId = `${areaId}-hint`
  const errorId = `${areaId}-error`
  const describedBy = [hint ? hintId : '', error ? errorId : ''].filter(Boolean).join(' ') || undefined
  return (
    <div className="field">
      <label htmlFor={areaId}>{label}</label>
      <Textarea
        id={areaId}
        aria-invalid={error ? true : undefined}
        aria-describedby={describedBy}
        spellCheck={false}
        autoCapitalize="off"
        autoComplete="off"
        {...area}
      />
      {hint && (
        <span id={hintId} className="hint">
          {hint}
        </span>
      )}
      {error && (
        <span id={errorId} className="field-error">
          {error}
        </span>
      )}
    </div>
  )
}
