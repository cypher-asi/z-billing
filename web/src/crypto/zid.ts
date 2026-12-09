/**
 * Page-side client of the crypto worker. Each call is a typed promise.
 */
import type { CryptoOp, CryptoOps, WorkerRequest, WorkerResponse } from './types'

let worker: Worker | null = null
let nextId = 1
const pending = new Map<number, { resolve: (v: unknown) => void; reject: (e: Error) => void }>()

function getWorker(): Worker {
  if (worker) return worker
  const created = new Worker(new URL('./zid.worker.ts', import.meta.url), { type: 'module' })
  created.onmessage = (event: MessageEvent<WorkerResponse>) => {
    const reply = event.data
    const waiter = pending.get(reply.id)
    if (!waiter) return
    pending.delete(reply.id)
    if (reply.ok) waiter.resolve(reply.value)
    else waiter.reject(new Error(reply.error))
  }
  created.onerror = () => {
    for (const waiter of pending.values()) {
      waiter.reject(new Error('The security module failed to load. Reload the page and try again.'))
    }
    pending.clear()
    worker = null
  }
  worker = created
  return created
}

/** Run a crypto operation in the worker. */
export function crypto<K extends CryptoOp>(
  op: K,
  args: Parameters<CryptoOps[K]>[0],
): Promise<ReturnType<CryptoOps[K]>> {
  const id = nextId++
  const message: WorkerRequest<K> = { id, op, args }
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve: resolve as (v: unknown) => void, reject })
    getWorker().postMessage(message)
  })
}

/** Start loading the WebAssembly module ahead of first use. */
export function warmUpCrypto(): void {
  getWorker()
}

/** Current Unix time in seconds, for signed timestamps. */
export function nowSeconds(): number {
  return Math.floor(Date.now() / 1000)
}
