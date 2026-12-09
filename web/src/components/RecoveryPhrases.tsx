import { useState, type ReactNode } from 'react'
import { Code, Heading, Text } from '@cypher-asi/zui'
import { PageTitle } from './PageTitle'
import { Checkbox } from './Checkbox'
import { Alert } from './Alert'
import { Button } from './Button'
import { CopyButton } from './CopyButton'

interface RecoveryPhrasesProps {
  identityId: string
  phrases: string[]
  onDone: () => void
  /** The final button's label (default "Continue"). */
  confirmLabel?: string
  /** True while the action of the final button runs. */
  busy?: boolean
  /** 1 when the phrases are the page (default), 2 inside a titled page. */
  titleLevel?: 1 | 2
  /** Shown above the confirmation, such as an error or a deadline. */
  children?: ReactNode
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
export function RecoveryPhrases({
  identityId,
  phrases,
  onDone,
  confirmLabel = 'Continue',
  busy,
  titleLevel = 1,
  children,
}: RecoveryPhrasesProps) {
  const [saved, setSaved] = useState(false)
  const all = `Account ID: ${identityId}\n` + phrases.map((p, i) => `Phrase ${i + 1}: ${p}`).join('\n')
  return (
    <div>
      {titleLevel === 1 ? (
        <PageTitle>Save your recovery phrases</PageTitle>
      ) : (
        <Heading level={2}>Save your recovery phrases</Heading>
      )}
      <Alert kind="warning">
        These phrases are the only way back into your account if you lose this browser. zid cannot show them again
        or reset them for you.
      </Alert>
      <p>
        Your account ID is <Code>{identityId}</Code>. Keep it with the phrases: recovery needs both.
      </p>
      <ol className="phrases">
        {phrases.map((phrase) => (
          <li key={phrase}>{phrase}</li>
        ))}
      </ol>
      <div className="row">
        <CopyButton value={all} label="Copy all" size="md" />
        <Button variant="secondary" onClick={() => download(identityId, phrases)}>
          Download as text
        </Button>
      </div>
      <Text variant="muted" size="sm">
        Store them offline, ideally in different places. Your account is stored as five pieces; this browser keeps two,
        encrypted with your passphrase, and any three pieces rebuild your key.
      </Text>
      {children}
      <Checkbox checked={saved} onChange={setSaved}>
        I have saved my account ID and all three recovery phrases.
      </Checkbox>
      <Button block disabled={!saved} busy={busy} onClick={onDone}>
        {confirmLabel}
      </Button>
    </div>
  )
}
