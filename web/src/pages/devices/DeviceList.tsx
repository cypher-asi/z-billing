import { Text } from '@cypher-asi/zui'
import { ActionError } from '@/components/ActionError'
import { AsyncView } from '@/components/AsyncView'
import { Badge } from '@/components/Badge'
import { Button } from '@/components/Button'
import { ItemList, ItemRow } from '@/components/ItemList'
import { Section } from '@/components/Section'
import type { Machine } from '@/api/types'
import { revokeMachine } from '@/api/zid'
import { formatDate } from '@/lib/format'
import { useAction, type AsyncState } from '@/lib/hooks'
import { useSession } from '@/session/useSession'

interface DeviceListProps {
  state: AsyncState<Machine[]>
  reload: () => void
}

/**
 * The account's devices. Removing one needs a recent sign-in: the server's
 * 401 REAUTH_REQUIRED offers to sign in again and come back here (ActionError).
 */
export function DeviceList({ state, reload }: DeviceListProps) {
  const { call, session } = useSession()
  const { busy, error, errorCode, run } = useAction()

  const remove = async (machine: Machine) => {
    const ok = window.confirm(`Remove “${machine.device_name}”? It will be signed out and can no longer sign in.`)
    if (!ok) return
    await run(() => revokeMachine(call, machine.machine_id, 'Removed by the account owner'))
    reload()
  }

  return (
    <Section title="Devices">
      <ActionError error={error} code={errorCode} />
      <AsyncView state={state} onRetry={reload}>
        {(machines) =>
          machines.length === 0 ? (
            <Text variant="muted">No devices.</Text>
          ) : (
            <ItemList>
              {machines.map((m) => (
                <ItemRow
                  key={m.machine_id}
                  actions={
                    !m.revoked &&
                    m.machine_id !== session?.machineId && (
                      <Button variant="danger" size="sm" busy={busy} onClick={() => remove(m)}>
                        Remove
                      </Button>
                    )
                  }
                >
                  <div className="row">
                    <strong>{m.device_name}</strong>
                    {m.machine_id === session?.machineId && <Badge tone="accent">This session</Badge>}
                    {m.revoked && <Badge tone="danger">Removed</Badge>}
                  </div>
                  <Text as="div" variant="muted" size="sm">
                    {m.device_platform} · added {formatDate(m.created_at)} · last used {formatDate(m.last_used_at)}
                  </Text>
                </ItemRow>
              ))}
            </ItemList>
          )
        }
      </AsyncView>
    </Section>
  )
}
