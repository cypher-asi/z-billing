import type { ReactNode } from 'react'
import type { AsyncState } from '@/lib/hooks'
import { Alert } from './Alert'
import { Button } from './Button'
import { Loading } from './Loading'

interface AsyncViewProps<T> {
  state: AsyncState<T>
  onRetry?: () => void
  children: (data: T) => ReactNode
}

/** Loading, error (with retry) and ready states of loaded data. */
export function AsyncView<T>({ state, onRetry, children }: AsyncViewProps<T>) {
  if (state.status === 'loading') return <Loading />
  if (state.status === 'error') {
    return (
      <Alert kind="error">
        <div className="row spread">
          <span>{state.error}</span>
          {onRetry && (
            <Button variant="secondary" onClick={onRetry}>
              Try again
            </Button>
          )}
        </div>
      </Alert>
    )
  }
  return <>{children(state.data)}</>
}
