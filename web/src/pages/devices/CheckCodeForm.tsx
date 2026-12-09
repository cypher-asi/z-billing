import { useState, type FormEvent } from 'react'
import { Text } from '@cypher-asi/zui'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { TextArea } from '@/components/TextArea'
import type { EnrollmentSummary } from '@/crypto/types'
import { crypto } from '@/crypto/zid'
import { useAction } from '@/lib/hooks'

interface CheckCodeFormProps {
  identityId: string
  onChecked: (code: string, request: EnrollmentSummary) => void
}

/** Decode a new device's code and check it is for this account. */
export function CheckCodeForm({ identityId, onChecked }: CheckCodeFormProps) {
  const { busy, error, setError, run } = useAction()
  const [code, setCode] = useState('')

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const token = code.trim()
    const decoded = await run(() => crypto('inspectEnrollmentToken', { token }))
    if (!decoded) return
    if (decoded.identity_id !== identityId) return setError('This code is for a different account.')
    onChecked(token, decoded)
  }

  return (
    <form onSubmit={submit} noValidate>
      <Text variant="muted">
        On the new browser, open zid, choose Sign in → “Add this browser to my account”, and paste its code here.
      </Text>
      {error && <Alert kind="error">{error}</Alert>}
      <TextArea label="Device code" value={code} onChange={(e) => setCode(e.target.value)} rows={3} />
      <Button type="submit" busy={busy} disabled={!code.trim()}>
        Check code
      </Button>
    </form>
  )
}
