import { Button } from './Button'
import { TextArea } from './TextArea'

interface PhraseFieldsProps {
  phrases: string[]
  onChange: (phrases: string[]) => void
}

/** Inputs for recovery phrases; the user may add up to five. */
export function PhraseFields({ phrases, onChange }: PhraseFieldsProps) {
  const set = (index: number, value: string) => onChange(phrases.map((p, i) => (i === index ? value : p)))
  return (
    <>
      {phrases.map((phrase, index) => (
        <TextArea
          // Inputs are positional and never reordered.
          key={index}
          label={`Recovery phrase ${index + 1}`}
          rows={2}
          value={phrase}
          onChange={(e) => set(index, e.target.value)}
        />
      ))}
      {phrases.length < 5 && (
        <Button variant="link" onClick={() => onChange([...phrases, ''])}>
          Add another phrase
        </Button>
      )}
    </>
  )
}
