import { useState } from 'react'
import { Alert } from './Alert'
import { Button } from './Button'
import { CopyButton } from './CopyButton'

interface RecoveryPhrasesProps {
  identityId: string
  phrases: string[]
  onDone: () => void
}

function download(identityId: string, phrases: string[]) {
  const text = [
    'zid recovery phrases',
    `Account ID: ${identityId}`,
    '',
    ...phrases.map((p, i) => `Phrase ${i + 1}: ${p}`),
    '',
    'Any 3 phrases recover your account. Keep them offline and separate.',
    '',
  ].join('\n')
  const url = URL.createObjectURL(new Blob([text], { type: 'text/plain' }))
  const link = document.createElement('a')
  link.href = url
  link.download = `zid-recovery-${identityId.slice(0, 8)}.txt`
  link.click()
  URL.revokeObjectURL(url)
}

/** Shows the user's three recovery phrases once and asks them to save them. */
export function RecoveryPhrases({ identityId, phrases, onDone }: RecoveryPhrasesProps) {
  const [saved, setSaved] = useState(false)
  const all = `Account ID: ${identityId}\n` + phrases.map((p, i) => `Phrase ${i + 1}: ${p}`).join('\n')
  return (
    <div>
      <h1>Save your recovery phrases</h1>
      <Alert kind="warning">
        These phrases are the only way back into your account if you lose this browser. zid cannot show them again
        or reset them for you.
      </Alert>
      <p>
        Your account ID is <code>{identityId}</code>. Keep it with the phrases: recovery needs both.
      </p>
      <ol className="phrases">
        {phrases.map((phrase) => (
          <li key={phrase}>{phrase}</li>
        ))}
      </ol>
      <div className="row">
        <CopyButton value={all} label="Copy all" />
        <Button variant="secondary" onClick={() => download(identityId, phrases)}>
          Download as text
        </Button>
      </div>
      <p className="muted small">
        Store them offline, ideally in different places. Your account is stored as five pieces; this browser keeps two,
        encrypted with your passphrase, and any three pieces rebuild your key.
      </p>
      <label className="check">
        <input type="checkbox" checked={saved} onChange={(e) => setSaved(e.target.checked)} />
        <span>I have saved my account ID and all three recovery phrases.</span>
      </label>
      <Button block disabled={!saved} onClick={onDone}>
        Continue
      </Button>
    </div>
  )
}
