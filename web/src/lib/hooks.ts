import { useCallback, useEffect, useRef, useState } from 'react'
import { errorCode, errorMessage } from '@/api/client'

export type AsyncState<T> =
  | { status: 'loading' }
  | { status: 'error'; error: string }
  | { status: 'ready'; data: T }

/**
 * Load data on mount (and when `deps` change); `reload` fetches again.
 * Results of superseded loads are ignored. A reload keeps showing the
 * loaded data until the new data arrives, so forms and notices rendered
 * from it stay in place.
 */
export function useLoad<T>(load: () => Promise<T>, deps: unknown[]): [AsyncState<T>, () => void] {
  const [state, setState] = useState<AsyncState<T>>({ status: 'loading' })
  const [version, setVersion] = useState(0)
  const loadRef = useRef(load)
  loadRef.current = load
  const reloading = useRef(false)

  useEffect(() => {
    let active = true
    const keep = reloading.current
    reloading.current = false
    setState((current) => (keep && current.status === 'ready' ? current : { status: 'loading' }))
    loadRef.current().then(
      (data) => active && setState({ status: 'ready', data }),
      (error: unknown) => active && setState({ status: 'error', error: errorMessage(error) }),
    )
    return () => {
      active = false
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- callers pass their own deps
  }, [version, ...deps])

  const reload = useCallback(() => {
    reloading.current = true
    setVersion((v) => v + 1)
  }, [])
  return [state, reload]
}

/** Run one user action at a time, tracking busy and error state. */
export function useAction() {
  const [busy, setBusy] = useState(false)
  const [failure, setFailure] = useState<{ message: string; code: string | null } | null>(null)

  const setError = useCallback((message: string | null) => {
    setFailure(message === null ? null : { message, code: null })
  }, [])

  const run = useCallback(async <T,>(action: () => Promise<T>): Promise<T | undefined> => {
    setBusy(true)
    setFailure(null)
    try {
      return await action()
    } catch (e) {
      setFailure({ message: errorMessage(e), code: errorCode(e) })
      return undefined
    } finally {
      setBusy(false)
    }
  }, [])

  return { busy, error: failure?.message ?? null, errorCode: failure?.code ?? null, setError, run }
}

/** The current time in ms, updated every `intervalMs` (for countdowns). */
export function useNow(intervalMs: number): number {
  const [now, setNow] = useState(() => Date.now())
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), intervalMs)
    return () => clearInterval(timer)
  }, [intervalMs])
  return now
}
