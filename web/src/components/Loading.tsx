import { Spinner } from '@cypher-asi/zui'

export function Loading({ label = 'Loading…' }: { label?: string }) {
  return (
    <div className="loading" role="status">
      <Spinner size="sm" aria-hidden="true" />
      {label}
    </div>
  )
}
