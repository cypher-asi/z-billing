import type { ReactNode } from 'react'

interface AlertProps {
  kind?: 'error' | 'warning' | 'success' | 'info'
  children: ReactNode
}

export function Alert({ kind = 'info', children }: AlertProps) {
  const role = kind === 'error' ? 'alert' : 'status'
  return (
    <div className={`alert alert-${kind}`} role={role}>
      {children}
    </div>
  )
}
