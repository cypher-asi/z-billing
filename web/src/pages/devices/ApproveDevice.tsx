import { useState } from 'react'
import { Alert } from '@/components/Alert'
import { Section } from '@/components/Section'
import type { EnrollmentSummary } from '@/crypto/types'
import type { VaultSummary } from '@/session/storage'
import { CheckCodeForm } from './CheckCodeForm'
import { ConfirmApprovalForm } from './ConfirmApprovalForm'

interface ApproveDeviceProps {
  vault: string
  summary: VaultSummary
  onApproved: () => void
}

interface Pending {
  code: string
  request: EnrollmentSummary
}

/** Approve another browser's device code with this browser's keys. */
export function ApproveDevice({ vault, summary, onApproved }: ApproveDeviceProps) {
  const [pending, setPending] = useState<Pending | null>(null)
  const [approved, setApproved] = useState<string | null>(null)

  const done = () => {
    setApproved(pending?.request.device_name ?? null)
    setPending(null)
    onApproved()
  }

  return (
    <Section title="Approve a new device">
      {approved && <Alert kind="success">“{approved}” was added. It can now sign in with its own passphrase.</Alert>}
      {pending ? (
        <ConfirmApprovalForm
          vault={vault}
          summary={summary}
          code={pending.code}
          request={pending.request}
          onApproved={done}
          onCancel={() => setPending(null)}
        />
      ) : (
        <CheckCodeForm
          identityId={summary.identity_id}
          onChecked={(code, request) => {
            setApproved(null)
            setPending({ code, request })
          }}
        />
      )}
    </Section>
  )
}
