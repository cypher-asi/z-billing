import { useId, type FormEventHandler, type ReactNode } from 'react'
import { Card, Heading } from '@cypher-asi/zui'

interface SectionProps {
  /** The section's heading; it also names the section for assistive tech. */
  title: ReactNode
  /** Heading level: 2 for a page's sections, 3 for one nested in another. */
  level?: 2 | 3
  /** Buttons beside the title, such as "Add email" or "Change". */
  actions?: ReactNode
  /** `danger` marks a section of destructive settings. */
  tone?: 'default' | 'danger'
  /** Render as a form (with `onSubmit`) when the whole section is one. */
  as?: 'section' | 'form'
  onSubmit?: FormEventHandler<HTMLFormElement>
  noValidate?: boolean
  /** Extra classes on the outer element, for a page's own layout. */
  className?: string
  children: ReactNode
}

/**
 * A titled panel (a ZUI Card): the building block of the account, devices,
 * namespaces and status pages. Its header is a one-tab bar (the title, with
 * any actions on the right) over a padded body. New account features
 * (credential actions, upgrades) add a Section, or actions to an existing one.
 */
export function Section({
  title,
  level = 2,
  actions,
  tone = 'default',
  as = 'section',
  onSubmit,
  noValidate,
  className: extraClass,
  children,
}: SectionProps) {
  const titleId = useId()
  const className = ['section', tone === 'danger' && 'section-danger', extraClass].filter(Boolean).join(' ')
  const body = (
    <Card className="section-card">
      <div className="section-header">
        <Heading level={level} id={titleId}>
          {title}
        </Heading>
        {actions && <div className="row">{actions}</div>}
      </div>
      <div className="section-body">{children}</div>
    </Card>
  )
  if (as === 'form') {
    return (
      <form className={className} aria-labelledby={titleId} onSubmit={onSubmit} noValidate={noValidate}>
        {body}
      </form>
    )
  }
  return (
    <section className={className} aria-labelledby={titleId}>
      {body}
    </section>
  )
}
