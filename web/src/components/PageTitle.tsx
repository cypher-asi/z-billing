import type { ReactNode } from 'react'
import { Heading } from '@cypher-asi/zui'

/** A page's one h1, in ZUI's heading style. */
export function PageTitle({ children }: { children: ReactNode }) {
  return <Heading level={1}>{children}</Heading>
}
