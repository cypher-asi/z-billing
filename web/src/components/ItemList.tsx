import type { ReactNode } from 'react'

/** Rows of things the user has (credentials, devices, members, namespaces). */
export function ItemList({ children }: { children: ReactNode }) {
  return <ul className="item-list">{children}</ul>
}

interface ItemRowProps {
  /** Buttons or links acting on this row, shown at its end. */
  actions?: ReactNode
  children: ReactNode
}

/** One row of an ItemList: what it is, then what can be done with it. */
export function ItemRow({ actions, children }: ItemRowProps) {
  return (
    <li className="item-row">
      <div>{children}</div>
      {actions && <div className="item-row-actions">{actions}</div>}
    </li>
  )
}
