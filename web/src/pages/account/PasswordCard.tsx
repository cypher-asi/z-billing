import { useState } from 'react'
import { Link } from 'react-router-dom'
import { Text } from '@cypher-asi/zui'
import { Alert } from '@/components/Alert'
import { Button } from '@/components/Button'
import { Section } from '@/components/Section'
import { useEmailStatus } from '@/session/useEmailStatus'
import { ChangePasswordForm } from './ChangePasswordForm'

/** The account's email sign-in and its password; hidden without an email. */
export function PasswordCard() {
  const { state } = useEmailStatus()
  const [changing, setChanging] = useState(false)
  const [done, setDone] = useState(false)

  if (state.status !== 'known') return null

  const onDone = () => {
    setChanging(false)
    setDone(true)
  }

  return (
    <Section
      title="Email and password"
      actions={
        !changing && (
          <Button
            variant="secondary"
            size="sm"
            onClick={() => {
              setDone(false)
              setChanging(true)
            }}
          >
            Change password
          </Button>
        )
      }
    >
      <p>
        You sign in as <strong>{state.email}</strong>
        {state.verified ? '.' : ' (not verified yet).'}
      </p>
      {done && <Alert kind="success">Password changed. Your other devices and sessions were signed out.</Alert>}
      {changing && <ChangePasswordForm email={state.email} onDone={onDone} onCancel={() => setChanging(false)} />}
      {!changing && (
        <Text variant="muted" size="sm">
          Forgot it?{' '}
          <Link to="/forgot-password" state={{ email: state.email }}>
            Reset it by email
          </Link>
        </Text>
      )}
    </Section>
  )
}
