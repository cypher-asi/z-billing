import type { ReactNode } from 'react'
import { Label } from '@cypher-asi/zui'

interface BadgeProps {
  /** `accent` for a highlight (current, default), `danger` for a problem. */
  tone?: 'neutral' | 'accent' | 'danger' | 'success'
  children: ReactNode
}

const LABEL_VARIANT = { neutral: 'muted', accent: 'default', danger: 'danger', success: 'success' } as const

/** A short status label beside a name: a ZUI Label. */
export function Badge({ tone = 'neutral', children }: BadgeProps) {
  return (
    <Label className="badge" variant={LABEL_VARIANT[tone]} size="xs">
      {children}
    </Label>
  )
}
