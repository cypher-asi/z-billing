import { useState, type FormEvent } from 'react'
import { Alert } from './Alert'
import { Button } from './Button'
import { Field } from './Field'
import { useAction } from '@/lib/hooks'

const EMAIL_PATTERN = /^[^\s@]+@[^\s@]+\.[^\s@]+$/

interface EmailLinkFormProps {
  /** Starting value of the email field. */
  initialEmail?: string
  submitLabel: string
  busyLabel: string
  /** Ask the server to email a link to the address. */
  send: (email: string) => Promise<unknown>
  /** What to say once sent; the same whether or not the address has an account. */
  sentMessage: (email: string) => string
}

/** One email field that asks for an emailed link (verification or reset). */
export function EmailLinkForm({ initialEmail = '', submitLabel, busyLabel, send, sentMessage }: EmailLinkFormProps) {
  const { busy, error, run } = useAction()
  const [email, setEmail] = useState(initialEmail)
  const [emailError, setEmailError] = useState<string | null>(null)
  const [sentTo, setSentTo] = useState<string | null>(null)

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    const address = email.trim()
    const bad = EMAIL_PATTERN.test(address) ? null : 'Enter a valid email address.'
    setEmailError(bad)
    if (bad) return
    const sent = await run(async () => {
      await send(address)
      return true
    })
    if (sent) setSentTo(address)
  }

  if (sentTo) return <Alert kind="success">{sentMessage(sentTo)}</Alert>
  return (
    <form onSubmit={submit} noValidate>
      {error && <Alert kind="error">{error}</Alert>}
      <Field
        label="Email"
        type="email"
        autoComplete="email"
        required
        value={email}
        onChange={(e) => setEmail(e.target.value)}
        error={emailError}
      />
      <Button type="submit" block busy={busy} disabled={!email}>
        {busy ? busyLabel : submitLabel}
      </Button>
    </form>
  )
}
