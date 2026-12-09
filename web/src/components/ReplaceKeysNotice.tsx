import { Alert } from './Alert'
import { shortId } from '@/lib/format'
import type { VaultSummary } from '@/session/storage'

interface ReplaceKeysNoticeProps {
  existing: VaultSummary
  accepted: boolean
  onAccept: (accepted: boolean) => void
}

/** Warns that this browser's saved keys will be replaced. */
export function ReplaceKeysNotice({ existing, accepted, onAccept }: ReplaceKeysNoticeProps) {
  return (
    <Alert kind="warning">
      <p>
        This browser already holds the keys of account <code>{shortId(existing.identity_id)}</code>. Continuing replaces
        them here. That account stays reachable with its recovery phrases or from its other devices.
      </p>
      <label className="check">
        <input type="checkbox" checked={accepted} onChange={(e) => onAccept(e.target.checked)} />
        <span>Replace the keys saved in this browser</span>
      </label>
    </Alert>
  )
}
