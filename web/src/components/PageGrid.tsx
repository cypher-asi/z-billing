import type { ReactNode } from 'react'

interface PageGridProps {
  /**
   * Column widths on wide screens: `even` splits them equally, `wide-first`
   * and `wide-last` give the first or last of two columns more room (a list
   * beside its form).
   */
  variant?: 'even' | 'wide-first' | 'wide-last'
  children: ReactNode
}

/**
 * A logged-in page's body: its PageColumns side by side on wide screens,
 * two across on medium ones and stacked, in source order, on narrow ones.
 * Columns keep their own cards, so a card that grows (an opened form)
 * moves only the cards below it in the same column.
 */
export function PageGrid({ variant = 'even', children }: PageGridProps) {
  const className = variant === 'even' ? 'page-grid' : `page-grid page-grid-${variant}`
  return <div className={className}>{children}</div>
}

/** One column of a PageGrid: a stack of Sections. Empty columns take no room. */
export function PageColumn({ children }: { children: ReactNode }) {
  return <div className="page-col">{children}</div>
}
